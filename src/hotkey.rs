//! Global hotkeys -> `HotkeyAction` on a tokio channel.
//!
//! macOS rules: the `GlobalHotKeyManager` must be created on the main thread, and
//! events are only delivered while the main-thread run loop is spinning (eframe does
//! that for us). The manager unregisters everything on drop, so the caller must keep
//! the returned `HotkeyListener` alive for the app's lifetime.

use std::collections::HashMap;
use std::str::FromStr;

use anyhow::{Context, Result};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tokio::sync::mpsc::UnboundedSender;

use crate::config::HotkeyConfig;
use crate::events::HotkeyAction;

pub struct HotkeyListener {
    _manager: GlobalHotKeyManager,
}

impl HotkeyListener {
    /// Must be called on the main thread.
    pub fn register(
        cfg: &HotkeyConfig,
        tx: UnboundedSender<HotkeyAction>,
    ) -> Result<Self> {
        let manager = GlobalHotKeyManager::new().context("creating GlobalHotKeyManager")?;

        let bindings = [
            (&cfg.capture, HotkeyAction::CaptureAndAnalyze),
            (&cfg.toggle, HotkeyAction::ToggleHud),
            (&cfg.clear, HotkeyAction::ClearHud),
        ];

        let mut by_id: HashMap<u32, HotkeyAction> = HashMap::new();
        for (spec, action) in bindings {
            let hk = HotKey::from_str(spec)
                .map_err(|e| anyhow::anyhow!("bad hotkey '{spec}': {e}"))?;
            manager
                .register(hk)
                .with_context(|| format!("registering '{spec}' (taken by another app?)"))?;
            by_id.insert(hk.id(), action);
            eprintln!("[hotkey] {spec:<22} -> {action:?}");
        }

        // Callback runs on the main thread inside the Carbon event handler: keep it tiny,
        // just forward an enum. UnboundedSender::send is sync and never blocks.
        GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
            if ev.state != HotKeyState::Pressed {
                return;
            }
            if let Some(action) = by_id.get(&ev.id) {
                let _ = tx.send(*action);
            }
        }));

        Ok(Self { _manager: manager })
    }
}
