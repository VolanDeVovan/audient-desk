//! `window.toml`: what the window remembers of itself.

use super::state::MIN_WIDTH;

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct WindowFile {
    side_width: Option<f32>,
}

fn window_path() -> std::path::PathBuf {
    crate::runtime::config_dir().join("window.toml")
}

/// The width last dragged to; a missing or broken file is the least width.
pub(super) fn load_width() -> f32 {
    std::fs::read_to_string(window_path())
        .ok()
        .and_then(|t| toml::from_str::<WindowFile>(&t).ok())
        .and_then(|f| f.side_width)
        .filter(|w| w.is_finite())
        .unwrap_or(MIN_WIDTH)
}

pub(super) fn save_width(w: f32) {
    let f = WindowFile { side_width: Some(w.round()) };
    if let Err(e) = crate::toml_file::save(&window_path(), &f) {
        tracing::warn!("{e}");
    }
}
