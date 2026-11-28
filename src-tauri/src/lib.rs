mod audio;
mod paste;
mod settings;
mod transcribe;

use serde::Serialize;
use std::{
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    path::BaseDirectory,
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, State, WindowEvent,
};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use audio::Recorder;
use settings::Settings;
use transcribe::Engine;

const TRAY_IDLE: &[u8] = include_bytes!("../icons/tray-idle.png");
const TRAY_RECORDING: &[u8] = include_bytes!("../icons/tray-recording.png");
const TRAY_BUSY: &[u8] = include_bytes!("../icons/tray-busy.png");

#[derive(Serialize, Clone, Debug)]
struct Status {
    state: String,
    message: String,
}

#[derive(Serialize, Clone)]
struct ModelInfo {
    file: String,
    label: String,
    bundled: bool,
}

#[derive(Serialize, Clone)]
struct TranscriptEvent {
    text: String,
    language: String,
    ms: u64,
}

struct AppState {
    settings: Mutex<Settings>,
    status: Mutex<Status>,
    engine: Arc<Mutex<Option<Engine>>>,
    recorder: Recorder,
    recording: AtomicBool,
    /// Number of transcriptions currently queued or running.
    pending: Mutex<u32>,
}

// ---------------------------------------------------------------- status

fn set_status(app: &AppHandle, state: &str, message: impl Into<String>) {
    let status = Status {
        state: state.to_string(),
        message: message.into(),
    };
    if let Some(s) = app.try_state::<AppState>() {
        *s.status.lock().unwrap() = status.clone();
    }
    let icon = match state {
        "recording" => TRAY_RECORDING,
        "transcribing" | "loading" => TRAY_BUSY,
        _ => TRAY_IDLE,
    };
    if let Some(tray) = app.tray_by_id("main") {
        if let Ok(img) = Image::from_bytes(icon) {
            let _ = tray.set_icon(Some(img));
        }
        let tip = match state {
            "recording" => "VoiceKey — recording",
            "transcribing" => "VoiceKey — transcribing",
            "loading" => "VoiceKey — loading model",
            "error" => "VoiceKey — error",
            _ => "VoiceKey",
        };
        let _ = tray.set_tooltip(Some(tip));
    }
    let _ = app.emit("status", status);
}

/// Picks the right idle state once a recording/transcription has finished.
fn settle_status(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.recording.load(Ordering::SeqCst) {
        return;
    }
    if *state.pending.lock().unwrap() > 0 {
        set_status(app, "transcribing", "");
    } else if state.engine.lock().map(|e| e.is_some()).unwrap_or(false) {
        set_status(app, "ready", "");
    }
}

// ---------------------------------------------------------------- models

fn bundled_models_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .resolve("resources/models", BaseDirectory::Resource)
        .ok()
}

fn imported_models_dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_data_dir().ok().map(|d| d.join("models"))
}

fn model_label(file: &str) -> String {
    match file {
        "ggml-large-v3-turbo.bin" => "Large v3 Turbo — fast".into(),
        "ggml-large-v3-q8_0.bin" | "ggml-large-v3.bin" => "Large v3 — most accurate".into(),
        other => other
            .trim_start_matches("ggml-")
            .trim_end_matches(".bin")
            .to_string(),
    }
}

fn scan_models(app: &AppHandle) -> Vec<(ModelInfo, PathBuf)> {
    let mut out: Vec<(ModelInfo, PathBuf)> = Vec::new();
    let dirs = [
        (bundled_models_dir(app), true),
        (imported_models_dir(app), false),
    ];
    for (dir, bundled) in dirs {
        let Some(dir) = dir else { continue };
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            let file = entry.file_name().to_string_lossy().into_owned();
            if out.iter().any(|(m, _)| m.file == file) {
                continue;
            }
            out.push((
                ModelInfo {
                    label: model_label(&file),
                    file,
                    bundled,
                },
                path,
            ));
        }
    }
    out.sort_by(|a, b| a.0.file.cmp(&b.0.file));
    out
}

/// Loads the configured model in the background (falls back to any available one).
fn load_model(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        let state = app.state::<AppState>();
        let wanted = state.settings.lock().unwrap().model.clone();
        let models = scan_models(&app);
        let chosen = models
            .iter()
            .find(|(m, _)| m.file == wanted)
            .or_else(|| models.iter().find(|(m, _)| m.file == settings::DEFAULT_MODEL))
            .or_else(|| models.first())
            .cloned();

        let Some((info, path)) = chosen else {
            *state.engine.lock().unwrap() = None;
            set_status(
                &app,
                "error",
                "No speech model found. Use “Import model…” in Settings.",
            );
            return;
        };

        // Already loaded? Nothing to do.
        if let Ok(guard) = state.engine.lock() {
            if guard.as_ref().map(|e| e.model_file.as_str()) == Some(info.file.as_str()) {
                drop(guard);
                settle_status(&app);
                return;
            }
        }

        set_status(&app, "loading", format!("Loading {}…", info.label));
        // Holding the lock while loading makes dictation wait instead of failing.
        let mut guard = state.engine.lock().unwrap();
        *guard = None; // free the old model before loading the new one
        match Engine::load(&path) {
            Ok(engine) => {
                *guard = Some(engine);
                drop(guard);
                settle_status(&app);
            }
            Err(e) => {
                drop(guard);
                set_status(&app, "error", e);
            }
        }
    });
}

// ---------------------------------------------------------------- dictation

fn on_press(app: &AppHandle) {
    let state = app.state::<AppState>();
    if state.recording.swap(true, Ordering::SeqCst) {
        return; // key repeat
    }
    let mic = state.settings.lock().unwrap().mic.clone();
    match state.recorder.start(mic) {
        Ok(()) => set_status(app, "recording", ""),
        Err(e) => {
            state.recording.store(false, Ordering::SeqCst);
            set_status(app, "error", e);
        }
    }
}

fn on_release(app: &AppHandle) {
    let state = app.state::<AppState>();
    if !state.recording.swap(false, Ordering::SeqCst) {
        return;
    }
    let samples = state.recorder.stop();
    *state.pending.lock().unwrap() += 1;
    set_status(app, "transcribing", "");

    let app = app.clone();
    thread::spawn(move || {
        let state = app.state::<AppState>();
        let (language, auto_paste, restore_clipboard, fast) = {
            let s = state.settings.lock().unwrap();
            (s.language.clone(), s.auto_paste, s.restore_clipboard, s.fast_mode)
        };

        let started = Instant::now();
        let result = {
            let guard = state.engine.lock().unwrap();
            match guard.as_ref() {
                Some(engine) => engine.transcribe(&samples, &language, fast),
                None => Err("The speech model is not loaded yet.".to_string()),
            }
        };
        let ms = started.elapsed().as_millis() as u64;

        let mut error: Option<String> = None;
        match result {
            Ok(t) if !t.text.is_empty() => {
                if let Err(e) = deliver(&app, &t.text, auto_paste, restore_clipboard) {
                    error = Some(e);
                }
                let _ = app.emit(
                    "transcript",
                    TranscriptEvent {
                        text: t.text,
                        language: t.language,
                        ms,
                    },
                );
            }
            Ok(_) => {} // nothing was said
            Err(e) => error = Some(e),
        }

        // Cheap housekeeping after the text has been delivered.
        if let Ok(guard) = state.engine.lock() {
            if let Some(engine) = guard.as_ref() {
                engine.reprime();
            }
        }

        {
            let mut pending = state.pending.lock().unwrap();
            *pending = pending.saturating_sub(1);
        }
        match error {
            Some(e) if !state.recording.load(Ordering::SeqCst) => set_status(&app, "error", e),
            _ => settle_status(&app),
        }
    });
}

/// Copies the text and, if enabled, pastes it into the focused window.
fn deliver(app: &AppHandle, text: &str, auto_paste: bool, restore: bool) -> Result<(), String> {
    // Trailing space so consecutive dictations don't run together.
    let previous = paste::copy(&format!("{text} "))?;
    if !auto_paste {
        return Ok(());
    }

    thread::sleep(Duration::from_millis(80));
    let (tx, rx) = std::sync::mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = tx.send(paste::press_paste());
    })
    .map_err(|e| e.to_string())?;
    let pasted = rx
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "Paste timed out".to_string())?;

    if restore {
        thread::sleep(Duration::from_millis(500));
        paste::restore(previous);
    }
    pasted.map_err(|e| format!("Text copied, but pasting failed: {e}"))
}

// ---------------------------------------------------------------- commands

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(
    app: AppHandle,
    state: State<AppState>,
    settings: Settings,
) -> Result<(), String> {
    let old = state.settings.lock().unwrap().clone();
    if settings.hotkey.trim().is_empty() {
        return Err("Hotkey cannot be empty".into());
    }

    if settings.hotkey != old.hotkey {
        let gs = app.global_shortcut();
        let _ = gs.unregister(old.hotkey.as_str());
        if let Err(e) = gs.register(settings.hotkey.as_str()) {
            let _ = gs.register(old.hotkey.as_str());
            return Err(format!("Could not use that hotkey: {e}"));
        }
    }

    *state.settings.lock().unwrap() = settings.clone();
    settings::save(&app, &settings)?;

    if settings.model != old.model {
        load_model(&app);
    }
    if settings.mic != old.mic || settings.keep_mic_ready != old.keep_mic_ready {
        state
            .recorder
            .standby(settings.mic.clone(), settings.keep_mic_ready);
    }
    Ok(())
}

#[tauri::command]
fn list_mics() -> Vec<String> {
    audio::list_input_devices()
}

#[tauri::command]
fn list_models(app: AppHandle) -> Vec<ModelInfo> {
    scan_models(&app).into_iter().map(|(m, _)| m).collect()
}

#[tauri::command]
async fn import_model(app: AppHandle) -> Result<Option<String>, String> {
    let picked = app
        .dialog()
        .file()
        .set_title("Choose a Whisper model (.bin)")
        .add_filter("Whisper model", &["bin"])
        .blocking_pick_file();
    let Some(picked) = picked else {
        return Ok(None);
    };
    let src = picked.into_path().map_err(|e| e.to_string())?;
    let name = src
        .file_name()
        .ok_or("Invalid file")?
        .to_string_lossy()
        .into_owned();
    let dir = imported_models_dir(&app).ok_or("No data directory available")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&name);
    if dest != src {
        fs::copy(&src, &dest).map_err(|e| format!("Could not copy model: {e}"))?;
    }
    Ok(Some(name))
}

#[tauri::command]
fn get_status(state: State<AppState>) -> Status {
    state.status.lock().unwrap().clone()
}

#[tauri::command]
fn check_accessibility() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_accessibility_client::accessibility::application_is_trusted()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

#[tauri::command]
fn request_accessibility() {
    #[cfg(target_os = "macos")]
    {
        macos_accessibility_client::accessibility::application_is_trusted_with_prompt();
    }
}

// ---------------------------------------------------------------- app

fn show_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    whisper_rs::install_logging_hooks();

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_settings(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _shortcut, event| match event.state() {
                    ShortcutState::Pressed => on_press(app),
                    ShortcutState::Released => on_release(app),
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            list_mics,
            list_models,
            import_model,
            get_status,
            check_accessibility,
            request_accessibility,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let (settings, first_run) = settings::load(&handle);

            app.manage(AppState {
                settings: Mutex::new(settings.clone()),
                status: Mutex::new(Status {
                    state: "loading".into(),
                    message: String::new(),
                }),
                engine: Arc::new(Mutex::new(None)),
                recorder: Recorder::new(),
                recording: AtomicBool::new(false),
                pending: Mutex::new(0),
            });

            // Tray / menu bar icon.
            let open = MenuItem::with_id(app, "settings", "Settings…", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit VoiceKey", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            TrayIconBuilder::with_id("main")
                .icon(Image::from_bytes(TRAY_BUSY)?)
                .tooltip("VoiceKey")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "settings" => show_settings(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(app)?;

            load_model(&handle);
            app.state::<AppState>()
                .recorder
                .standby(settings.mic.clone(), settings.keep_mic_ready);

            if let Err(e) = app.global_shortcut().register(settings.hotkey.as_str()) {
                set_status(
                    &handle,
                    "error",
                    format!("Could not register hotkey {}: {e}", settings.hotkey),
                );
            }

            if first_run {
                let _ = settings::save(&handle, &settings);
                show_settings(&handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the settings window keeps the app running in the tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running VoiceKey");
}
