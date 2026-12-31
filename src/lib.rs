//! Vaani Studio library: everything except the executable entry point, so integration tests can
//! drive the audio pipeline, the TinyASR engine and the database directly.

#![forbid(unsafe_op_in_unsafe_fn)]

pub mod app;
pub mod asr;
pub mod audio;
pub mod database;
pub mod export;
pub mod language;
pub mod models;
pub mod performance;
pub mod settings;
pub mod transcription;
pub mod windows;

slint::include_modules!();
