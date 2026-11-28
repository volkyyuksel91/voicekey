//! Local Whisper transcription (whisper.cpp). No network access anywhere.

use std::{path::Path, sync::Mutex};
use whisper_rs::{
    get_lang_id, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
    WhisperState,
};

use crate::audio::TARGET_RATE;

pub struct Engine {
    _ctx: WhisperContext,
    /// One long-lived state: it keeps the encoder window ("audio context") of
    /// the previous run, which also makes language detection cheap.
    state: Mutex<WhisperState>,
    pub model_file: String,
}

/// Encoder frames per second of audio (1500 frames cover Whisper's 30 s window).
const FRAMES_PER_SEC: f32 = 50.0;
const MIN_AUDIO_CTX: i32 = 256;

/// Whisper always encodes a full 30 s window, even for a 3 s clip. Shrinking
/// the window to the clip length makes short dictations several times faster.
/// Returns 0 (= full window) for long recordings.
fn audio_ctx_for(samples: usize) -> i32 {
    let secs = samples as f32 / TARGET_RATE as f32;
    if secs > 24.0 {
        return 0;
    }
    ((secs * FRAMES_PER_SEC).ceil() as i32 + 96).clamp(MIN_AUDIO_CTX, 1500)
}

fn base_params<'a>(n_threads: usize, lang: &'a str, audio_ctx: i32) -> FullParams<'a, 'a> {
    let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
    params.set_n_threads(n_threads as i32);
    params.set_language(Some(lang));
    params.set_audio_ctx(audio_ctx);
    params.set_translate(false);
    params.set_no_context(true);
    params.set_no_timestamps(true);
    params.set_suppress_blank(true);
    params.set_suppress_nst(true);
    params.set_print_special(false);
    params.set_print_progress(false);
    params.set_print_realtime(false);
    params.set_print_timestamps(false);
    params
}

pub struct Transcript {
    pub text: String,
    pub language: String,
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8)
}

impl Engine {
    pub fn load(path: &Path) -> Result<Self, String> {
        let p = path.to_str().ok_or("Model path is not valid UTF-8")?;
        let ctx = WhisperContext::new_with_params(p, WhisperContextParameters::default())
            .map_err(|e| format!("Could not load model: {e}"))?;
        let mut state = ctx.create_state().map_err(|e| e.to_string())?;

        // Warm-up on a second of silence: initialises the GPU backend and sets a
        // small encoder window so the first real dictation is not the slow one.
        let silence = vec![0.0f32; TARGET_RATE as usize + TARGET_RATE as usize / 5];
        let _ = state.full(base_params(threads(), "en", MIN_AUDIO_CTX), &silence);

        Ok(Self {
            _ctx: ctx,
            state: Mutex::new(state),
            model_file: path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    }

    /// `language` is "auto" (pick between Dutch and English), "nl" or "en".
    /// Resets the encoder window to a small size so the next language
    /// detection only looks at the first few seconds (cheap). Call after a
    /// transcription has been delivered.
    pub fn reprime(&self) {
        if let Ok(mut state) = self.state.lock() {
            let silence = vec![0.0f32; TARGET_RATE as usize + TARGET_RATE as usize / 5];
            let _ = state.full(base_params(threads(), "en", MIN_AUDIO_CTX), &silence);
        }
    }

    /// `fast` shrinks the encoder window to the clip length: several times
    /// quicker, but Whisper is then more likely to repeat or invent words.
    pub fn transcribe(&self, audio: &[f32], language: &str, fast: bool) -> Result<Transcript, String> {
        let audio = trim_trailing_silence(audio);
        let empty = |lang: &str| Transcript {
            text: String::new(),
            language: lang.to_string(),
        };

        // Ignore accidental taps and silence (Whisper hallucinates on silence).
        if audio.len() < (TARGET_RATE as usize * 3) / 10 {
            return Ok(empty(language));
        }
        let rms = (audio.iter().map(|s| s * s).sum::<f32>() / audio.len() as f32).sqrt();
        if rms < 0.002 {
            return Ok(empty(language));
        }

        // whisper.cpp wants at least one second of audio.
        let mut samples = audio.to_vec();
        let min_len = TARGET_RATE as usize + TARGET_RATE as usize / 5;
        if samples.len() < min_len {
            samples.resize(min_len, 0.0);
        }

        let n_threads = threads();
        let mut state = self.state.lock().map_err(|e| e.to_string())?;

        let lang: &str = match language {
            "nl" => "nl",
            "en" => "en",
            _ => {
                // Detect, but only ever choose between Dutch and English.
                state
                    .pcm_to_mel(&samples, n_threads)
                    .map_err(|e| e.to_string())?;
                match state.lang_detect(0, n_threads) {
                    Ok((_, probs)) => {
                        let p = |code: &str| {
                            get_lang_id(code)
                                .and_then(|id| probs.get(id as usize).copied())
                                .unwrap_or(0.0)
                        };
                        if p("nl") >= p("en") {
                            "nl"
                        } else {
                            "en"
                        }
                    }
                    Err(_) => "en",
                }
            }
        };

        let audio_ctx = if fast { audio_ctx_for(samples.len()) } else { 0 };
        let params = base_params(n_threads, lang, audio_ctx);

        state.full(params, &samples).map_err(|e| e.to_string())?;

        let mut text = String::new();
        for segment in state.as_iter() {
            if let Ok(s) = segment.to_str_lossy() {
                text.push_str(&s);
            }
        }

        Ok(Transcript {
            text: clean(&text),
            language: lang.to_string(),
        })
    }
}

/// Strips non-speech tags like "[BLANK_AUDIO]" or "(muziek)" and tidies spaces.
fn clean(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut depth = 0usize;
    for c in raw.chars() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Drops silence after the last spoken sound (keeping a short tail). Whisper
/// tends to "continue the sentence" when a clip ends in silence.
fn trim_trailing_silence(audio: &[f32]) -> &[f32] {
    let frame = TARGET_RATE as usize / 50; // 20 ms
    if audio.len() < frame * 10 {
        return audio;
    }
    let rms: Vec<f32> = audio
        .chunks(frame)
        .map(|c| (c.iter().map(|s| s * s).sum::<f32>() / c.len() as f32).sqrt())
        .collect();
    let peak = rms.iter().cloned().fold(0.0f32, f32::max);
    let threshold = (peak * 0.06).max(0.003);
    match rms.iter().rposition(|&r| r > threshold) {
        Some(last) => {
            let end = ((last + 1) * frame + TARGET_RATE as usize * 3 / 10).min(audio.len());
            &audio[..end]
        }
        None => audio,
    }
}
