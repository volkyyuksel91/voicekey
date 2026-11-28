use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};
use tauri::{AppHandle, Manager};

pub const DEFAULT_MODEL: &str = "ggml-large-v3-turbo.bin";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Tauri accelerator string, e.g. "Control+Shift+Space" or "F13".
    pub hotkey: String,
    /// "auto" (Dutch or English), "nl" or "en".
    pub language: String,
    /// Model file name (looked up in the bundled and imported model folders).
    pub model: String,
    /// Input device name; None = system default.
    pub mic: Option<String>,
    pub auto_paste: bool,
    pub restore_clipboard: bool,
    /// Quicker transcription at the cost of occasional repeated/invented words.
    pub fast_mode: bool,
    /// Keep the microphone open so the start of a sentence is never cut off.
    pub keep_mic_ready: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            hotkey: "Control+Shift+Space".into(),
            language: "auto".into(),
            model: DEFAULT_MODEL.into(),
            mic: None,
            auto_paste: true,
            restore_clipboard: true,
            fast_mode: false,
            keep_mic_ready: true,
        }
    }
}

fn path(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_config_dir().ok().map(|d| d.join("settings.json"))
}

/// Returns the stored settings and whether this is the first run (no file yet).
pub fn load(app: &AppHandle) -> (Settings, bool) {
    let Some(p) = path(app) else {
        return (Settings::default(), true);
    };
    match fs::read_to_string(&p) {
        Ok(s) => (serde_json::from_str(&s).unwrap_or_default(), false),
        Err(_) => (Settings::default(), true),
    }
}

pub fn save(app: &AppHandle, settings: &Settings) -> Result<(), String> {
    let p = path(app).ok_or("No config directory available")?;
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(p, json).map_err(|e| e.to_string())
}
