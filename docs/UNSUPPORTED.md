# What Vaani Studio does not support (by design or by dependency limits)

| Item | Status | Why / alternative |
| --- | --- | --- |
| Languages outside the pinned TinyASR packs | Not offered | The UI only lists Hindi, English, Punjabi, Bengali, Marathi, Gujarati, Tamil, Telugu, Kannada, Malayalam and Urdu — the languages contained in the four pinned model files. TinyASR ships 75 languages; adding one means adding a pack entry in `src/models/mod.rs` and a `Language` row. |
| Bhojpuri | Not offered, no accuracy claim | TinyASR has no Bhojpuri model; nothing is advertised that the engine cannot do. |
| Cloud speech / accounts / telemetry | Not implemented, never will be by default | The only network access is the explicit model download. |
| Bhojpuri / dialect variants, speaker diarisation, translation | Not supported by TinyASR 0.1 | — |
| macOS | Not supported | Windows integration (tray, autostart, drag & drop) targets Windows; Linux builds exist for development only. |
| Drag & drop from Explorer on Linux/macOS | Not available | Uses `WM_DROPFILES` on Windows; elsewhere use *Add Files*. |
| Highlighting of search matches inside the editor | Not available | Slint's `TextInput` exposes no selection API to callers; Find shows the matching line and a "Match n of m" counter, Replace acts on the current match. |
| Re-selecting a language during a live session | Requires restart | TinyASR fixes the language per `Session`; stop and start again (the device can be switched live). |
| OS-level dark/light theme | Dark only | The design reference is a dark navy theme; a light theme is not part of the design system. |
| Rewinding / re-decoding already spoken text in live mode | Not supported | TinyASR commits final words; only the open sentence is re-decoded. |
