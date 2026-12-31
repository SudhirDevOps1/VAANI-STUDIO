# Vaani Studio

**Premium offline AI speech-to-text for Windows, powered by [TinyASR](https://github.com/dkaraush/tinyasr).**

Vaani Studio turns your microphone and audio files into text on your own CPU — no cloud, no account, no telemetry. The UI is written in Slint, the engine is the unmodified TinyASR library (quantised INT4 Zipformer models), and every transcript stays in a local SQLite database.

![Dashboard](docs/screenshots/dashboard.png)

## Features

| Area | What you get |
| --- | --- |
| Live Voice Typing | Real microphone capture, start / pause / resume / stop, live level meter, streaming partial text, final text, timer, device switching mid-recording, disconnect handling |
| Multilingual | Hindi, English, Punjabi, Bengali, Marathi, Gujarati, Tamil, Telugu, Kannada, Malayalam, Urdu — only the languages the pinned TinyASR models actually contain; automatic detection with TinyLID |
| Audio Transcription | WAV, MP3, FLAC, OGG/Vorbis, M4A/AAC via Symphonia; batch queue, per-file progress, pause / cancel, playback with waveform, export |
| Transcript Editor | Editable text, find / replace (one or all), undo / redo, copy all / selection, save, timestamped segments, TXT / SRT / VTT / JSON export |
| History | Searchable list of every transcript with language, duration and word count |
| Model Manager | Explicit downloads with SHA-256 verification, corruption detection, remove, storage usage, no automatic downloads |
| Performance Monitor | Real CPU / memory of this process and the system, inference threads, recognition speed (RTF) |
| Windows | Native window, DPI scaling, system tray icon, start-with-Windows, start minimized, close-to-tray, Explorer drag & drop, installer |

## Requirements

- Windows 10 or 11 (x64). Linux builds for development; macOS is not supported.
- Rust 1.85 or newer (stable) with the `x86_64-pc-windows-msvc` toolchain (Visual Studio Build Tools). No CMake, NASM or OpenSSL needed — TLS uses rustls with the pure-Rust `ring` provider and SQLite is bundled.
- ~300 MB disk per language pack you install (models are downloaded on demand).

## Building

```bash
git clone <this repository> vaani-studio
cd vaani-studio
cargo build --release
```

The executable is `target/release/vaani-studio.exe`. TinyASR is vendored in `vendor/tinyasr` (Apache-2.0, pinned to upstream commit `c2e03f26`), so the build needs no network access apart from crates.io.

### installer

The Inno Setup script in `installer/vaani-studio.iss` builds `VaaniStudio-Setup.exe`:

```powershell
iscc installer\vaani-studio.iss
```

The installer adds a Start Menu entry and an uninstaller (clean uninstall — models and the database are kept in `%LOCALAPPDATA%\Vaani` unless you delete them).

## Using Vaani Studio

1. Open **Model Manager** and download **Speech activity detector** plus at least one language pack (e.g. *Hindi · Marathi · Urdu*). Nothing downloads without your click.
2. Open **Live Voice Typing**, pick your microphone and language (or enable *Auto detect*), press **Start** and speak.
3. Drop audio files on the dashboard (or use *Audio Transcription → Add Files*) to transcribe recordings.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+1` … `Ctrl+0` | Switch pages (Dashboard … About) |
| `Ctrl+Enter` | Start / stop live recording |
| `Ctrl+S` | Save the transcript in the editor |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo inside the text editor |

(Shortcuts act when the page background has focus; click an empty area of the page first.)

## Project layout

```
src/
  main.rs            application entry point, tracing, wiring
  app/               shared state, UI controller (Slint ↔ Rust), headless renderer
  audio/             capture (CPAL), decoding (Symphonia), playback, resampling
  asr/               TinyASR engine, live session worker, file transcription worker
  language/          language registry (code → model pack)
  database/          SQLite schema, migrations, queries, backup / restore
  models/            pinned model catalog, download / verify / install
  transcription/     job queue types
  export/            TXT / SRT / VTT / JSON writers
  settings/          user preferences
  performance/       CPU & memory monitor
  windows/           autostart registry key, Explorer drag & drop
ui/                  Slint UI: theme, reusable components, 11 pages, app window
tests/               integration tests
docs/                architecture, unsupported features, benchmarks
installer/           Inno Setup script
.github/workflows/   Windows CI (build, test, installer)
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the data flow and design decisions and [docs/UNSUPPORTED.md](docs/UNSUPPORTED.md) for what is deliberately not supported.

## Testing

```bash
cargo test                 # unit tests: resampler, database, export, queue, …
cargo test --test asr_integration   # real TinyASR inference (needs models, see tests/README.md)
cargo run -- --screenshot preview.png --page 0   # headless UI render for design review
```

## Privacy

- All audio is processed on your device. Vaani Studio never opens a network connection except when *you* click **Download** in Model Manager.
- No account, no telemetry, no crash reporting.
- Models live in `%LOCALAPPDATA%\Vaani\data\models`; transcripts in `%LOCALAPPDATA%\Vaani\data\vaani-studio.db`. Both can be deleted from **Application Settings**.

## Verification status (this release)

- Linux: `cargo test` — 23 unit tests + 7 TinyASR integration tests pass (real models, real English speech; RTF 7.0× on 2 vCPU, see [docs/BENCHMARK.md](docs/BENCHMARK.md)). Every page was rendered headlessly and checked against the reference (`docs/screenshots`).
- Windows: the Windows-only code (autostart registry key, Explorer drag & drop, system tray) compiles only on Windows and **has not been executed in this environment** — run the GitHub Actions workflow (`.github/workflows/ci.yml`) on a Windows runner or build locally to produce `vaani-studio.exe` and the installer.
- Hindi (and the other nine languages) recognition accuracy was not measured here — no sample was available (see `tests/README.md`).

## Licences

- Vaani Studio — MIT.
- [TinyASR](https://github.com/dkaraush/tinyasr) and its models — Apache-2.0 (vendored in `vendor/tinyasr`; model files are downloaded separately).
- [Lucide](https://lucide.dev) icons — ISC (`assets/icons`).
- Slint — royalty-free desktop licence / commercial, see [slint.dev](https://slint.dev).
