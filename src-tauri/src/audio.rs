//! Microphone capture. cpal streams are not `Send` on every platform, so a
//! dedicated thread owns the stream and is driven through a channel.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::{
    mpsc::{channel, Sender},
    Arc, Mutex,
};

pub const TARGET_RATE: u32 = 16_000;
/// Safety cap so a stuck key can't eat all memory (10 minutes of mono audio).
const MAX_SECONDS: usize = 600;

enum Cmd {
    Start(Option<String>, Sender<Result<(), String>>),
    Stop(Sender<Vec<f32>>),
}

#[derive(Clone)]
pub struct Recorder {
    tx: Sender<Cmd>,
}

struct Active {
    _stream: cpal::Stream,
    buf: Arc<Mutex<Vec<f32>>>,
    rate: u32,
}

impl Recorder {
    pub fn new() -> Self {
        let (tx, rx) = channel::<Cmd>();
        std::thread::Builder::new()
            .name("voicekey-audio".into())
            .spawn(move || {
                let mut active: Option<Active> = None;
                for cmd in rx {
                    match cmd {
                        Cmd::Start(device, reply) => {
                            active = None;
                            let res = open(device).map(|a| active = Some(a));
                            let _ = reply.send(res);
                        }
                        Cmd::Stop(reply) => {
                            let out = match active.take() {
                                Some(a) => {
                                    let rate = a.rate;
                                    let buf = a.buf.clone();
                                    drop(a); // stops the stream
                                    let samples = std::mem::take(&mut *buf.lock().unwrap());
                                    resample(&samples, rate, TARGET_RATE)
                                }
                                None => Vec::new(),
                            };
                            let _ = reply.send(out);
                        }
                    }
                }
            })
            .expect("failed to start audio thread");
        Self { tx }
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

    let buf = Arc::new(Mutex::new(Vec::<f32>::with_capacity(rate as usize * 30)));
    let max_len = rate as usize * MAX_SECONDS;
    let on_err = |e| eprintln!("audio stream error: {e}");

    macro_rules! build {
        ($t:ty, $conv:expr) => {{
            let buf = buf.clone();
            dev.build_input_stream(
                config,
                move |data: &[$t], _: &cpal::InputCallbackInfo| {
                    let mut b = buf.lock().unwrap();
                    if b.len() >= max_len {
                        return;
                    }
                    for frame in data.chunks(channels.max(1)) {
                        let sum: f32 = frame.iter().map(|s| $conv(*s)).sum();
                        b.push(sum / frame.len() as f32);
                    }
                },
                on_err,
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
        buf,
        rate,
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
