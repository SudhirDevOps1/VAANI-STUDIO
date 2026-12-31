//! SQLite persistence: schema migrations, transcription history, audio-file registry, installed
//! models, language preferences, application settings and processing sessions.
//!
//! All access goes through `Db`, which owns a single connection behind a mutex. Writes run in
//! transactions; every list query is served by an index.

use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};

use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("invalid backup: {0}")]
    InvalidBackup(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, DbError>;

/// One recognised word with its time span (seconds from the start of the audio).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordSpan {
    #[serde(rename = "t")]
    pub text: String,
    #[serde(rename = "s")]
    pub start: f32,
    #[serde(rename = "e")]
    pub end: f32,
    #[serde(rename = "j")]
    pub join: bool,
}

impl WordSpan {
    pub fn from_tiny(w: &tinyasr::Word) -> Self {
        Self { text: w.text.clone(), start: w.start, end: w.end, join: w.join }
    }
    pub fn join_text(words: &[WordSpan]) -> String {
        let mut out = String::new();
        for w in words {
            if !out.is_empty() && !w.join {
                out.push(' ');
            }
            out.push_str(&w.text);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TranscriptionRecord {
    pub id: i64,
    pub name: String,
    /// 0 = live microphone session, 1 = audio file.
    pub kind: i32,
    pub lang: String,
    pub auto_detected: bool,
    pub text: String,
    pub words: Vec<WordSpan>,
    pub duration_secs: f64,
    pub word_count: i32,
    pub created_at: String,
    pub updated_at: String,
    pub source_path: Option<String>,
    pub source_size: i64,
}

#[derive(Debug, Clone)]
pub struct NewTranscription {
    pub name: String,
    pub kind: i32,
    pub lang: String,
    pub auto_detected: bool,
    pub words: Vec<WordSpan>,
    pub duration_secs: f64,
    pub source_path: Option<String>,
    pub source_size: i64,
    /// Override the plain text (e.g. after editing). Defaults to the joined words.
    pub text: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct DashboardStats {
    pub total: i64,
    pub total_prev7: i64,
    pub audio_secs: f64,
    pub audio_prev7: f64,
    pub wpm: Option<f32>,
    pub last_lang: Option<String>,
    pub last_lang_auto: bool,
    /// Transcriptions per day for the last 7 days (oldest first).
    pub per_day: [f32; 7],
    /// Words per minute per day for the last 7 days (0 when no audio).
    pub wpm_per_day: [f32; 7],
}

pub struct Db {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let db = Self { conn: Mutex::new(conn), path: path.to_path_buf() };
        db.migrate()?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn size_bytes(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&conn)
    }

    fn migrate(&self) -> Result<()> {
        self.with(|c| -> Result<_> {
            let version: i32 = c.query_row("PRAGMA user_version", [], |r| r.get(0))?;
            if version >= SCHEMA_VERSION {
                return Ok(());
            }
            let tx = c.unchecked_transaction()?;
            tx.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS transcription_history (
                    id              INTEGER PRIMARY KEY AUTOINCREMENT,
                    name            TEXT    NOT NULL,
                    kind            INTEGER NOT NULL DEFAULT 0,
                    lang            TEXT    NOT NULL,
                    auto_detected   INTEGER NOT NULL DEFAULT 0,
                    text            TEXT    NOT NULL,
                    words_json      TEXT    NOT NULL DEFAULT '[]',
                    duration_secs   REAL    NOT NULL DEFAULT 0,
                    word_count      INTEGER NOT NULL DEFAULT 0,
                    created_at      TEXT    NOT NULL,
                    updated_at      TEXT    NOT NULL,
                    source_path     TEXT,
                    source_size     INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS idx_history_created ON transcription_history(created_at DESC);
                CREATE INDEX IF NOT EXISTS idx_history_lang    ON transcription_history(lang);

                CREATE TABLE IF NOT EXISTS audio_files (
                    id              INTEGER PRIMARY KEY AUTOINCREMENT,
                    path            TEXT    NOT NULL UNIQUE,
                    name            TEXT    NOT NULL,
                    size_bytes      INTEGER NOT NULL DEFAULT 0,
                    duration_secs   REAL    NOT NULL DEFAULT 0,
                    format          TEXT,
                    sample_rate     INTEGER,
                    channels        INTEGER,
                    record_id       INTEGER REFERENCES transcription_history(id) ON DELETE SET NULL,
                    processed_at    TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_audio_record ON audio_files(record_id);

                CREATE TABLE IF NOT EXISTS installed_models (
                    id              TEXT    PRIMARY KEY,
                    name            TEXT    NOT NULL,
                    langs           TEXT    NOT NULL,
                    size_bytes      INTEGER NOT NULL DEFAULT 0,
                    upstream_commit TEXT    NOT NULL,
                    installed_at    TEXT    NOT NULL
                );

                CREATE TABLE IF NOT EXISTS language_preferences (
                    code            TEXT    PRIMARY KEY,
                    name            TEXT    NOT NULL,
                    enabled         INTEGER NOT NULL DEFAULT 1,
                    last_used       TEXT
                );

                CREATE TABLE IF NOT EXISTS application_settings (
                    key             TEXT    PRIMARY KEY,
                    value           TEXT    NOT NULL
                );

                CREATE TABLE IF NOT EXISTS processing_sessions (
                    id              INTEGER PRIMARY KEY AUTOINCREMENT,
                    kind            TEXT    NOT NULL,
                    model_id        TEXT,
                    lang            TEXT,
                    started_at      TEXT    NOT NULL,
                    ended_at        TEXT,
                    audio_secs      REAL    NOT NULL DEFAULT 0,
                    wall_secs       REAL    NOT NULL DEFAULT 0,
                    rtf             REAL,
                    status          TEXT    NOT NULL,
                    error           TEXT
                );
                CREATE INDEX IF NOT EXISTS idx_sessions_started ON processing_sessions(started_at DESC);
                "#,
            )?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            Ok(tx.commit()?)
        })
    }

    // ---------- settings ----------
    pub fn get_setting(&self, key: &str) -> Option<String> {
        self.with(|c| -> Result<_> { Ok(c.query_row("SELECT value FROM application_settings WHERE key = ?1", [key], |r| r.get(0))?) })
            .ok()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute("INSERT INTO application_settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])?;
            Ok(())
        })
    }

    // ---------- history ----------
    pub fn insert_transcription(&self, n: &NewTranscription) -> Result<TranscriptionRecord> {
        let now = timefmt::now_iso();
        let text = n.text.clone().unwrap_or_else(|| WordSpan::join_text(&n.words));
        let words_json = serde_json::to_string(&n.words).map_err(|e| DbError::InvalidBackup(e.to_string()))?;
        let word_count = n.words.len() as i32;
        let mut rec = TranscriptionRecord {
            id: 0,
            name: n.name.clone(),
            kind: n.kind,
            lang: n.lang.clone(),
            auto_detected: n.auto_detected,
            text,
            words: n.words.clone(),
            duration_secs: n.duration_secs,
            word_count,
            created_at: now.clone(),
            updated_at: now,
            source_path: n.source_path.clone(),
            source_size: n.source_size,
        };
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO transcription_history(name, kind, lang, auto_detected, text, words_json, duration_secs, word_count, created_at, updated_at, source_path, source_size)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
                params![rec.name, rec.kind, rec.lang, rec.auto_detected as i32, rec.text, words_json, rec.duration_secs, rec.word_count, rec.created_at, rec.updated_at, rec.source_path, rec.source_size],
            )?;
            rec.id = tx.last_insert_rowid();
            if let Some(p) = &n.source_path {
                tx.execute("UPDATE audio_files SET record_id = ?2, processed_at = ?3 WHERE path = ?1", params![p, rec.id, timefmt::now_iso()])?;
            }
            tx.execute(
                "INSERT INTO language_preferences(code, name, last_used) VALUES(?1, ?2, ?3)
                 ON CONFLICT(code) DO UPDATE SET last_used = excluded.last_used",
                params![rec.lang, crate::language::display_name(&rec.lang), timefmt::now_iso()],
            )?;
            tx.commit()?;
            Ok(())
        })?;
        Ok(rec)
    }

    pub fn update_transcription_text(&self, id: i64, text: &str) -> Result<()> {
        self.with(|c| {
            let words = c.query_row("SELECT words_json FROM transcription_history WHERE id = ?1", [id], |r| r.get::<_, String>(0))?;
            let words: Vec<WordSpan> = serde_json::from_str(&words).unwrap_or_default();
            let word_count = if words.is_empty() { text.split_whitespace().count() as i32 } else { words.len() as i32 };
            c.execute(
                "UPDATE transcription_history SET text = ?2, word_count = ?3, updated_at = ?4 WHERE id = ?1",
                params![id, text, word_count, timefmt::now_iso()],
            )?;
            Ok(())
        })
    }

    pub fn get_transcription(&self, id: i64) -> Result<Option<TranscriptionRecord>> {
        self.with(|c| {
            Ok(c.query_row("SELECT * FROM transcription_history WHERE id = ?1", [id], row_to_record).optional()?)
        })
    }

    /// Paged, newest first, optional full-text search on name and text.
    pub fn list_transcriptions(&self, search: &str, limit: i64, offset: i64) -> Result<Vec<TranscriptionRecord>> {
        let like = format!("%{}%", search.trim());
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT * FROM transcription_history
                 WHERE (?1 = '' OR name LIKE ?2 ESCAPE '\\' OR text LIKE ?2 ESCAPE '\\')
                 ORDER BY created_at DESC, id DESC LIMIT ?3 OFFSET ?4",
            )?;
            let rows = stmt.query_map(params![search.trim(), like, limit, offset], row_to_record)?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn count_transcriptions(&self, search: &str) -> Result<i64> {
        let like = format!("%{}%", search.trim());
        self.with(|c| {
            Ok(c.query_row(
                "SELECT COUNT(*) FROM transcription_history WHERE (?1 = '' OR name LIKE ?2 ESCAPE '\\' OR text LIKE ?2 ESCAPE '\\')",
                params![search.trim(), like],
                |r| r.get(0),
            )?)
        })
    }

    pub fn delete_transcription(&self, id: i64) -> Result<()> {
        self.with(|c| {
            c.execute("UPDATE audio_files SET record_id = NULL WHERE record_id = ?1", [id])?;
            c.execute("DELETE FROM transcription_history WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    pub fn delete_all_transcriptions(&self) -> Result<()> {
        self.with(|c| {
            let tx = c.unchecked_transaction()?;
            tx.execute("DELETE FROM transcription_history", [])?;
            tx.execute("DELETE FROM audio_files", [])?;
            tx.execute("DELETE FROM processing_sessions", [])?;
            tx.commit()?;
            c.execute_batch("VACUUM")?;
            Ok(())
        })
    }

    pub fn stats(&self) -> Result<DashboardStats> {
        let days = timefmt::day_starts_utc(7);
        let prev_start = timefmt::now_iso_days_ago(14);
        let cur_start = timefmt::now_iso_days_ago(7);
        self.with(|c| -> Result<_> {
            let total: i64 = c.query_row("SELECT COUNT(*) FROM transcription_history", [], |r| r.get(0))?;
            let total_prev7: i64 = c.query_row(
                "SELECT COUNT(*) FROM transcription_history WHERE created_at >= ?1 AND created_at < ?2",
                params![prev_start, cur_start],
                |r| r.get(0),
            )?;
            let (audio_secs, words): (f64, i64) = c.query_row(
                "SELECT COALESCE(SUM(duration_secs), 0), COALESCE(SUM(word_count), 0) FROM transcription_history WHERE duration_secs > 0",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let audio_prev7: f64 = c.query_row(
                "SELECT COALESCE(SUM(duration_secs), 0) FROM transcription_history WHERE duration_secs > 0 AND created_at >= ?1 AND created_at < ?2",
                params![prev_start, cur_start],
                |r| r.get(0),
            )?;
            let last: Option<(String, bool)> = c
                .query_row("SELECT lang, auto_detected FROM transcription_history ORDER BY created_at DESC, id DESC LIMIT 1", [], |r| {
                    Ok((r.get(0)?, r.get::<_, i32>(1)? != 0))
                })
                .optional()?;
            let mut per_day = [0f32; 7];
            let mut wpm_per_day = [0f32; 7];
            for (i, start) in days.iter().enumerate() {
                let end = if i == 6 { timefmt::now_iso() } else { days[i + 1].clone() };
                let (n, secs, w): (i64, f64, i64) = c.query_row(
                    "SELECT COUNT(*), COALESCE(SUM(duration_secs), 0), COALESCE(SUM(word_count), 0) FROM transcription_history WHERE created_at >= ?1 AND created_at < ?2",
                    params![start, end],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )?;
                per_day[i] = n as f32;
                if secs > 0.0 {
                    wpm_per_day[i] = (w as f32 / (secs as f32 / 60.0)).round();
                }
            }
            let wpm = if audio_secs > 0.0 { Some((words as f32 / (audio_secs as f32 / 60.0)).round()) } else { None };
            Ok(DashboardStats {
                total,
                total_prev7,
                audio_secs,
                audio_prev7,
                wpm,
                last_lang: last.as_ref().map(|(l, _)| l.clone()),
                last_lang_auto: last.as_ref().map(|(_, a)| *a).unwrap_or(false),
                per_day,
                wpm_per_day,
            })
        })
    }

    // ---------- audio files ----------
    pub fn upsert_audio_file(&self, path: &str, name: &str, size: i64, duration: f64, format: &str, rate: u32, channels: u32) -> Result<i64> {
        self.with(|c| {
            c.execute(
                "INSERT INTO audio_files(path, name, size_bytes, duration_secs, format, sample_rate, channels) VALUES(?1,?2,?3,?4,?5,?6,?7)
                 ON CONFLICT(path) DO UPDATE SET name = excluded.name, size_bytes = excluded.size_bytes, duration_secs = excluded.duration_secs,
                   format = excluded.format, sample_rate = excluded.sample_rate, channels = excluded.channels",
                params![path, name, size, duration, format, rate, channels],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    // ---------- installed models ----------
    pub fn record_model_installed(&self, id: &str, name: &str, langs: &str, size: i64, commit: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO installed_models(id, name, langs, size_bytes, upstream_commit, installed_at) VALUES(?1,?2,?3,?4,?5,?6)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, langs = excluded.langs, size_bytes = excluded.size_bytes, upstream_commit = excluded.upstream_commit, installed_at = excluded.installed_at",
                params![id, name, langs, size, commit, timefmt::now_iso()],
            )?;
            Ok(())
        })
    }

    pub fn remove_model_record(&self, id: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM installed_models WHERE id = ?1", [id])?;
            Ok(())
        })
    }

    // ---------- processing sessions ----------
    pub fn start_session(&self, kind: &str, model_id: Option<&str>, lang: Option<&str>) -> Result<i64> {
        self.with(|c| {
            c.execute(
                "INSERT INTO processing_sessions(kind, model_id, lang, started_at, status) VALUES(?1,?2,?3,?4,'running')",
                params![kind, model_id, lang, timefmt::now_iso()],
            )?;
            Ok(c.last_insert_rowid())
        })
    }

    pub fn end_session(&self, id: i64, status: &str, audio_secs: f64, wall_secs: f64, error: Option<&str>) -> Result<()> {
        let rtf = if wall_secs > 0.0 { Some(audio_secs / wall_secs) } else { None };
        self.with(|c| {
            c.execute(
                "UPDATE processing_sessions SET ended_at = ?2, status = ?3, audio_secs = ?4, wall_secs = ?5, rtf = ?6, error = ?7 WHERE id = ?1",
                params![id, timefmt::now_iso(), status, audio_secs, wall_secs, rtf, error],
            )?;
            Ok(())
        })
    }

    pub fn last_rtf(&self) -> Result<Option<f64>> {
        self.with(|c| Ok(c.query_row("SELECT rtf FROM processing_sessions WHERE rtf IS NOT NULL AND status = 'completed' ORDER BY id DESC LIMIT 1", [], |r| r.get(0)).optional()?))
    }

    // ---------- backup / restore ----------
    /// Write a consistent snapshot of the database to `dest` using SQLite's `VACUUM INTO`.
    pub fn backup_to(&self, dest: &Path) -> Result<()> {
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        if dest.exists() {
            std::fs::remove_file(dest)?;
        }
        self.with(|c| -> Result<()> {
            c.execute("VACUUM INTO ?1", [dest.to_string_lossy().as_ref()])?;
            Ok(())
        })?;
        // The snapshot inherits WAL mode; switch it to rollback journal so it can be attached later.
        if let Ok(conn) = Connection::open(dest) {
            let _ = conn.pragma_update(None, "journal_mode", "DELETE");
        }
        Ok(())
    }

    /// Replace the contents of the database with those of `src` (a file produced by `backup_to`).
    /// The whole swap happens in one transaction; a file that is not a Vaani Studio backup is rejected.
    pub fn restore_from(&self, src: &Path) -> Result<()> {
        if !src.exists() {
            return Err(DbError::InvalidBackup("file not found".into()));
        }
        self.with(|c| -> Result<()> {
            let probe = Connection::open(src)?;
            let tables: i64 = probe.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name IN ('transcription_history','audio_files','installed_models','language_preferences','application_settings','processing_sessions')",
                [],
                |r| r.get(0),
            )?;
            if tables != 6 {
                return Err(DbError::InvalidBackup("not a Vaani Studio backup".into()));
            }
            drop(probe);
            c.execute("ATTACH DATABASE ?1 AS bak", [src.to_string_lossy().as_ref()])?;
            let result = (|| -> Result<()> {
                let tx = c.unchecked_transaction()?;
                for t in ["transcription_history", "audio_files", "installed_models", "language_preferences", "processing_sessions"] {
                    tx.execute_batch(&format!("DELETE FROM main.{t}; INSERT INTO main.{t} SELECT * FROM bak.{t};"))?;
                }
                tx.execute_batch("DELETE FROM main.application_settings WHERE key <> 'settings'; INSERT INTO main.application_settings SELECT * FROM bak.application_settings WHERE key <> 'settings';")?;
                tx.commit()?;
                Ok(())
            })();
            let _ = c.execute("DETACH DATABASE bak", []);
            result
        })
    }
}

fn row_to_record(r: &Row<'_>) -> rusqlite::Result<TranscriptionRecord> {
    let words_json: String = r.get::<_, String>(r.as_ref().column_index("words_json").unwrap())?;
    Ok(TranscriptionRecord {
        id: r.get("id")?,
        name: r.get("name")?,
        kind: r.get("kind")?,
        lang: r.get("lang")?,
        auto_detected: r.get::<_, i32>("auto_detected")? != 0,
        text: r.get("text")?,
        words: serde_json::from_str(&words_json).unwrap_or_default(),
        duration_secs: r.get("duration_secs")?,
        word_count: r.get("word_count")?,
        created_at: r.get("created_at")?,
        updated_at: r.get("updated_at")?,
        source_path: r.get("source_path")?,
        source_size: r.get("source_size")?,
    })
}

/// Minimal UTC timestamp helpers (ISO-8601, second precision). Kept local to avoid a chrono dependency.
pub mod timefmt {
    use std::time::{SystemTime, UNIX_EPOCH};

    pub fn now_iso() -> String {
        iso(SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0))
    }

    pub fn iso(secs: i64) -> String {
        // Civil-from-days algorithm (Howard Hinnant).
        let days = secs.div_euclid(86_400);
        let secs_of_day = secs.rem_euclid(86_400);
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}", secs_of_day / 3600, (secs_of_day / 60) % 60, secs_of_day % 60)
    }

    /// Start-of-day (UTC) ISO strings for the last `n` days, oldest first.
    pub fn day_starts_utc(n: usize) -> Vec<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let today = now - now.rem_euclid(86_400);
        (0..n).rev().map(|i| iso(today - i as i64 * 86_400)).collect()
    }

    pub fn now_iso_days_ago(n: i64) -> String {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        iso(now - n * 86_400)
    }

    /// Local-time display for the UI: "Today, 04:15 PM" style when recent, otherwise the full date.
    pub fn display(iso: &str) -> String {
        if iso.len() < 19 {
            return iso.to_string();
        }
        let (date, time) = iso.split_at(10);
        let time = &time[1..];
        let (h, m) = (time[0..2].parse::<u32>().unwrap_or(0), time[3..5].parse::<u32>().unwrap_or(0));
        let ampm = if h < 12 { "AM" } else { "PM" };
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        let today = now_iso_days_ago(0);
        let yesterday = now_iso_days_ago(1);
        let day = if date == &today[..10] {
            "Today".to_string()
        } else if date == &yesterday[..10] {
            "Yesterday".to_string()
        } else {
            date.to_string()
        };
        format!("{day}, {h12:02}:{m:02} {ampm}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Db {
        Db::open(Path::new(":memory:")).unwrap()
    }

    fn sample(name: &str, lang: &str, secs: f64) -> NewTranscription {
        NewTranscription {
            name: name.into(),
            kind: 1,
            lang: lang.into(),
            auto_detected: false,
            words: vec![
                WordSpan { text: "Hello".into(), start: 0.0, end: 0.4, join: false },
                WordSpan { text: "world".into(), start: 0.5, end: 0.9, join: false },
            ],
            duration_secs: secs,
            source_path: None,
            source_size: 0,
            text: None,
        }
    }

    #[test]
    fn migrations_are_idempotent() {
        let db = mem();
        let v: i32 = db.with(|c| -> Result<_> { Ok(c.query_row("PRAGMA user_version", [], |r| r.get(0))?) }).unwrap();
        assert_eq!(v, SCHEMA_VERSION);
        db.migrate().unwrap();
    }

    #[test]
    fn insert_search_update_delete() {
        let db = mem();
        let r = db.insert_transcription(&sample("meeting", "hi", 60.0)).unwrap();
        assert_eq!(r.text, "Hello world");
        assert_eq!(r.word_count, 2);
        db.insert_transcription(&sample("lecture", "en", 30.0)).unwrap();

        let all = db.list_transcriptions("", 50, 0).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "lecture", "newest first");

        let hits = db.list_transcriptions("meet", 50, 0).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(db.count_transcriptions("zzz").unwrap(), 0);

        db.update_transcription_text(r.id, "Hello edited world").unwrap();
        let got = db.get_transcription(r.id).unwrap().unwrap();
        assert_eq!(got.text, "Hello edited world");
        assert_eq!(got.word_count, 2, "word count follows timestamps when present");

        db.delete_transcription(r.id).unwrap();
        assert!(db.get_transcription(r.id).unwrap().is_none());
    }

    #[test]
    fn stats_reflect_records() {
        let db = mem();
        let s = db.stats().unwrap();
        assert_eq!(s.total, 0);
        assert!(s.wpm.is_none());
        db.insert_transcription(&sample("a", "hi", 120.0)).unwrap(); // 2 words in 2 min
        db.insert_transcription(&sample("b", "en", 60.0)).unwrap(); // 2 words in 1 min
        let s = db.stats().unwrap();
        assert_eq!(s.total, 2);
        assert!((s.audio_secs - 180.0).abs() < 1e-6);
        assert_eq!(s.wpm, Some(1.0)); // 4 words over 3 minutes = 1.33, rounded
        assert_eq!(s.last_lang.as_deref(), Some("en"));
    }

    #[test]
    fn backup_and_restore_round_trip() {
        let dir = std::env::temp_dir().join(format!("vaani-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = Db::open(&dir.join("a.db")).unwrap();
        a.insert_transcription(&sample("one", "hi", 10.0)).unwrap();
        a.set_setting("k", "v").unwrap();
        let bak = dir.join("bak.db");
        a.backup_to(&bak).unwrap();

        let b = Db::open(&dir.join("b.db")).unwrap();
        assert_eq!(b.stats().unwrap().total, 0);
        b.restore_from(&bak).unwrap();
        assert_eq!(b.stats().unwrap().total, 1);
        assert_eq!(b.get_setting("k").as_deref(), Some("v"));

        let bad = dir.join("bad.db");
        std::fs::write(&bad, b"not a database").unwrap();
        assert!(b.restore_from(&bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_all_clears_every_table() {
        let db = mem();
        db.insert_transcription(&sample("x", "ta", 5.0)).unwrap();
        let s = db.start_session("file", Some("ta-te-kn-ml"), Some("ta")).unwrap();
        db.end_session(s, "completed", 5.0, 0.5, None).unwrap();
        db.delete_all_transcriptions().unwrap();
        assert_eq!(db.stats().unwrap().total, 0);
        let sessions: i64 = db.with(|c| -> Result<_> { Ok(c.query_row("SELECT COUNT(*) FROM processing_sessions", [], |r| r.get(0))?) }).unwrap();
        assert_eq!(sessions, 0);
    }

    #[test]
    fn time_helpers() {
        assert_eq!(timefmt::iso(0), "1970-01-01 00:00:00");
        assert_eq!(timefmt::iso(1_700_000_000), "2023-11-14 22:13:20");
        assert_eq!(timefmt::day_starts_utc(7).len(), 7);
    }
}
