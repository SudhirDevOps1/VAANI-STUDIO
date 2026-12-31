//! TinyASR integration: model loading/caching, live streaming sessions and offline file transcription.
//!
//! The engine never picks a substitute recogniser: if the model for a language is not installed,
//! the call fails with a clear message so the UI can guide the user to the Model Manager.

pub mod engine;
pub mod file;
pub mod live;

pub use engine::Engine;
pub use file::{FileEvent, FileTask};
pub use live::{LiveCommand, LiveEvent};

#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    #[error("the model for {0} is not installed — download it in Model Manager")]
    ModelMissing(String),
    #[error("the speech activity detector is not installed — download it in Model Manager")]
    VadMissing,
    #[error("language detection needs the TinyLID model — download it in Model Manager")]
    LidMissing,
    #[error("could not detect the language from this audio; choose it manually")]
    LanguageNotDetected,
    #[error("unknown language: {0}")]
    UnknownLanguage(String),
    #[error("model error: {0}")]
    Model(String),
    #[error("{0}")]
    Other(String),
}

/// Join TinyASR words into display text (honouring `join` words that attach to the previous word).
pub fn words_to_text(words: &[tinyasr::Word]) -> String {
    let mut out = String::new();
    for w in words {
        if !out.is_empty() && !w.join {
            out.push(' ');
        }
        out.push_str(&w.text);
    }
    out
}
