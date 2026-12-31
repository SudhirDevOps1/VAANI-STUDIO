//! Microphone capture with CPAL. Audio is converted to 16 kHz mono f32 in the CPAL callback and
//! handed to the recogniser through a bounded channel, so a slow consumer can never make memory
//! grow without limit.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::SyncSender,
        Arc,
    },
};

use cpal::{
    traits::{DeviceTrait, HostTrait, StreamTrait},
    Device, ErrorKind, Stream,
};


use super::resample::{rms_level, Resampler};

/// Audio blocks pushed to the recogniser. Capacity is deliberately small (bounded buffer).
pub const AUDIO_CHANNEL_CAP: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct InputDevice {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("no microphone is available")]
    NoDevice,
    #[error("microphone \"{0}\" was not found")]
    DeviceNotFound(String),
    #[error("the microphone was disconnected")]
    Disconnected,
    #[error("audio backend error: {0}")]
    Backend(String),
}

pub fn list_input_devices() -> Vec<InputDevice> {
    let host = cpal::default_host();
    let default_name = host.default_input_device().and_then(|d| d.description().ok()).map(|x| x.name().to_string());
    let devices = match host.input_devices() {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    devices
        .filter_map(|d: Device| {
            let desc = d.description().ok()?;
            let name = desc.name().to_string();
            let description = format!("{:?}, {:?}", desc.device_type(), desc.interface_type());
            let is_default = default_name.as_deref() == Some(name.as_str());
            Some(InputDevice { name, description, is_default })
        })
        .collect()
}

/// Live meter data shared with the UI (lock-free).
#[derive(Debug, Default)]
pub struct Meter {
    /// Current RMS level (f32 bits).
    pub level: AtomicU32,
    /// 24 most recent level readings, newest last (f32 bits).
    pub bars: [AtomicU32; 24],
    pub next_bar: AtomicU64,
    /// Number of audio blocks dropped because the recogniser fell behind.
    pub dropped: AtomicU64,
}

impl Meter {
    pub fn level(&self) -> f32 {
        f32::from_bits(self.level.load(Ordering::Relaxed))
    }
    pub fn bars(&self) -> Vec<f32> {
        let n = self.bars.len();
        let start = (self.next_bar.load(Ordering::Relaxed) as usize) % n;
        (0..n).map(|i| f32::from_bits(self.bars[(start + i) % n].load(Ordering::Relaxed))).collect()
    }
    fn push(&self, level: f32) {
        self.level.store(level.to_bits(), Ordering::Relaxed);
        let i = self.next_bar.fetch_add(1, Ordering::Relaxed) as usize % self.bars.len();
        self.bars[i].store(level.to_bits(), Ordering::Relaxed);
    }
}

/// A running capture stream. Dropping it stops the microphone immediately.
pub struct Capture {
    stream: Option<Stream>,
    pub meter: Arc<Meter>,
    pub stopped: Arc<AtomicBool>,
}

impl Capture {
    /// Temporarily stop delivering audio without releasing the microphone.
    pub fn pause(&self) {
        if let Some(s) = &self.stream {
            if let Err(e) = s.pause() {
                tracing::warn!(error = %e, "capture pause failed");
            }
        }
    }

    pub fn resume(&self) {
        if let Some(s) = &self.stream {
            if let Err(e) = s.play() {
                tracing::warn!(error = %e, "capture resume failed");
            }
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.stream.take();
    }
}

pub struct CaptureOptions {
    /// Device name; `None` uses the system default.
    pub device: Option<String>,
    pub gain: f32,
    /// Milliseconds of audio per message sent to the recogniser.
    pub block_ms: u32,
}

impl Default for CaptureOptions {
    fn default() -> Self {
        Self { device: None, gain: 1.0, block_ms: 200 }
    }
}

/// Start capturing. `on_error` is invoked (from the audio thread) when the device is lost.
pub fn start(
    opts: &CaptureOptions,
    sender: SyncSender<Vec<f32>>,
    on_error: Arc<dyn Fn(CaptureError) + Send + Sync>,
) -> Result<Capture, CaptureError> {
    let host = cpal::default_host();
    let device = match &opts.device {
        Some(name) => host
            .input_devices()
            .map_err(|e| CaptureError::Backend(e.to_string()))?
            .find(|d| d.description().map(|x| x.name() == name.as_str()).unwrap_or(false))
            .ok_or_else(|| CaptureError::DeviceNotFound(name.clone()))?,
        None => host.default_input_device().ok_or(CaptureError::NoDevice)?,
    };
    let supported = device.default_input_config().map_err(|e| CaptureError::Backend(e.to_string()))?;
    let config = supported.config();
    let meter = Arc::new(Meter::default());
    let stopped = Arc::new(AtomicBool::new(false));
    let block = ((config.sample_rate as u64 * opts.block_ms as u64 / 1000) as usize).max(1);

    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => build_stream(&device, &config, sender.clone(), on_error.clone(), meter.clone(), stopped.clone(), block, opts.gain, |s: &f32| *s),
        cpal::SampleFormat::I16 => build_stream(&device, &config, sender.clone(), on_error.clone(), meter.clone(), stopped.clone(), block, opts.gain, |s: &i16| *s as f32 / 32768.0),
        cpal::SampleFormat::U16 => build_stream(&device, &config, sender.clone(), on_error.clone(), meter.clone(), stopped.clone(), block, opts.gain, |s: &u16| (*s as f32 - 32768.0) / 32768.0),
        cpal::SampleFormat::I32 => build_stream(&device, &config, sender.clone(), on_error.clone(), meter.clone(), stopped.clone(), block, opts.gain, |s: &i32| *s as f32 / 2147483648.0),
        cpal::SampleFormat::F64 => build_stream(&device, &config, sender.clone(), on_error.clone(), meter.clone(), stopped.clone(), block, opts.gain, |s: &f64| *s as f32),
        other => return Err(CaptureError::Backend(format!("unsupported sample format {other:?}"))),
    };
    let stream = stream.map_err(|e| CaptureError::Backend(e.to_string()))?;
    stream.play().map_err(|e| CaptureError::Backend(e.to_string()))?;
    Ok(Capture { stream: Some(stream), meter, stopped: Arc::new(AtomicBool::new(false)) })
}

#[allow(clippy::too_many_arguments)]
fn build_stream<T: cpal::SizedSample>(
    device: &Device,
    config: &cpal::StreamConfig,
    sender: SyncSender<Vec<f32>>,
    on_error: Arc<dyn Fn(CaptureError) + Send + Sync>,
    meter: Arc<Meter>,
    stopped: Arc<AtomicBool>,
    block: usize,
    gain: f32,
    convert: impl Fn(&T) -> f32 + Copy + Send + 'static,
) -> Result<Stream, cpal::Error> {
    let channels = config.channels.max(1) as usize;
    let rate = config.sample_rate;
    let err_stopped = stopped.clone();
    let err_meter = meter.clone();
    let err_cb = move |err: cpal::Error| {
        tracing::warn!(error = %err, "capture stream error");
        err_stopped.store(true, Ordering::Relaxed);
        err_meter.push(0.0);
        let e = if err.kind() == ErrorKind::DeviceNotAvailable { CaptureError::Disconnected } else { CaptureError::Backend(err.to_string()) };
        on_error(e);
    };
    let mut resampler = Resampler::new(rate, super::TARGET_RATE);
    let mut pending: Vec<f32> = Vec::new();
    let mut mono: Vec<f32> = Vec::new();
    let data_cb = move |data: &[T], _: &cpal::InputCallbackInfo| {
        if stopped.load(Ordering::Relaxed) {
            return;
        }
        mono.clear();
        mono.extend(data.chunks_exact(channels).map(|f| f.iter().map(|s| convert(s) * gain).sum::<f32>() / channels as f32));
        meter.push(rms_level(&mono));
        pending.extend(resampler.process(&mono));
        if pending.len() >= block {
            let msg = std::mem::take(&mut pending);
            if sender.try_send(msg).is_err() {
                meter.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    };
    device.build_input_stream(config.clone(), data_cb, err_cb, None)
}
