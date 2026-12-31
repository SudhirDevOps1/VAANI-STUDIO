# Architecture — Vaani Studio

## 1. Overview

```
┌──────────────────────────── UI thread (Slint event loop) ────────────────────────────┐
│  ui/*.slint  ──reads──▶  Store global  ◀──writes──  app::controller::Controller     │
│                                                     │                                 │
│                              timers: 50 ms poll (events, meters) · 1 s (stats)      │
└─────────────────────────────────────────────────────┼────────────────────────────────┘
                                                      │ AppEvent (mpsc)
   ┌──────────────────────────────────────────────────┼────────────────────────────────┐
   │ worker threads                                   ▼                                │
   │  capture (CPAL callback) ──sync_channel(64)──▶ live-asr ──▶ TinyASR Session        │
   │  file-asr: decode (Symphonia) ─▶ resample ─▶ TinyASR Transcription ─▶ SQLite      │
   │  download: ureq ─▶ SHA-256 ─▶ gunzip ─▶ load check                                 │
   │  perf-monitor: sysinfo every second                                               │
   └───────────────────────────────────────────────────────────────────────────────────┘
```

The UI thread never runs inference, decoding or network I/O. Workers report through a single
`mpsc` channel (`AppEvent`); a 50 ms timer drains it and updates the `Store` global that every
Slint page binds to. Audio streams (`cpal::Stream`) live only on the UI thread inside
`Controller::handles` because CPAL streams are not `Send` on every platform.

## 2. Modules

| Module | Responsibility |
| --- | --- |
| `audio::capture` | Microphone stream → mono f32 → windowed-sinc resample to 16 kHz → bounded channel. Meter (RMS + 24 bar history) is lock-free (`AtomicU32`). Device loss is reported through a callback → `AppEvent::LiveCaptureError`. |
| `audio::decode` | Symphonia packet loop → downmix → persistent streaming resampler → `DecodedAudio { samples, peaks, … }`. Memory is proportional to 16 kHz output only. |
| `audio::playback` | CPAL output stream resampling 16 kHz → device rate in 10 ms source chunks; pause/seek/position. |
| `audio::resample` | Hann-windowed sinc, 16 zero crossings, polyphase table, DC-normalised. Streaming `process()/flush()`; unit-tested against batch mode. |
| `asr::engine` | Caches one `Arc<tinyasr::Models>` per installed pack (with `set_threads`), TinyLID model, "installed languages" list, `detect_language` over installed languages only. |
| `asr::live` | `tinyasr::Session` worker: optional TinyLID detection on the first seconds, then streaming; emits `Partial` / `Final` / `Finished`. |
| `asr::file` | Queue worker: `tinyasr::Transcription` fed 1 s at a time, pause gate (`Condvar`), cancel flag, progress, DB session records with RTF. |
| `models` | Pinned catalog (commit + SHA-256), download → hash → gunzip → TinyASR load check → install; corrupted files are detected on every state read. |
| `database` | SQLite (WAL) with `user_version` migrations, indexed queries, `VACUUM INTO` backup, transactional restore. |
| `export` | TXT (paragraphs at pauses), SRT/VTT (cues ≤ 42 chars / 6 s / split at pauses), JSON with word timestamps. |
| `performance` | sysinfo sampler thread (1 s): system CPU/RAM, process CPU/RSS, disk usage; 60-sample history. |
| `windows` | HKCU Run key for autostart, `WM_DROPFILES` subclass for Explorer drag & drop. Compiled only on Windows. |
| `app::headless` | `--screenshot` mode: software renderer → PNG for design verification (demo data from an in-memory DB). |

## 3. Data flow — live typing

1. `live_start` validates the device and model, spawns `live-asr`, creates a `sync_channel(64)`
   (≈ 12 s of 200 ms blocks). If the recogniser ever falls behind, `try_send` drops the block and
   increments `meter.dropped` instead of growing memory.
2. The capture callback converts to mono, applies gain, resamples, and sends ≤ 200 ms blocks.
3. With auto-detect the worker buffers ≤ 30 s, runs `lid::Model::detect` over installed
   languages and loads the matching pack; otherwise the chosen pack is loaded first.
4. `Session::push` events are mapped: `Commit` → final text, `Partial` → blue text,
   `Replace` → re-formatted final text at `finish`.
5. `Stop` releases the microphone immediately (stream dropped), the worker calls `finish()`,
   the result is stored in `transcription_history` (kind = live).

## 4. Data flow — file transcription

`QueueItem` (status, progress, decoded audio, record id) → `run_queue`:
decode → (optional LID) → `Transcription::new(&models, lang, beam)` → push 1 s chunks and drain
the iterator → insert record + `processing_sessions` row (`rtf = audio_secs / wall_secs`).

## 5. Database schema (version 1)

`transcription_history`, `audio_files`, `installed_models`, `language_preferences`,
`application_settings` (key/value JSON), `processing_sessions`. Indexes on
`transcription_history(created_at)`, `(lang)`, `audio_files(record_id)`,
`processing_sessions(started_at)`. Backups use `VACUUM INTO`; restore attaches the backup,
copies every table inside one transaction and keeps the current `settings` row.

## 6. Design system

`ui/themes/theme.slint` holds every colour, gradient, radius and font. Components in
`ui/components/widgets.slint` (`Card`, `Btn`, `Badge`, `Bar`, `Field`, `Switch`, `Select`,
`Slider`, `NavItem`, `EmptyState`, `PageHeader`) are the only building blocks the 11 pages use.
Icons are Lucide SVGs tinted with `Image.colorize`. Spacing follows an 8 px grid.

## 7. Threading & performance rules

- Inference threads: `settings.threads` (0 = min(cores, 4)); changing it unloads models.
- Bounded audio buffers everywhere; file decoding is streamed; TinyASR's `Transcription`
  keeps constant memory for long recordings.
- UI redraws: the level meter only updates the model when values change; text properties are
  set only when content differs.
- Shutdown: on close the controller stops capture, sends `Stop`, cancels file jobs and lets the
  process exit (WAL checkpoint by SQLite on connection close).

## 8. Verification

- `cargo test` — 23 unit tests (resampler, database, export, queue, formatting).
- `cargo test --test asr_integration` — real models: language codes in model files, decoding,
  TinyLID detection (hi vs en), file transcription of English and Hindi speech, live streaming
  session, missing-model error path.
- `cargo run -- --screenshot` — renders every page for visual review.
