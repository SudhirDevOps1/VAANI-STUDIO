# Performance measurements

All numbers below were measured in the build environment, not estimated. They are indicative for
a CPU-only laptop of similar class; the Performance page shows live numbers from your own machine.

## Environment

| | |
| --- | --- |
| CPU | 2 vCPU x86_64 (cloud sandbox), no GPU |
| OS | Linux (same Rust code paths as the Windows build; audio backends differ) |
| Build | `cargo test --release`, opt-level 3, LTO off, codegen-units 16 |
| TinyASR | commit `c2e03f26`, inference threads = 2 |
| Test clip | 11.9 s English speech, 24 kHz mono WAV → resampled to 16 kHz |

## Results (7 integration tests, 13.9 s total)

| Measurement | Value |
| --- | --- |
| File transcription wall time | 1.68 s for 11.86 s audio → **RTF 7.0×** (real time factor) |
| Live session (real-time paced feed) | 21 partial updates, final text produced; inference never fell behind the 60 ms/block feed |
| Language identification (TinyLID) | English clip → `en` with p = 0.94 |
| Resident memory before model load | 86 MB |
| Resident memory with one recognizer + VAD + LID loaded | 151 MB |
| Debug build (unoptimised) | 41 s for the same clip (RTF 0.3×) — always ship/test release builds |

TinyASR's own measurements on modern desktop CPUs are far higher (the upstream README reports
~155× on Apple Silicon with 4 threads); on a 4-core Windows laptop expect RTF well above 20×.

## How to reproduce

```bash
export VAANI_TEST_MODELS=/path/to/models   # see tests/README.md
cargo test --release --test asr_integration -- --nocapture --test-threads=1
```

The transcript produced for the English fixture (release build):

> Speech recognition on your own computer is fast, private, and works without any internet
> connection. This is a test of Annie's studio with the tiniest studies...

(The fixture was synthesised from "… a test of Vaani Studio with the TinyASR engine"; the two
proper nouns were misheard, the rest is exact.)
