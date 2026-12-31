# Tests

## Unit tests

```bash
cargo test
```

Covers the resampler (tone preservation, streaming == batch, anti-aliasing), SQLite schema,
CRUD, search, statistics, backup/restore, delete-all, subtitle cueing, queue state and formatting.

## TinyASR integration tests (real models, real speech)

`tests/asr_integration.rs` is skipped unless `VAANI_TEST_MODELS` points to a directory with the
uncompressed model files. Download them from the pinned commit (hashes are verified by the app's
own installer if you use *Model Manager*):

```bash
export M=/path/to/models && mkdir -p $M
B=https://raw.githubusercontent.com/dkaraush/tinyasr/c2e03f26442ab2e4b9e14c3919a85eede2f86d84/models
for f in hi-mr-ur.tzf.gz en-ru-uk.tzf.gz silero_vad.onnx.gz tinylid.bin.gz; do curl -sL $B/$f | gunzip -c > $M/${f%.gz}; done
export VAANI_TEST_MODELS=$M
cargo test --test asr_integration -- --nocapture
```

The fixture in `tests/fixtures` is an 11.9 s English clip (24 kHz mono WAV, generated with a TTS
system). The tests check:

- every advertised language code exists in the corresponding model file,
- decoding to 16 kHz mono with correct duration and waveform peaks,
- TinyLID identifies the English clip (and refuses to guess on silence),
- file transcription contains known English words, and the `hi-mr-ur` pack decodes end-to-end,
- a live session streams partial results and finishes with the expected text,
- a missing model yields `AsrError::ModelMissing` — never a substitute engine.

**Not verified here:** recognition accuracy on Hindi (and the other nine languages). The build
environment had no Hindi speech sample available, so only the engine path was exercised; the
upstream TinyASR benchmark (FLEURS / Common Voice WER per language) applies — see
<https://dkaraush.github.io/tinyasr/benchmark.html>. Add a `tests/fixtures/hi.wav` and a test
modelled on `transcribes_english_speech` to cover it.

## Headless UI render

```bash
cargo run -- --screenshot dashboard.png --page 0
```
