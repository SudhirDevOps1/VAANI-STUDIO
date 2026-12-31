//! Language registry: which languages Vaani Studio offers and which TinyASR model file recognises each.
//!
//! Only languages that the pinned TinyASR models actually contain are listed here. Nothing else is
//! advertised in the UI. The codes are the ones used in the model files (verified by loading them in
//! `tests/asr_integration.rs`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Language {
    /// BCP-47-ish code used by TinyASR model files (`hi`, `en`, ...).
    pub code: &'static str,
    /// Display name.
    pub name: &'static str,
    /// Native spelling shown in the UI.
    pub native: &'static str,
    /// Identifier of the model pack that contains this language (see `crate::models::catalog`).
    pub pack: &'static str,
}

/// The eleven languages prioritised by the product, all backed by pinned TinyASR model files.
pub const LANGUAGES: &[Language] = &[
    Language { code: "hi", name: "Hindi",     native: "हिन्दी",     pack: "hi-mr-ur" },
    Language { code: "en", name: "English",  native: "English",   pack: "en-ru-uk" },
    Language { code: "pa", name: "Punjabi",  native: "ਪੰਜਾਬੀ",     pack: "gu-bn-pa-si-or-as" },
    Language { code: "bn", name: "Bengali",  native: "বাংলা",     pack: "gu-bn-pa-si-or-as" },
    Language { code: "mr", name: "Marathi",  native: "मराठी",     pack: "hi-mr-ur" },
    Language { code: "gu", name: "Gujarati", native: "ગુજરાતી",   pack: "gu-bn-pa-si-or-as" },
    Language { code: "ta", name: "Tamil",    native: "தமிழ்",     pack: "ta-te-kn-ml" },
    Language { code: "te", name: "Telugu",   native: "తెలుగు",    pack: "ta-te-kn-ml" },
    Language { code: "kn", name: "Kannada",  native: "ಕನ್ನಡ",    pack: "ta-te-kn-ml" },
    Language { code: "ml", name: "Malayalam", native: "മലയാളം", pack: "ta-te-kn-ml" },
    Language { code: "ur", name: "Urdu",     native: "اردو",      pack: "hi-mr-ur" },
];

pub fn by_code(code: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.code.eq_ignore_ascii_case(code))
}

pub fn by_pack(pack: &str) -> impl Iterator<Item = &'static Language> {
    LANGUAGES.iter().filter(move |l| l.pack == pack)
}

pub fn display_name(code: &str) -> String {
    by_code(code).map(|l| l.name.to_string()).unwrap_or_else(|| code.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_maps_to_a_known_pack() {
        for l in LANGUAGES {
            assert!(crate::models::pack(l.pack).is_some(), "{} -> {}", l.code, l.pack);
        }
    }

    #[test]
    fn all_eleven_prioritised_languages_are_present() {
        for c in ["hi", "en", "pa", "bn", "mr", "gu", "ta", "te", "kn", "ml", "ur"] {
            assert!(by_code(c).is_some(), "missing {c}");
        }
        assert_eq!(LANGUAGES.len(), 11);
    }
}
