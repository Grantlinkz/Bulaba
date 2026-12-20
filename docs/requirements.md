# Bulaba (`profile-gated-assistant`) — Requirements & Scope

## 1. Product Scope (One-Page Summary)

**Bulaba** is a remote-only, disclosed decision-support and accessibility/workflow assistant built in Rust and Tauri v2 using Hexagonal Architecture (Ports & Adapters). It defaults to 100% passive, manual delivery (`Presenting.Manual`) in Local Mode (`127.0.0.1`) across all environments and enforces compile-time isolation between two separate binary targets:

- **Build Target A (`build-target-a`) — Windows 10/11 Same-OS Overlay**:
  - Non-focus-stealing, click-through transparent overlay (`WS_EX_NOACTIVATE`, `HWND_TOPMOST`, `WM_NCHITTEST` / `GetCursorPos`, advisory `WDA_EXCLUDEFROMCAPTURE`).
  - Captures screen via DXGI compositor (`DxgiScreenAdapter`) and audio via WASAPI loopback (`WasapiLoopbackAdapter`).
  - Supports opt-in `Presenting.Auto` gated by: (1) explicit operator UI toggle, (2) verified Windows OS accessibility/input permissions (`os_input_permission_ready`), and (3) a short-lived, session-scoped HMAC-SHA256 signed capability token (`CapabilityTokenClaims`) with an explicit `HWND` allowlist.
  - Executes `Click` and `TypeText` actions via `GetDpiForMonitor` + UIA/normalized coordinate mapping (`< 3 px` error), preflight `HWND` hit-testing, `15–25` char chunking with per-chunk foreground `HWND` verification, `25–65 ms` inter-key jitter, and `< 50 ms` `Ctrl+Shift+Escape` panic abort.
- **Build Target B (`build-target-b`) — Read-Only Hardware Tap Companion**:
  - Standalone fullscreen companion (`ui/target-b-companion`) running on a secondary device.
  - Compiles out `InputPort`, `profile-a-auto-capable`, `adapters-windows`, and all auto-execution UI at compile time (verified by `scripts/verify-binary-symbols.sh`).
  - Permits standard TLS/HTTP symbols for explicit-consent Cloud Mode.

---

## 2. Consent & Operational Boundaries

1. **All-Party Recording Consent Gate**: Both binaries boot in `Idle` (`Presenting.Manual` default) with `capture_consent_granted: false`. Leaving `Idle` requires explicit `grant_capture_consent(true)`. Revoking consent immediately purges ephemeral video/audio buffers.
2. **Local-First AI & Explicit Cloud Opt-In**: Local Mode (`127.0.0.1` Ollama/LM Studio + local STT) is the default. Switching to Cloud Mode (`set_ai_mode(Cloud, true)`) requires explicit operator confirmation and an OS Keychain credential (`WindowsCredentialProvider` / `HardwareCredentialProvider`). Silent Local-to-Cloud failover is strictly prohibited.
3. **Ephemeral Media Policy**: Video frames (4-frame drop-oldest ring) and 16 kHz mono PCM audio (10s FIFO with `AudioGapMarker`) reside strictly in volatile RAM and are purged on session end or `panic_abort`.

---

## 3. Target B Hardware Tap Specification (EDID-Managing HDMI Splitter)

To ingest unencrypted HDMI without display-negotiation dropouts or HDCP false-positives on authorized capture setups:
- **HDMI Splitter**: External 1-to-2 **EDID-managing** HDMI splitter placed inline between the primary workstation GPU output and the primary monitor + capture card.
- **Capture Card**: USB 3.0 UVC (uncompressed/MJPEG video) + UAC (16 kHz+ PCM audio) capture device ingested by `adapters-hardware-tap` (`HardwareTapScreenAdapter` & `HardwareTapAudioAdapter`).
- **HDCP / Signal Degradation Handling**: `get_hardware_tap_status()` reports `HardwareTapStatus` (`ready`, `no_signal`, `hdcp_black_frame`, `signal_degraded`, `audio_missing`) and `edid_splitter_locked` so the companion UI surfaces degraded or HDCP-black-frame states fail-closed.

---

## 4. Deliberate Exclusions & v1 Deferrals

| Exclusion / Deferral | Classification | Rationale & Replacement in v1 |
| :--- | :--- | :--- |
| **1. Shared-Binary Profile Gating** | Permanent Exclusion | Runtime toggles leave `InputPort` linked in memory. Replaced by separate Cargo binary crates (`build-target-a` vs. `build-target-b`) verified via `scripts/verify-binary-symbols.sh`. |
| **2. Transactional Input Rollback** | Permanent Exclusion | OS keystrokes/clicks cannot be atomically rolled back once emitted. Replaced by preflight `HWND` hit-testing, `15–25` char chunking, per-chunk foreground `HWND` verification, and `< 50 ms` panic abort (`Containment.Aborting -> Presenting.Manual`). |
| **3. Stealth, SEB & Auto-Exposure** | Permanent Exclusion | `WDA_EXCLUDEFROMCAPTURE` is strictly advisory (bypassable by full-monitor capture). Bulaba makes zero stealth or anti-proctoring claims. |
| **4. Biometric Dwell/Flight Profiling** | Deferred to v2 | Avoids biometric compliance overhead and scheduler complexity in v1. Replaced by simple randomized `25–65 ms` inter-key jitter. |
| **5. macOS Target A Implementation** | Deferred to v2 | Target A is locked to Windows 10 (2004+) / Windows 11 for v1. macOS `NSWindow.sharingType` and BlackHole virtual audio routing are documented as v2 adapter extension points. |
| **6. External Chrome Zoom Heuristics** | Cut | Brittle external zoom math is replaced by `GetDpiForMonitor` + UIA bounding rects / normalized VLM coordinates + preflight `HWND` hit-testing (`< 3 px` accuracy across `100%–200%` DPI and `80%–125%` Chrome zoom). |
| **7. Bundled Whisper Weights in CI** | Decoupled | Heavy model weights are decoupled from CI to keep builds fast and deterministic; CI uses an in-process Axum OpenAI-compatible mock server while live local Ollama/Whisper benchmarks are gated behind `#[ignore]`. |
