//! Live voice typing worker: owns the TinyASR `Session` and consumes 16 kHz audio from the capture
//! thread, never blocking the UI.
//!
//! Protocol: the UI sends [`LiveCommand`]s through a channel; the worker answers with [`LiveEvent`]s.

use std::{
    sync::mpsc::{Receiver, Sender},
    sync::Arc,
    time::Instant,
};

use tinyasr::Event;

use super::{engine::Engine, AsrError};

#[derive(Debug)]
pub enum LiveCommand {
    /// 16 kHz mono samples.
    Audio(Vec<f32>),
    Pause,
    Resume,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LiveEvent {
    /// idle | loading | detecting | recording | paused
    State(&'static str),
    /// Current, not-yet-final text.
    Partial(String),
    /// All final text so far.
    Final(String),
    Status(String),
    Finished { text: String, words: Vec<crate::database::WordSpan>, duration_secs: f64, lang: String, auto_detected: bool },
    Error(String),
}

#[derive(Debug, Clone)]
pub struct LiveOptions {
    /// Language code; `None` means "detect automatically" (requires TinyLID).
    pub language: Option<String>,
    pub low_cpu: bool,
}

const RATE: usize = 16_000;

/// Run the live session until `Stop` arrives or the command channel closes.
pub fn run(engine: Arc<Engine>, opts: LiveOptions, rx: Receiver<LiveCommand>, tx: Sender<LiveEvent>) {
    let started = Instant::now();
    let mut committed: Vec<tinyasr::Word> = Vec::new();
    let mut received: u64 = 0;
    let mut paused = false;
    let mut last_partial = String::new();

    // Phase 1: bring up the recognizer (optionally detecting the language from the first seconds).
    let _ = tx.send(LiveEvent::State(if opts.language.is_none() { "detecting" } else { "loading" }));
    let models: Arc<tinyasr::Models>;
    let (lang, auto_detected);
    let mut prebuffer: Vec<f32> = Vec::new();
    loop {
        if opts.language.is_some() {
            let code = opts.language.clone().unwrap();
            match engine.recognizer_for(&code) {
                Ok((m, _)) => {
                    models = m;
                    lang = code;
                    auto_detected = false;
                    break;
                }
                Err(e) => {
                    let _ = tx.send(LiveEvent::Error(e.to_string()));
                    let _ = tx.send(LiveEvent::State("idle"));
                    return;
                }
            }
        }
        // Automatic detection: collect speech until TinyLID is confident enough.
        match rx.recv() {
            Ok(LiveCommand::Audio(a)) => {
                if paused {
                    continue;
                }
                received += a.len() as u64;
                prebuffer.extend_from_slice(&a);
                let _ = tx.send(LiveEvent::State(if paused { "paused" } else { "detecting" }));
            }
            Ok(LiveCommand::Pause) => {
                paused = true;
                let _ = tx.send(LiveEvent::State("paused"));
                continue;
            }
            Ok(LiveCommand::Resume) => {
                paused = false;
                let _ = tx.send(LiveEvent::State("detecting"));
                continue;
            }
            Ok(LiveCommand::Stop) | Err(_) => {
                let _ = tx.send(LiveEvent::State("idle"));
                return;
            }
        }
        if prebuffer.len() < RATE {
            continue;
        }
        if prebuffer.len() > 30 * RATE {
            let excess = prebuffer.len() - 30 * RATE;
            prebuffer.drain(..excess);
        }
        match engine.detect_language(&prebuffer) {
            Ok((l, p)) => {
                let _ = tx.send(LiveEvent::Status(format!("Detected {} ({:.0}% confidence)", crate::language::display_name(&l), p * 100.0)));
                match engine.recognizer_for(&l) {
                    Ok((m, _)) => {
                        models = m;
                        lang = l;
                        auto_detected = true;
                        break;
                    }
                    Err(e) => {
                        let _ = tx.send(LiveEvent::Error(e.to_string()));
                        let _ = tx.send(LiveEvent::State("idle"));
                        return;
                    }
                }
            }
            Err(AsrError::LanguageNotDetected) => continue, // keep listening (no clear speech yet)
            Err(e) => {
                let _ = tx.send(LiveEvent::Error(e.to_string()));
                let _ = tx.send(LiveEvent::State("idle"));
                return;
            }
        }
    }

    // Phase 2: the streaming session. It borrows `models`, which stays alive in this scope.
    let mut session = {
        let mut o = tinyasr::Options::default();
        o.low_cpu = opts.low_cpu;
        match tinyasr::Session::new(&models, &lang, o) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(LiveEvent::Error(AsrError::Model(e).to_string()));
                let _ = tx.send(LiveEvent::State("idle"));
                return;
            }
        }
    };
    let _ = tx.send(LiveEvent::Status(format!("Recognising in {}", crate::language::display_name(&lang))));
    let _ = tx.send(LiveEvent::State(if paused { "paused" } else { "recording" }));

    if !prebuffer.is_empty() && !paused {
        process(session.push(&prebuffer), &mut committed, &mut last_partial, &tx);
    }

    loop {
        match rx.recv() {
            Ok(LiveCommand::Audio(a)) => {
                if paused {
                    continue;
                }
                received += a.len() as u64;
                process(session.push(&a), &mut committed, &mut last_partial, &tx);
            }
            Ok(LiveCommand::Pause) => {
                paused = true;
                let _ = tx.send(LiveEvent::State("paused"));
            }
            Ok(LiveCommand::Resume) => {
                paused = false;
                let _ = tx.send(LiveEvent::State("recording"));
            }
            Ok(LiveCommand::Stop) | Err(_) => break,
        }
    }

    // Phase 3: freeze and report.
    process(session.finish(), &mut committed, &mut last_partial, &tx);
    let duration = (received as f64 / RATE as f64).max(committed.last().map(|w| w.end as f64).unwrap_or(0.0));
    let _ = tx.send(LiveEvent::Finished {
        text: super::words_to_text(&committed),
        words: committed.iter().map(crate::database::WordSpan::from_tiny).collect(),
        duration_secs: duration,
        lang,
        auto_detected,
    });
    let _ = tx.send(LiveEvent::State("idle"));
    tracing::info!(audio_secs = received as f64 / RATE as f64, wall_secs = started.elapsed().as_secs_f64(), words = committed.len(), "live session ended");
}

fn process(events: Vec<Event>, committed: &mut Vec<tinyasr::Word>, last_partial: &mut String, tx: &Sender<LiveEvent>) {
    for e in events {
        match e {
            Event::Commit(words) => {
                committed.extend(words);
                let _ = tx.send(LiveEvent::Final(super::words_to_text(committed)));
                if !last_partial.is_empty() {
                    *last_partial = String::new();
                    let _ = tx.send(LiveEvent::Partial(String::new()));
                }
            }
            Event::Replace(words) => {
                *committed = words;
                let _ = tx.send(LiveEvent::Final(super::words_to_text(committed)));
            }
            Event::Partial { open, tail } => {
                let mut text = super::words_to_text(&open);
                let tail_text = super::words_to_text(&tail);
                if !text.is_empty() && !tail_text.is_empty() && !tail.first().map(|w| w.join).unwrap_or(false) {
                    text.push(' ');
                }
                text.push_str(&tail_text);
                if text != *last_partial {
                    *last_partial = text.clone();
                    let _ = tx.send(LiveEvent::Partial(text));
                }
            }
            Event::Eou { .. } => {}
        }
    }
}
