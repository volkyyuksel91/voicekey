//! Puts text on the clipboard and (optionally) pastes it into the focused app.

use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::{thread::sleep, time::Duration};

pub fn copy(text: &str) -> Result<Option<String>, String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    let previous = cb.get_text().ok();
    cb.set_text(text.to_string()).map_err(|e| e.to_string())?;
    Ok(previous)
}

pub fn restore(previous: Option<String>) {
    if let Some(prev) = previous {
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(prev);
        }
    }
}

/// Simulates Cmd+V (macOS) or Ctrl+V (elsewhere). On macOS this must run on
/// the main thread and needs Accessibility permission.
pub fn press_paste() -> Result<(), String> {
    let mut enigo = Enigo::new(&Settings::default()).map_err(|e| e.to_string())?;

    #[cfg(target_os = "macos")]
    let (modifier, v) = (Key::Meta, Key::Other(9)); // 9 = kVK_ANSI_V
    #[cfg(not(target_os = "macos"))]
    let (modifier, v) = (Key::Control, Key::Unicode('v'));

    enigo
        .key(modifier, Direction::Press)
        .map_err(|e| e.to_string())?;
    sleep(Duration::from_millis(15));
    let res = enigo.key(v, Direction::Click).map_err(|e| e.to_string());
    sleep(Duration::from_millis(15));
    let _ = enigo.key(modifier, Direction::Release);
    res
}
