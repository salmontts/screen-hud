//! Screen -> RAM -> downscaled JPEG -> base64 data URL. Zero disk I/O.
//!
//! All of this is CPU-bound/blocking, so the orchestrator runs it in `spawn_blocking`.

use std::io::Cursor;
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView};
use xcap::Monitor;

use crate::config::CaptureConfig;

pub struct Frame {
    /// `data:image/jpeg;base64,...` — ready to drop into an OpenAI `image_url`.
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub jpeg_bytes: usize,
    pub took_ms: u128,
}

pub fn grab(cfg: &CaptureConfig) -> Result<Frame> {
    let t0 = Instant::now();

    // TODO: pick the monitor under the cursor (Monitor::from_point) instead of primary.
    let monitors = Monitor::all().context("listing monitors (Screen Recording permission?)")?;
    let monitor = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .or_else(|| monitors.first())
        .ok_or_else(|| anyhow!("no monitors found"))?;

    // RGBA straight into RAM. On macOS xcap uses CGWindowListCreateImage, which
    // respects NSWindow.sharingType = .none -> the HUD is not in this image.
    let rgba = monitor.capture_image().context("capturing screen")?;
    let img = DynamicImage::ImageRgba8(rgba);

    let (w, h) = img.dimensions();
    let long = w.max(h);
    let img = if long > cfg.max_edge {
        let s = cfg.max_edge as f32 / long as f32;
        // Triangle (bilinear) is ~4x faster than Lanczos3 and still crisp enough for text.
        img.resize((w as f32 * s) as u32, (h as f32 * s) as u32, FilterType::Triangle)
    } else {
        img
    };

    // JPEG has no alpha channel -> drop to RGB8 first.
    let rgb = img.to_rgb8();
    let (width, height) = rgb.dimensions();
    let mut jpeg = Vec::with_capacity((width * height / 6) as usize);
    JpegEncoder::new_with_quality(Cursor::new(&mut jpeg), cfg.jpeg_quality.clamp(30, 95))
        .encode_image(&rgb)
        .context("JPEG encode")?;

    let mut data_url = String::with_capacity(23 + jpeg.len() * 4 / 3 + 4);
    data_url.push_str("data:image/jpeg;base64,");
    B64.encode_string(&jpeg, &mut data_url);

    Ok(Frame { data_url, width, height, jpeg_bytes: jpeg.len(), took_ms: t0.elapsed().as_millis() })
}
