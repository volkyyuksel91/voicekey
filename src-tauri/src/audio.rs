//! Microphone capture. cpal streams are not `Send` on every platform, so a
//! dedicated thread owns the stream and is driven through a channel.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Sender},
        Arc, Mutex,
    },
};

pub const TARGET_RATE: u32 = 16_000;
/// Safety cap so a stuck key can't eat all memory (10 minutes of mono audio).
const MAX_SECONDS: usize = 600;
/// Audio kept from just before the key press while standing by.
const PRE_ROLL_MS: usize = 400;

enum Cmd {
    /// Keep the microphone open between dictations (or not).
    Standby(Option<String>, bool),
    Start(Option<String>, Sender<Result<(), String>>),
    Stop(Sender<Vec<f32>>),
}

#[derive(Clone)]
pub struct Recorder {
    tx: Sender<Cmd>,
}

/// Audio shared with the stream callback.
#[derive(Default)]
struct Shared {
    recording: bool,
    /// The last moments before the key was pressed (only while standing by).
    pre: VecDeque<f32>,
    rec: Vec<f32>,
}

struct Active {
    _stream: cpal::Stream,
    shared: Arc<Mutex<Shared>>,
    dead: Arc<AtomicBool>,
    rate: u32,
    device: Option<String>,
}

impl Recorder {
    pub fn new() -> Self {
        let (tx, rx) = channel::<Cmd>();
        std::thread::Builder::new()
            .name("voicekey-audio".into())
            .spawn(move || {
                let mut active: Option<Active> = None;
                let mut keep_ready = false;
                for cmd in rx {
                    match cmd {
                        Cmd::Standby(device, on) => {
                            keep_ready = on;
                            let recording = active
                                .as_ref()
                                .map(|a| a.shared.lock().unwrap().recording)
                                .unwrap_or(false);
                            if recording {
                                continue;
                            }
                            active = None;
                            if on {
                                active = open(device).ok();
                            }
                        }
                        Cmd::Start(device, reply) => {
                            let usable = active.as_ref().is_some_and(|a| {
                                a.device == device && !a.dead.load(Ordering::SeqCst)
                            });
                            let res = if usable {
                                Ok(())
                            } else {
                                active = None;
                                open(device).map(|a| active = Some(a))
                            };
                            if let Some(a) = &active {
                                let mut sh = a.shared.lock().unwrap();
                                sh.rec = sh.pre.drain(..).collect();
                                sh.recording = true;
                            }
                            let _ = reply.send(res);
                        }
                        Cmd::Stop(reply) => {
                            let out = match &active {
                                Some(a) => {
                                    let samples = {
                                        let mut sh = a.shared.lock().unwrap();
                                        sh.recording = false;
                                        std::mem::take(&mut sh.rec)
                                    };
                                    resample(&samples, a.rate, TARGET_RATE)
                                }
                                None => Vec::new(),
                            };
                            if !keep_ready {
                                active = None; // closes the microphone
                            }
                            let _ = reply.send(out);
                        }
                    }
                }
            })
            .expect("failed to start audio thread");
        Self { tx }
    }

    /// With `on`, the microphone stays open so recording starts instantly
    /// (and includes the split second before the key press).
    pub fn standby(&self, device: Option<String>, on: bool) {
        let _ = self.tx.send(Cmd::Standby(device, on));
    }

    pub fn start(&self, device: Option<String>) -> Result<(), String> {
        let (tx, rx) = channel();
        self.tx
            .send(Cmd::Start(device, tx))
            .map_err(|e| e.to_string())?;
        rx.recv().map_err(|e| e.to_string())?
    }

    /// Stops recording and returns mono 16 kHz samples.
    pub fn stop(&self) -> Vec<f32> {
        let (tx, rx) = channel();
        if self.tx.send(Cmd::Stop(tx)).is_err() {
            return Vec::new();
        }
        rx.recv().unwrap_or_default()
    }
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_string())
}

pub fn list_input_devices() -> Vec<String> {
    let host = cpal::default_host();
    let mut names: Vec<String> = host
        .input_devices()
        .map(|it| it.filter_map(|d| device_name(&d)).collect())
        .unwrap_or_default();
    names.dedup();
    names
}

fn open(device: Option<String>) -> Result<Active, String> {
    let host = cpal::default_host();
    let dev = device
        .clone()
        .and_then(|wanted| {
            host.input_devices()
                .ok()?
                .find(|d| device_name(d).as_deref() == Some(wanted.as_str()))
        })
        .or_else(|| host.default_input_device())
        .ok_or("No microphone found")?;

    let supported = dev
        .default_input_config()
        .map_err(|e| format!("Microphone unavailable: {e}"))?;
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    let config = supported.config();

    let shared = Arc::new(Mutex::new(Shared::default()));
    let dead = Arc::new(AtomicBool::new(false));
    let max_len = rate as usize * MAX_SECONDS;
    let pre_len = rate as usize * PRE_ROLL_MS / 1000;

    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let shared = shared.clone();
            let dead = dead.clone();
            dev.build_input_stream(
                config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let mut sh = shared.lock().unwrap();
                    let recording = sh.recording;
                    if recording && sh.rec.len() >= max_len {
                        return;
                    }
                    for frame in data.chunks(channels.max(1)) {
                        let sum: f32 = frame.iter().map(|s| $conv(*s)).sum();
                        let v = sum / frame.len() as f32;
                        if recording {
                            sh.rec.push(v);
                        } else {
                            sh.pre.push_back(v);
                        }
                    }
                    while sh.pre.len() > pre_len {
                        sh.pre.pop_front();
                    }
                },
                move |e| {
                    eprintln!("audio stream error: {e}");
                    dead.store(true, Ordering::SeqCst);
                },
                None,
            )
        }};
    }

    let stream = match format {
        cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
        cpal::SampleFormat::I16 => build!(i16, |s: i16| s as f32 / 32_768.0),
        cpal::SampleFormat::U16 => build!(u16, |s: u16| (s as f32 - 32_768.0) / 32_768.0),
        cpal::SampleFormat::I32 => build!(i32, |s: i32| s as f32 / 2_147_483_648.0),
        other => return Err(format!("Unsupported microphone sample format: {other:?}")),
    }
    .map_err(|e| format!("Could not open microphone: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Could not start microphone: {e}"))?;

    Ok(Active {
        _stream: stream,
        shared,
        dead,
        rate,
        device,
    })
}

/// Box-filter low-pass followed by linear interpolation. Plenty for speech.
fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if input.is_empty() || from == to {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;

    let filtered: Vec<f32> = if ratio > 1.0 {
        let w = ratio.round().max(1.0) as usize;
        let mut out = Vec::with_capacity(input.len());
        let mut acc = 0.0f32;
        for i in 0..input.len() {
            acc += input[i];
            if i >= w {
                acc -= input[i - w];
            }
            out.push(acc / w.min(i + 1) as f32);
        }
        out
    } else {
        input.to_vec()
    };

    let out_len = (filtered.len() as f64 / ratio) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = filtered[idx];
        let b = filtered[(idx + 1).min(filtered.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}
