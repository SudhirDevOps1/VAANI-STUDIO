//! Transcript export: plain text, SRT/VTT subtitles and JSON with word timestamps.
//!
//! Subtitles are built from word timestamps: a cue ends when it reaches `MAX_CHARS` characters or
//! `MAX_SECS` seconds, always at a word boundary, never splitting a word.

use std::path::Path;

use crate::database::{TranscriptionRecord, WordSpan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Txt,
    Srt,
    Vtt,
    Json,
}

impl Format {
    pub fn from_path(p: &Path) -> Option<Format> {
        match p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
            Some("txt") => Some(Format::Txt),
            Some("srt") => Some(Format::Srt),
            Some("vtt") => Some(Format::Vtt),
            Some("json") => Some(Format::Json),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Txt => "txt",
            Format::Srt => "srt",
            Format::Vtt => "vtt",
            Format::Json => "json",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Format::Txt => "text/plain",
            Format::Srt | Format::Vtt => "text/vtt",
            Format::Json => "application/json",
        }
    }
}

const MAX_CHARS: usize = 42;
const MAX_SECS: f32 = 6.0;

/// Plain text: words joined, with a line break at long pauses (> 1.5 s) when timestamps exist.
pub fn plain_text(rec: &TranscriptionRecord) -> String {
    if rec.words.is_empty() {
        return rec.text.clone();
    }
    let mut out = String::new();
    let mut prev_end = 0f32;
    for w in &rec.words {
        if !out.is_empty() {
            if w.start - prev_end > 1.5 || out.ends_with(['.', '?', '!', '।']) && w.start - prev_end > 0.8 {
                out.push_str("\n\n");
            } else if !w.join {
                out.push(' ');
            }
        }
        out.push_str(&w.text);
        prev_end = w.end;
    }
    out
}

/// Group words into caption cues.
pub fn cues(words: &[WordSpan]) -> Vec<(f32, f32, String)> {
    let mut out = Vec::new();
    let mut cur: Vec<WordSpan> = Vec::new();
    let mut chars = 0usize;
    for w in words {
        let pause = cur.last().map(|p: &WordSpan| w.start - p.end > 1.0).unwrap_or(false);
        if !cur.is_empty() && (pause || chars + w.text.len() > MAX_CHARS || w.end - cur[0].start > MAX_SECS) {
            out.push((cur[0].start, cur[cur.len() - 1].end, WordSpan::join_text(&cur)));
            cur.clear();
            chars = 0;
        }
        chars += w.text.len();
        cur.push(w.clone());
    }
    if !cur.is_empty() {
        out.push((cur[0].start, cur[cur.len() - 1].end, WordSpan::join_text(&cur)));
    }
    out
}

fn stamp(secs: f32, sep: &str) -> String {
    let ms = (secs * 1000.0).round() as u64;
    format!("{:02}:{:02}:{:02}{}{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, sep, ms % 1000)
}

pub fn srt(rec: &TranscriptionRecord) -> String {
    cues(&rec.words).iter().enumerate().map(|(i, (s, e, t))| format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(*s, ","), stamp(*e, ","), t)).collect()
}

pub fn vtt(rec: &TranscriptionRecord) -> String {
    let mut out = String::from("WEBVTT\n\n");
    for (i, (s, e, t)) in cues(&rec.words).iter().enumerate() {
        out.push_str(&format!("{}\n{} --> {}\n{}\n\n", i + 1, stamp(*s, "."), stamp(*e, "."), t));
    }
    out
}

pub fn json(rec: &TranscriptionRecord) -> String {
    #[derive(serde::Serialize)]
    struct W<'a> {
        text: &'a str,
        start: f32,
        end: f32,
    }
    #[derive(serde::Serialize)]
    struct Doc<'a> {
        name: &'a str,
        language: &'a str,
        auto_detected: bool,
        duration_secs: f64,
        created_at: &'a str,
        text: &'a str,
        words: Vec<W<'a>>,
    }
    let doc = Doc {
        name: &rec.name,
        language: &rec.lang,
        auto_detected: rec.auto_detected,
        duration_secs: rec.duration_secs,
        created_at: &rec.created_at,
        text: &rec.text,
        words: rec.words.iter().map(|w| W { text: &w.text, start: w.start, end: w.end }).collect(),
    };
    serde_json::to_string_pretty(&doc).expect("serialize")
}

/// Render a record in the requested format and write it to `path`.
pub fn write(rec: &TranscriptionRecord, format: Format, path: &Path) -> std::io::Result<()> {
    let body = match format {
        Format::Txt => plain_text(rec),
        Format::Srt => srt(rec),
        Format::Vtt => vtt(rec),
        Format::Json => json(rec),
    };
    std::fs::write(path, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec() -> TranscriptionRecord {
        let words = [("Hello", 0.0, 0.4), ("world.", 0.5, 0.9), ("Second", 3.0, 3.4), ("line", 3.5, 3.9), ("here", 4.0, 4.3)]
            .iter()
            .map(|(t, s, e)| WordSpan { text: t.to_string(), start: *s, end: *e, join: false })
            .collect();
        TranscriptionRecord {
            id: 1,
            name: "test.wav".into(),
            kind: 1,
            lang: "en".into(),
            auto_detected: false,
            text: "Hello world. Second line here".into(),
            words,
            duration_secs: 4.3,
            word_count: 5,
            created_at: "2026-01-01 10:00:00".into(),
            updated_at: "2026-01-01 10:00:00".into(),
            source_path: None,
            source_size: 0,
        }
    }

    #[test]
    fn plain_text_breaks_at_pauses() {
        assert_eq!(plain_text(&rec()), "Hello world.\n\nSecond line here");
    }

    #[test]
    fn srt_has_two_cues() {
        let s = srt(&rec());
        assert!(s.starts_with("1\n00:00:00,000 --> 00:00:00,900\nHello world.\n\n2\n00:00:03,000 --> 00:00:04,300\nSecond line here\n\n"), "{s}");
    }

    #[test]
    fn vtt_header_and_json_fields() {
        assert!(vtt(&rec()).starts_with("WEBVTT\n\n1\n00:00:00.000 --> 00:00:00.900"));
        let j = json(&rec());
        let v: serde_json::Value = serde_json::from_str(&j).unwrap();
        assert_eq!(v["words"][1]["text"], "world.");
        assert_eq!(v["language"], "en");
    }

    #[test]
    fn cues_respect_limits() {
        let words: Vec<WordSpan> = (0..20).map(|i| WordSpan { text: format!("w{i}"), start: i as f32 * 0.5, end: i as f32 * 0.5 + 0.4, join: false }).collect();
        for (s, e, t) in cues(&words) {
            assert!(t.len() <= MAX_CHARS || t.split_whitespace().count() == 1);
            assert!(e - s <= MAX_SECS + 0.01);
        }
    }

    #[test]
    fn format_detection() {
        assert_eq!(Format::from_path(Path::new("a.SRT")), Some(Format::Srt));
        assert_eq!(Format::from_path(Path::new("a.docx")), None);
    }
}
