# Phase 3 Implementation Plan: Build Target A Overlay & Capture

## 1. Goal & Scope
Implement **Phase 3 (Week 3)** of the Bulaba (`profile-gated-assistant`) roadmap from `.ai/progress-tracker.md` and `tasks/Bulaba Implementation Plan.pdf`:

1. **DXGI Capture, WASAPI Loopback & Credential Provider (`crates/adapters-windows`)**:
   - **DXGI Desktop Duplication (`ScreenPort` in `src/capture/`)**: Non-blocking compositor frame capture (`AcquireNextFrame(0, ...)`) into `core_domain::buffers::VideoRingBuffer` (4-frame drop-oldest, monotonic timestamps via `MonotonicClock`, never blocks producer, zero disk writes). Gracefully handle `DXGI_ERROR_WAIT_TIMEOUT` without failing the capture loop and re-initialize `IDXGIOutputDuplication` on `DXGI_ERROR_ACCESS_LOST`.
   - **WASAPI Loopback (`AudioPort` in `src/capture/`)**: Per-thread `CoInitializeEx(COINIT_MULTITHREADED)`, loopback capture of the device mix format (`f32` multi-channel) resampled/converted to `16 kHz` mono `i16` PCM into `core_domain::buffers::AudioFifoBuffer` (10-second FIFO emitting `AudioGapMarker` on overflow). Cleanly return `Ok(Vec::new())` on `GetNextPacketSize() == 0` or `AUDCLNT_BUFFERFLAGS_SILENT`.
   - **Windows Credential Manager (`WindowsCredentialProvider`)**: Implement `ai_router::CredentialProvider` via `CredReadW` for Cloud Mode API keys (never logged or written to config files).
   - **Hardware/OS Test Isolation**: Mockable capture/credential traits and synthetic fakes for CI (`cargo test --workspace`), with live DXGI/WASAPI/Chrome-focus desktop tests gated behind `#[ignore]`.

2. **Continuous VAD Streaming Trigger & `±250 ms` A/V Pipeline (`crates/core-domain` / `crates/build-target-a`)**:
   - Deterministic energy/zero-crossing Voice Activity Detection (VAD) over pre-buffered `16 kHz` PCM frames.
   - Clean VAD state reset whenever an `AudioGapMarker` is observed from `AudioFifoBuffer`.
   - Monotonic `AvAligner` (`±250 ms` window) emitting `media://av-sync-status` telemetry.
   - **VAD-to-FSM & AI Pipeline**: Gate continuous VAD triggers on `capture_consent_granted == true`, coalesce triggers while `SessionFsm` is in `Capturing` or `Inferring`, and route end-of-speech pre-buffered PCM through `AiRouter::transcribe_audio` → `InferencePort::infer` → `ai://suggestion-ready` (targeting the `< 1.8 s` p95 VAD baseline).
   - **Concurrency**: Capture threads never block on locks or network I/O; `SessionFsm` locks are never held across `.await` points.

3. **Build Target A Host (`crates/build-target-a`)**:
   - `crates/build-target-a/Cargo.toml` enabling `core-domain/profile-a-auto-capable` and `ai-router/profile-a-auto-capable`, linking `adapters-windows` (strictly isolated from `build-target-b`).
   - Tauri v2 configuration (`tauri.conf.json`, `build.rs`, `capabilities/`, `icons/`, and a committed `frontendDist` placeholder so `cargo clippy --workspace --all-targets` and `cargo test -p build-target-a` compile in CI before Node.js runs `npm run build`).
   - Hardened Win32 overlay integration (`WS_EX_NOACTIVATE`, `HWND_TOPMOST`, `WM_NCHITTEST` / `GetCursorPos` click-through toggling, advisory `WDA_EXCLUDEFROMCAPTURE`).
   - Backend-signed `CapabilityTokenClaims` issuer & `TokenVerifier` (HMAC-SHA256 using an OS Keychain or ephemeral per-process CSPRNG signing key kept strictly in backend memory so WebView2/JS cannot forge or extend `Presenting.Auto` TTL or `hwnd_allowlist`).
   - Tauri v2 IPC command handlers (`get_session_state`, `grant_capture_consent`, `set_ai_mode`, `trigger_capture`, `panic_abort`, `issue_capability_token`, `enable_auto_mode`) and event emitters (`fsm://state-changed`, `ai://suggestion-ready`, `media://av-sync-status`). Note: `issue_capability_token` / `enable_auto_mode` wire `ExecutionPolicyGate` + `TokenVerifier` in Phase 3, while `InputPort` (`GetDpiForMonitor` + UIA + `SendInput`) and `RegisterHotKey` / `WH_KEYBOARD_LL` remain Phase 5 (OS input permission/preflight remains fail-closed until Phase 5).
   - **Ephemeral Memory Purge**: Purge `VideoRingBuffer` and `AudioFifoBuffer` (`.clear()`) and reset VAD/`AvAligner` on `panic_abort`, `Containment.Aborting`, or consent revocation.
   - Structured JSON `tracing` subscriber with strict secret/PII redaction (zero `println!`, `eprintln!`, `dbg!`).

4. **Frontend UI (`ui/shared` & `ui/target-a-overlay`)**:
   - TypeScript (strict mode) components for talking-point cards, code blocks, Local/Cloud switcher, first-run capture consent gate, and Target A click-through overlay + gated `Presenting.Auto` toggle.
   - Interactive bounding-rect reporting to the Win32 `OverlayClickThroughController` so non-control regions remain click-through.
   - Committed `ui/package-lock.json` so `npm ci` works cleanly in CI.

---

## 2. Files to Create / Modify
- `Cargo.toml` — Add `"crates/build-target-a"` to workspace `members`.
- `crates/adapters-windows/Cargo.toml` & `src/lib.rs` — Add Win32 DXGI, WASAPI, and Credential Manager features (`Win32_Graphics_Dxgi*`, `Win32_Graphics_Direct3D11`, `Win32_Media_Audio*`, `Win32_System_Com`, `Win32_Security_Credentials`), `pub mod capture;`, and `WindowsCredentialProvider`.
- `crates/adapters-windows/src/capture/mod.rs` — `DxgiScreenAdapter` (`ScreenPort`), `WasapiLoopbackAdapter` (`AudioPort`), deterministic mock/synthetic tests, and `#[ignore]` live-capture tests.
- `crates/core-domain/src/buffers/mod.rs` (or `vad` helper) — Deterministic VAD state machine with `AudioGapMarker` reset (pure Rust, OS-agnostic).
- `crates/build-target-a/` — `Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/`, `icons/`, `src/main.rs`, `src/lib.rs` (Tauri v2 host, HMAC `TokenVerifier`/issuer, IPC bridge, VAD + A/V aligner loop, buffer purge on abort, and structured JSON logging).
- `ui/package.json`, `ui/package-lock.json`, `ui/shared/`, `ui/target-a-overlay/` — Strict TypeScript UI workspace with `lint`, `typecheck`, `test`, and `build` scripts (plus minimal committed `frontendDist` placeholder if `dist/` is ignored).
- `.ai/doc-api.md`, `api/openapi/openapi.yaml`, & `.ai/progress-tracker.md` — Sync any new/updated IPC commands, metrics, or VAD/capture contracts and update phase status.

---

## 3. Compile-Time & Containment Invariants
1. **Core Domain Purity**: `crates/core-domain` remains 100% OS- and hardware-agnostic.
2. **Compile-Time Isolation**: `profile-a-auto-capable` and `adapters-windows` are enabled ONLY in `build-target-a` (never in `core-domain` defaults or future `build-target-b`).
3. **Fail-Closed Defaults**: `build-target-a` boots in `FsmState::Idle` with `AiMode::Local` (`127.0.0.1`) and `Presenting.Manual` as the default presentation sub-mode, requiring explicit `grant_capture_consent(true)` before any capture or VAD trigger runs.
4. **Secured Logging**: Zero `println!`, `eprintln!`, `dbg!` in Rust production sources; zero `console.log`, `console.debug`, `console.info`, `console.warn`, `console.error` in non-test `ui/` files; zero unredacted secrets/PII.

---

## 4. Verification Plan
1. `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
2. `cargo test --workspace` and `cargo test -p build-target-a`.
3. `ui/`: `npm ci`, `npm run lint`, `npm run typecheck`, `npm test`, `npm run build`.
4. Live-desktop `#[ignore]` exit-gate harness (`cargo test -p adapters-windows -- --ignored` / `build-target-a`): verify `BrowserFocusTelemetry::is_zero_focus_loss()` across standard and F11 fullscreen Chrome, plus live DXGI/WASAPI `±250 ms` alignment.
5. CI `security-and-logging-audit` and `openapi-and-doc-api-sync` checks.
6. Minimum 2 conventional git commits (`feat(...)`, `docs(...)`, `tests(...)`).
