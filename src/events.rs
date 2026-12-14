//! The only types that cross module boundaries. Every module talks through these,
//! never by reaching into another module's state.

use tokio::sync::oneshot;

/// hotkey.rs -> orchestrator (tokio mpsc)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    CaptureAndAnalyze,
    ToggleHud,
    ClearHud,
}

/// orchestrator -> overlay.rs (std mpsc, drained every frame on the main thread)
#[derive(Debug)]
pub enum UiMsg {
    /// Fade the HUD out for a capture; overlay acks once the alpha change is applied.
    HideForCapture(oneshot::Sender<()>),
    /// Undo HideForCapture.
    RestoreAfterCapture,
    ToggleVisibility,
    Clear,
    /// A new request started: wipe the text, show a status.
    Begin { status: String },
    Status(String),
    /// One streamed token chunk.
    Chunk(String),
    Done { elapsed_ms: u128, ttft_ms: Option<u128> },
    Error(String),
}

/// llm.rs -> orchestrator (tokio mpsc, one channel per request)
#[derive(Debug)]
pub enum StreamEvent {
    Chunk(String),
    /// Reasoning tokens from thinking models (not shown, only counted).
    Thinking(usize),
    Done,
}
