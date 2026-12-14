//! screen-hud — hotkey -> screenshot -> vision LLM -> streamed, click-through HUD.
//!
//! Thread layout
//! ─────────────
//!   main thread    : AppKit run loop (eframe/winit) + Carbon hotkey callbacks + overlay paint
//!   tokio workers  : orchestrator, HTTP/SSE streaming
//!   blocking pool  : screen capture + JPEG encode (spawn_blocking)
//!
//! Data flow
//! ─────────
//!   hotkey.rs ──HotkeyAction──▶ orchestrator ──spawn_blocking──▶ capture.rs
//!   (tokio mpsc, unbounded)        │   ▲
//!                                  │   └──StreamEvent── llm.rs (SSE)
//!                                  └──UiMsg + request_repaint──▶ overlay.rs
//!                                     (std mpsc, drained every frame)

mod capture;
mod config;
mod events;
mod hotkey;
mod llm;
mod overlay;

use std::sync::mpsc::Sender as StdSender;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use tokio::sync::mpsc::{self, UnboundedReceiver};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::config::{CaptureConfig, Config};
use crate::events::{HotkeyAction, StreamEvent, UiMsg};
use crate::hotkey::HotkeyListener;
use crate::llm::LlmClient;

fn main() -> Result<()> {
    let cfg = Config::load()?;

    // Small dedicated runtime: we need concurrency (cancel + stream), not throughput.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(4)
        .thread_name("hud-worker")
        .enable_all()
        .build()
        .context("building tokio runtime")?;

    let llm = LlmClient::new(cfg.llm.clone())?;
    let (hk_tx, hk_rx) = mpsc::unbounded_channel::<HotkeyAction>();
    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiMsg>();

    let cfg_for_ready = cfg.clone();

    // `overlay::run` blocks the main thread for the app's lifetime (AppKit requires it).
    // `on_ready` runs once, on the main thread, after the window exists.
    overlay::run(cfg, ui_rx, move |ctx| {
        // Must be created on the main thread (macOS / Carbon).
        let hotkeys = HotkeyListener::register(&cfg_for_ready.hotkeys, hk_tx)?;

        let ui = UiHandle { tx: ui_tx, ctx };
        rt.spawn(orchestrator(cfg_for_ready.capture.clone(), llm, hk_rx, ui));

        // Runtime + hotkey manager must outlive the window -> hand them to the overlay.
        Ok(vec![Box::new(hotkeys), Box::new(rt)])
    })
}

/// Sends to the UI and wakes the egui loop (otherwise egui sleeps until the next input event).
#[derive(Clone)]
struct UiHandle {
    tx: StdSender<UiMsg>,
    ctx: egui::Context,
}

impl UiHandle {
    fn send(&self, msg: UiMsg) {
        let _ = self.tx.send(msg);
        self.ctx.request_repaint();
    }
}

/// Single consumer of hotkey events. Owns "the current job" so a new capture or a clear
/// cancels the previous request instead of interleaving two streams in the HUD.
async fn orchestrator(
    cap_cfg: CaptureConfig,
    llm: LlmClient,
    mut hk_rx: UnboundedReceiver<HotkeyAction>,
    ui: UiHandle,
) {
    let mut current: Option<JoinHandle<()>> = None;

    while let Some(action) = hk_rx.recv().await {
        match action {
            HotkeyAction::ToggleHud => ui.send(UiMsg::ToggleVisibility),
            HotkeyAction::ClearHud => {
                cancel(&mut current);
                ui.send(UiMsg::Clear);
            }
            HotkeyAction::CaptureAndAnalyze => {
                cancel(&mut current);
                let (cap, llm, ui) = (cap_cfg.clone(), llm.clone(), ui.clone());
                current = Some(tokio::spawn(async move {
                    if let Err(e) = analyze(cap, llm, ui.clone()).await {
                        eprintln!("[job] {e:#}");
                        ui.send(UiMsg::Error(format!("{e:#}")));
                    }
                }));
            }
        }
    }
}

/// Aborting the task drops the in-flight reqwest response -> connection closes ->
/// the server (Ollama/OpenAI) stops generating. No zombie streams.
fn cancel(job: &mut Option<JoinHandle<()>>) {
    if let Some(h) = job.take()
        && !h.is_finished() {
            h.abort();
            eprintln!("[job] cancelled previous request");
        }
}

async fn analyze(cap_cfg: CaptureConfig, llm: LlmClient, ui: UiHandle) -> Result<()> {
    let t0 = Instant::now();
    ui.send(UiMsg::Begin { status: "capturing…".into() });

    // ── 1. capture (HUD hidden if configured) ────────────────────────────────────────
    let hide = cap_cfg.hide_hud_during_capture;
    if hide {
        let (ack_tx, ack_rx) = oneshot::channel();
        ui.send(UiMsg::HideForCapture(ack_tx));
        // Bounded wait: a stalled UI must never hang the pipeline.
        let _ = tokio::time::timeout(Duration::from_millis(300), ack_rx).await;
        // alpha change is applied by the WindowServer on the next CA commit (~1 frame).
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    let captured = tokio::task::spawn_blocking(move || capture::grab(&cap_cfg)).await;
    if hide {
        ui.send(UiMsg::RestoreAfterCapture); // restore before propagating any error
    }
    let frame = captured.context("capture task panicked")??;

    ui.send(UiMsg::Status(format!(
        "{}×{} · {} KB · capture {} ms · thinking…",
        frame.width,
        frame.height,
        frame.jpeg_bytes / 1024,
        frame.took_ms
    )));

    // ── 2. stream LLM answer ─────────────────────────────────────────────────────────
    // Producer and consumer are joined *in this task* (not spawned) so that aborting the
    // job cancels both at once.
    let (tx, mut rx) = mpsc::channel::<StreamEvent>(64);
    let t_req = Instant::now();
    let mut ttft: Option<u128> = None;
    let mut thought_chars = 0usize;
    let mut answer = String::new();
    let mut last_thinking_update = Instant::now();

    let producer = llm.stream_explain(&frame.data_url, tx);
    let consumer = async {
        while let Some(ev) = rx.recv().await {
            match ev {
                StreamEvent::Chunk(text) => {
                    if ttft.is_none() {
                        ttft = Some(t_req.elapsed().as_millis());
                        ui.send(UiMsg::Status("streaming…".into()));
                    }
                    answer.push_str(&text);
                    ui.send(UiMsg::Chunk(text));
                }
                StreamEvent::Thinking(n) => {
                    thought_chars += n;
                    if last_thinking_update.elapsed() > Duration::from_millis(250) {
                        last_thinking_update = Instant::now();
                        ui.send(UiMsg::Status(format!(
                            "thinking… {} chars · {:.1}s",
                            thought_chars,
                            t_req.elapsed().as_secs_f32()
                        )));
                    }
                }
                StreamEvent::Done => break,
            }
        }
    };
    let (result, ()) = tokio::join!(producer, consumer);
    result?;

    eprintln!(
        "[job] done · ttft {:?} ms · {} thinking chars · total {} ms\n----- answer -----\n{}\n------------------",
        ttft,
        thought_chars,
        t0.elapsed().as_millis(),
        answer.trim()
    );
    ui.send(UiMsg::Done { elapsed_ms: t0.elapsed().as_millis(), ttft_ms: ttft });
    Ok(())
}
