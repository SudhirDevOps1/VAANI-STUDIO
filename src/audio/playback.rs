//! Audio playback for the transcription studio (CPAL output stream, resampled to the device rate).

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use super::resample::Resampler;

#[derive(Debug, thiserror::Error)]
pub enum PlaybackError {
    #[error("no audio output device is available")]
    NoDevice,
    #[error("audio backend error: {0}")]
    Backend(String),
}

/// Position in source samples (16 kHz), shared with the UI.
pub struct Playback {
    _stream: cpal::Stream,
    pub position: Arc<AtomicU64>,
    paused: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
    seek: Arc<AtomicU64>,
    total: u64,
}

impl Playback {
    /// Start playing `samples` (16 kHz mono) from `start_sample`. Dropping the value stops playback.
    pub fn start(samples: Arc<Vec<f32>>, start_sample: u64) -> Result<Self, PlaybackError> {
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or(PlaybackError::NoDevice)?;
        let supported = device.default_output_config().map_err(|e| PlaybackError::Backend(e.to_string()))?;
        let config = supported.config();
        let rate = config.sample_rate;
        let channels = config.channels.max(1) as usize;
        let position = Arc::new(AtomicU64::new(start_sample));
        let paused = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let seek = Arc::new(AtomicU64::new(u64::MAX));
        let seek_cb = seek.clone();
        let total = samples.len() as u64;
        if supported.sample_format() != cpal::SampleFormat::F32 {
            return Err(PlaybackError::Backend("output device does not support f32".into()));
        }

        let pos = position.clone();
        let fin = finished.clone();
        let pause = paused.clone();
        let mut resampler = Resampler::new(super::TARGET_RATE, rate);
        let mut pending: std::collections::VecDeque<f32> = Default::default();
        let mut cursor = start_sample as usize;
        let mut at_end = false;
        let stream = device
            .build_output_stream(
                config.clone(),
                move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
                    if pause.load(Ordering::Relaxed) {
                        out.fill(0.0);
                        return;
                    }
                    let requested = seek_cb.swap(u64::MAX, Ordering::Relaxed);
                    if requested != u64::MAX {
                        cursor = requested.min(total) as usize;
                        resampler = Resampler::new(super::TARGET_RATE, rate);
                        pending.clear();
                        at_end = false;
                        fin.store(false, Ordering::Relaxed);
                    }
                    let need = out.len() / channels * channels;
                    // Produce resampled audio in ~10 ms source chunks until the callback is satisfied.
                    while pending.len() < need && !at_end {
                        let end = (cursor + 160).min(samples.len());
                        let chunk = &samples[cursor..end];
                        pending.extend(resampler.process(chunk));
                        cursor = end;
                        if cursor >= samples.len() {
                            pending.extend(resampler.flush());
                            at_end = true;
                        }
                    }
                    let take = pending.len().min(need);
                    for (o, s) in out.iter_mut().zip(pending.drain(..take)) {
                        *o = s;
                    }
                    if take < need {
                        out[take..].fill(0.0);
                        if at_end {
                            fin.store(true, Ordering::Relaxed);
                        }
                    }
                    pos.store(cursor as u64, Ordering::Relaxed);
                },
                |err| tracing::warn!(?err, "playback error"),
                None,
            )
            .map_err(|e| PlaybackError::Backend(e.to_string()))?;
        stream.play().map_err(|e| PlaybackError::Backend(e.to_string()))?;
        Ok(Self { _stream: stream, position, paused, finished, seek, total })
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn position_secs(&self) -> f64 {
        self.position.load(Ordering::Relaxed) as f64 / super::TARGET_RATE as f64
    }

    pub fn seek(&self, sample: u64) {
        self.seek.store(sample.min(self.total), Ordering::Relaxed);
    }

    pub fn total_secs(&self) -> f64 {
        self.total as f64 / super::TARGET_RATE as f64
    }
}
