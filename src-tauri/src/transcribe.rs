//! Local Whisper transcription (whisper.cpp). No network access anywhere.

use std::path::Path;
use whisper_rs::{
    get_lang_id, FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters,
};

use crate::audio::TARGET_RATE;

pub struct Engine {
    ctx: WhisperContext,
    pub model_file: String,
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
        Ok(Self {
            ctx,
            model_file: path
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
                .unwrap_or_default(),
        })
    }

    /// `language` is "auto" (pick between Dutch and English), "nl" or "en".
    pub fn transcribe(&self, audio: &[f32], language: &str) -> Result<Transcript, String> {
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
        let mut state = self.ctx.create_state().map_err(|e| e.to_string())?;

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

        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_n_threads(n_threads as i32);
        params.set_language(Some(lang));
        params.set_translate(false);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_suppress_nst(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);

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
