//! The HUD window: eframe/egui on the main thread + native macOS window surgery.
//!
//! Threading model: this module owns the main thread. It never blocks; it only drains
//! `UiMsg`s (sent from tokio, each followed by `ctx.request_repaint()`) and paints.

use std::any::Any;
use std::sync::mpsc::Receiver;
use std::time::Instant;

use anyhow::{Result, anyhow};
use egui::{Color32, CornerRadius, FontId, Margin, RichText, Stroke};

use crate::config::{Config, HudConfig};
use crate::events::UiMsg;

/// Things that must live as long as the window (hotkey manager, tokio runtime...).
pub type KeepAlive = Vec<Box<dyn Any>>;

pub fn run(
    cfg: Config,
    ui_rx: Receiver<UiMsg>,
    on_ready: impl FnOnce(egui::Context) -> Result<KeepAlive> + 'static,
) -> Result<()> {
    let hud = cfg.hud.clone();

    // Cross-platform part of the wish list. winit translates these into NSWindow calls,
    // macOS-only details are patched in `macos::configure` right after creation.
    let viewport = egui::ViewportBuilder::default()
        .with_title("screen-hud")
        .with_inner_size([hud.width, hud.height])
        .with_decorations(false) // frameless
        .with_transparent(true) // transparent GL surface + non-opaque NSWindow
        .with_resizable(false)
        .with_has_shadow(false)
        .with_window_level(egui::WindowLevel::AlwaysOnTop)
        .with_mouse_passthrough(true) // -> [NSWindow setIgnoresMouseEvents:YES]
        .with_active(false) // don't make it key/focused on creation
        .with_taskbar(false);

    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, persist_window: false, ..Default::default() };

    #[cfg(target_os = "macos")]
    {
        // App-level half of "non-activating": an Accessory app has no Dock icon, no menu
        // bar, and never becomes the frontmost app just because it exists. Without this,
        // winit calls [NSApp activateIgnoringOtherApps:YES] on launch and steals focus.
        options.event_loop_builder = Some(Box::new(|builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder
                .with_activation_policy(ActivationPolicy::Accessory)
                .with_default_menu(false)
                .with_activate_ignoring_other_apps(false);
        }));
    }

    eframe::run_native(
        "screen-hud",
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx, &hud);

            #[cfg(target_os = "macos")]
            let native = macos::configure(cc, &hud)?;

            let keep_alive = on_ready(cc.egui_ctx.clone())?;

            Ok(Box::new(HudApp {
                rx: ui_rx,
                hud,
                text: String::new(),
                status: "ready · waiting for hotkey".into(),
                state: JobState::Idle,
                user_hidden: false,
                capture_hidden: false,
                started: None,
                #[cfg(target_os = "macos")]
                native,
                _keep_alive: keep_alive,
            }))
        }),
    )
    .map_err(|e| anyhow!("eframe: {e}"))
}

#[derive(PartialEq)]
enum JobState {
    Idle,
    Working,
    Error,
}

struct HudApp {
    rx: Receiver<UiMsg>,
    hud: HudConfig,
    text: String,
    status: String,
    state: JobState,
    user_hidden: bool,
    capture_hidden: bool,
    started: Option<Instant>,
    #[cfg(target_os = "macos")]
    native: macos::NativeHud,
    _keep_alive: KeepAlive,
}

impl HudApp {
    fn visible(&self) -> bool {
        !self.user_hidden && !self.capture_hidden
    }

    /// Visibility = window alpha, never orderOut. An ordered-out window stops getting
    /// redraws on macOS, which would stall `logic()` and deadlock the capture handshake.
    /// The window is click-through anyway, so an alpha-0 window is truly invisible.
    fn apply_visibility(&self) {
        #[cfg(target_os = "macos")]
        self.native.set_alpha(if self.visible() { 1.0 } else { 0.0 });
    }

    fn handle(&mut self, msg: UiMsg) {
        match msg {
            UiMsg::HideForCapture(ack) => {
                self.capture_hidden = true;
                self.apply_visibility();
                let _ = ack.send(());
            }
            UiMsg::RestoreAfterCapture => {
                self.capture_hidden = false;
                self.apply_visibility();
            }
            UiMsg::ToggleVisibility => {
                self.user_hidden = !self.user_hidden;
                self.apply_visibility();
            }
            UiMsg::Clear => {
                self.text.clear();
                self.status = "cleared".into();
                self.state = JobState::Idle;
                self.started = None;
            }
            UiMsg::Begin { status } => {
                self.text.clear();
                self.status = status;
                self.state = JobState::Working;
                self.started = Some(Instant::now());
                // A new capture always brings the HUD back.
                self.user_hidden = false;
                self.apply_visibility();
            }
            UiMsg::Status(s) => self.status = s,
            UiMsg::Chunk(t) => self.text.push_str(&t),
            UiMsg::Done { elapsed_ms, ttft_ms } => {
                self.state = JobState::Idle;
                self.status = match ttft_ms {
                    Some(t) => format!("done · ttft {t} ms · total {elapsed_ms} ms"),
                    None => format!("done (empty answer) · {elapsed_ms} ms"),
                };
            }
            UiMsg::Error(e) => {
                self.state = JobState::Error;
                self.status = "error".into();
                self.text = e;
            }
        }
    }
}

impl eframe::App for HudApp {
    /// Fully transparent clear color -> only the rounded panel is visible.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    /// Runs even while the window is invisible -> messages are never stuck.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg);
        }
        if self.state == JobState::Working {
            // Keep the spinner alive at ~20 fps while waiting for tokens.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if !self.visible() || (self.text.is_empty() && self.state == JobState::Idle && self.started.is_none()) {
            // Nothing to say yet -> paint nothing at all (fully transparent window).
            if self.visible() {
                idle_pill(ui, &self.status);
            }
            return;
        }

        let bg = Color32::from_rgba_unmultiplied(14, 15, 18, (self.hud.opacity.clamp(0.0, 1.0) * 255.0) as u8);
        let accent = match self.state {
            JobState::Working => Color32::from_rgb(120, 200, 255),
            JobState::Idle => Color32::from_rgb(130, 220, 150),
            JobState::Error => Color32::from_rgb(255, 110, 110),
        };

        egui::Frame::new()
            .fill(bg)
            .stroke(Stroke::new(1.0, Color32::from_white_alpha(28)))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::same(14))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    if self.state == JobState::Working {
                        ui.add(egui::Spinner::new().size(12.0).color(accent));
                    } else {
                        ui.label(RichText::new("●").color(accent).size(11.0));
                    }
                    ui.label(RichText::new(&self.status).monospace().size(11.0).color(Color32::from_gray(150)));
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let text = if self.text.is_empty() { "…" } else { self.text.as_str() };
                        ui.label(
                            RichText::new(text)
                                .font(FontId::proportional(self.hud.font_size))
                                .color(Color32::from_gray(232)),
                        );
                    });
            });
    }
}

fn idle_pill(ui: &mut egui::Ui, status: &str) {
    ui.with_layout(egui::Layout::top_down(egui::Align::Max), |ui| {
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(14, 15, 18, 150))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.label(RichText::new(format!("HUD · {status}")).monospace().size(10.5).color(Color32::from_gray(140)));
            });
    });
}

fn style(ctx: &egui::Context, hud: &HudConfig) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.visuals.panel_fill = Color32::TRANSPARENT;
        s.visuals.window_fill = Color32::TRANSPARENT;
        s.spacing.item_spacing.y = 4.0;
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(hud.font_size));
    });
}

// ---------------------------------------------------------------------------------------
// macOS native window configuration
// ---------------------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod macos {
    use anyhow::{Result, anyhow, bail};
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSColor, NSStatusWindowLevel, NSView, NSWindow, NSWindowCollectionBehavior,
        NSWindowSharingType, NSWindowStyleMask,
    };
    use objc2_foundation::NSPoint;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use crate::config::HudConfig;

    /// `Retained<NSWindow>` is `!Send` -> this type can only live on the main thread,
    /// which is exactly where `HudApp` lives. The compiler enforces the AppKit rule for us.
    pub struct NativeHud {
        window: Retained<NSWindow>,
    }

    impl NativeHud {
        pub fn set_alpha(&self, a: f64) {
            self.window.setAlphaValue(a);
        }
    }

    pub fn configure(cc: &eframe::CreationContext<'_>, hud: &HudConfig) -> Result<NativeHud> {
        let handle = cc.window_handle().map_err(|e| anyhow!("window handle: {e}"))?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            bail!("expected an AppKit window handle");
        };

        // SAFETY: winit guarantees ns_view is a live NSView for the window's lifetime,
        // and we are on the main thread (inside eframe's AppCreator).
        let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
        let window = view.window().ok_or_else(|| anyhow!("NSView has no NSWindow"))?;

        // 1. Transparent & frameless (winit already did most of it; make it explicit).
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(false);
        window.setStyleMask(window.styleMask() | NSWindowStyleMask::Borderless);

        // 2. Always on top. Status level (25) > floating (3): stays above normal app
        //    windows *and* utility panels; still below the menu bar and system alerts.
        window.setLevel(NSStatusWindowLevel);

        // 3. Click-through. Every mouse event goes to whatever is underneath.
        window.setIgnoresMouseEvents(true);

        // 4. Non-activating behavior. See README note: we deliberately do NOT isa-swizzle
        //    winit's window into an NSPanel. Instead:
        //    - Accessory activation policy (event_loop_builder)  -> app never goes frontmost
        //    - with_active(false)                                -> never made key on creation
        //    - ignoresMouseEvents                                -> can't be clicked into key
        //    - we never call makeKeyAndOrderFront / focus       -> nothing else can make it key
        //    Net effect == NSWindowStyleMaskNonactivatingPanel for a click-through HUD.
        window.setHidesOnDeactivate(false);
        window.setCanHide(false); // Cmd+H on our (inactive) app won't hide it

        // Follow the user across Spaces and sit on top of fullscreen apps (IDE in fullscreen).
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::IgnoresCycle, // not in Cmd+` cycling
        );

        // 5. Self-capture exclusion. CGWindowListCreateImage (what xcap uses) and the
        //    legacy capture APIs skip windows with sharingType = none.
        window.setSharingType(NSWindowSharingType::None);

        // 6. Pin to the top-right of the visible area (below the menu bar, clear of the Dock).
        if let Some(screen) = window.screen() {
            let vf = screen.visibleFrame();
            let x = vf.origin.x + vf.size.width - hud.width as f64 - hud.margin as f64;
            let y_top = vf.origin.y + vf.size.height - hud.margin as f64; // Cocoa: origin bottom-left
            window.setFrameTopLeftPoint(NSPoint::new(x, y_top));
        }

        eprintln!("[overlay] macOS HUD configured: level=status, click-through, sharing=none, accessory app");
        Ok(NativeHud { window })
    }
}
