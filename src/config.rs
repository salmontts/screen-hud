use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub llm: LlmConfig,
    #[serde(default)]
    pub capture: CaptureConfig,
    #[serde(default)]
    pub hotkeys: HotkeyConfig,
    #[serde(default)]
    pub hud: HudConfig,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LlmConfig {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default = "d_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "d_temperature")]
    pub temperature: f32,
    #[serde(default = "d_timeout")]
    pub request_timeout_secs: u64,
    pub system_prompt: String,
    #[serde(default = "d_user_prompt")]
    pub user_prompt: String,
    /// Passed through as `reasoning_effort` for thinking models (e.g. "low", "none").
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

impl LlmConfig {
    /// Inline key wins; otherwise fall back to the env var (if set).
    pub fn resolved_api_key(&self) -> Option<String> {
        if !self.api_key.trim().is_empty() {
            return Some(self.api_key.trim().to_owned());
        }
        self.api_key_env
            .as_deref()
            .and_then(|var| std::env::var(var).ok())
            .filter(|k| !k.trim().is_empty())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    pub max_edge: u32,
    pub jpeg_quality: u8,
    pub hide_hud_during_capture: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self { max_edge: 1440, jpeg_quality: 80, hide_hud_during_capture: false }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub capture: String,
    pub toggle: String,
    pub clear: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            capture: "control+alt+KeyE".into(),
            toggle: "control+alt+KeyH".into(),
            clear: "control+alt+KeyC".into(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct HudConfig {
    pub width: f32,
    pub height: f32,
    pub margin: f32,
    pub opacity: f32,
    pub font_size: f32,
}

impl Default for HudConfig {
    fn default() -> Self {
        Self { width: 460.0, height: 560.0, margin: 16.0, opacity: 0.88, font_size: 14.0 }
    }
}

fn d_max_tokens() -> u32 { 700 }
fn d_temperature() -> f32 { 0.2 }
fn d_timeout() -> u64 { 120 }
fn d_user_prompt() -> String { "Explain what's on my screen.".into() }

impl Config {
    pub fn load() -> Result<Self> {
        let path = Self::locate().context(
            "no config.toml found (tried $SCREEN_HUD_CONFIG, ./config.toml, ~/.config/screen-hud/config.toml)",
        )?;
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let cfg: Config =
            toml::from_str(&raw).with_context(|| format!("parsing {}", path.display()))?;
        eprintln!("[config] loaded {}", path.display());
        Ok(cfg)
    }

    fn locate() -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Ok(p) = std::env::var("SCREEN_HUD_CONFIG") {
            candidates.push(PathBuf::from(p));
        }
        candidates.push(PathBuf::from("config.toml"));
        if let Ok(home) = std::env::var("HOME") {
            candidates.push(PathBuf::from(home).join(".config/screen-hud/config.toml"));
        }
        candidates.into_iter().find(|p| p.is_file())
    }
}
