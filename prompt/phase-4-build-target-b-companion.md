# Phase 4 Implementation Plan: Build Target B (Read-Only Companion)

## 1. Goal & Scope
Implement **Phase 4 (Week 4)** of the Bulaba (`profile-gated-assistant`) roadmap from `.ai/progress-tracker.md` and `tasks/Bulaba Implementation Plan.pdf`:

1. **Hardware Tap Adapter Crate (`crates/adapters-hardware-tap`)**:
   - Linked **only** by `build-target-b` (never by `core-domain`, `adapters-windows`, or `build-target-a`).
   - `src/uvc_uac/mod.rs`:
     - USB 3.0 UVC video frame reader implementing `core_domain::ports::ScreenPort` (non-blocking frame ingestion into the 4-frame drop-oldest `VideoRingBuffer` with `MonotonicClock` timestamps).
     - USB UAC 16 kHz mono PCM audio stream reader implementing `core_domain::ports::AudioPort` (non-blocking ingestion into the 10-second `AudioFifoBuffer` emitting `AudioGapMarker` on overflow).
     - Hardware-tap device readiness/EDID-splitter status abstraction (`HardwareTapStatus`: `Ready`, `NoSignal`, `HdcpBlackFrame` / `SignalDegraded`, `AudioMissing`) with non-blocking recovery on signal loss or black frames, mockable capture traits, and synthetic fakes so unit/integration tests run deterministically in CI without physical hardware; physical UVC/UAC device tests gated behind `#[ignore]`. Gate OS-specific UVC/UAC backends behind `#[cfg(target_os = ...)]` so `build-target-b` remains portable to secondary laptops/tablets.
   - `src/credentials.rs`:
     - `HardwareCredentialProvider` implementing `ai_router::CredentialProvider` (Windows Credential Manager via `Win32_Security_Credentials` only — never `Win32_UI_WindowsAndMessaging` or input/hook features — plus a `#[cfg(not(windows))]` fallback).

2. **Build Target B Host (`crates/build-target-b`)**:
   - Add `"crates/adapters-hardware-tap"` and `"crates/build-target-b"` to root `Cargo.toml` workspace `members`.
   - `crates/build-target-b/Cargo.toml`:
     - **Compile-Time Isolation**: Depend on `core-domain` and `ai-router` **without** `profile-a-auto-capable`. Depend on `adapters-hardware-tap` (never `adapters-windows`). Omit Target A capability-token minting dependencies (`hmac`, `sha2`, `hex`, `getrandom`) and avoid Tauri plugins/features (such as `global-shortcut`) that transitively import `SetWindowsHookEx` or `SendInput`.
   - Tauri v2 host (`tauri.conf.json`, `build.rs`, `capabilities/default.json`, `icons/`, committed `frontend-dist/index.html`, `src/main.rs`, `src/lib.rs`, `src/pipeline.rs`):
     - Fullscreen companion dashboard window (standard non-overlay window; no `WS_EX_NOACTIVATE` or `WS_EX_TRANSPARENT`).
     - Boots fail-closed into `FsmState::Idle`, `AiMode::Local` (`127.0.0.1`), and `Presenting.Manual` (unidirectional HDMI tap with zero primary-PC network egress; companion-device Cloud Mode TLS/HTTP requires explicit opt-in).
     - Read-only IPC commands: `get_session_state`, `get_hardware_tap_status` (exposing `HardwareTapStatus` / EDID-splitter readiness to the companion UI), `grant_capture_consent`, `set_ai_mode`, `trigger_capture`, `panic_abort` (purges ephemeral media buffers, cancels in-flight AI requests, and reverts to `Presenting.Manual` in `< 50 ms`).
     - **Zero** `InputPort`, **zero** `issue_capability_token`, **zero** `enable_auto_mode`, and **zero** `update_overlay_interactive_rects`.
     - Emits `fsm://state-changed`, `ai://suggestion-ready`, and `media://av-sync-status`.
     - Structured JSON `tracing` subscriber with strict secret/PII redaction (zero `println!`, `eprintln!`, `dbg!`).

3. **Fullscreen Companion UI (`ui/target-b-companion`)**:
   - Reuse `ui/shared` (`talking-point cards`, `code blocks`, `Local/Cloud switcher`, `capture consent gate`, `StructuredLogger`) and surface `HardwareTapStatus` (EDID/UVC/UAC readiness) in the dashboard.
   - Fullscreen companion dashboard layout with **zero** auto-execution UI controls (`Presenting.Auto` toggle, `HWND` allowlist, and capability-token controls completely omitted).
   - Update `ui/tsconfig.json`, `ui/scripts/lint.mjs`, `ui/scripts/test.mjs`, and `ui/scripts/build.mjs` so `ui/target-b-companion` is typechecked, linted, tested, and built cleanly.

4. **Static Binary Symbol Audit Gate (`scripts/verify-binary-symbols.sh`)**:
   - Accept any binary path via `$1` (supporting both `.exe` and non-Windows companion binaries; matches `.github/workflows/ci.yml` invocation `bash scripts/verify-binary-symbols.sh target/release/build-target-b.exe`).
   - Probe `llvm-nm` / `llvm-nm.exe` first (provided by `llvm-tools-preview` in CI), then `nm`, then `dumpbin`; **fail closed** (exit non-zero) if no inspection tool is found or if `$1` is missing.
   - Fail immediately if any forbidden OS input-injection symbol is referenced: `SendInput`, `keybd_event`, `mouse_event`, `SetWindowsHookEx` (including `A`/`W` variants), `CGEventPost`, `uinput`.
   - Explicitly permit standard TLS/HTTP client symbols for companion-device Cloud Mode.

5. **End-to-End Hardware Tap Latency Benchmark & Docs Sync**:
   - Deterministic synthetic HDMI/UVC+UAC pipeline latency benchmark test in `build-target-b` / `adapters-hardware-tap` (with physical hardware / EDID-splitter benchmark gated behind `#[ignore]`), asserting v1 budgets (`< 1.2 s` Cloud / `< 2.5 s` Local hotkey capture-to-present, `< 1.8 s` VAD end-of-speech, `±250 ms` A/V alignment, drop-oldest / `AudioGapMarker` behavior) and recording `bulaba_capture_to_present_ms` and `bulaba_av_sync_drift_ms`.
   - Update `.ai/doc-api.md` (including `get_hardware_tap_status` / `HardwareTapStatus`, Target B IPC surface, and `adapters-hardware-tap` adapters), `api/openapi/openapi.yaml` (if any shared schema changes), and `.ai/progress-tracker.md`.

---

## 2. Files to Create / Modify
- `Cargo.toml` — Add `"crates/adapters-hardware-tap"` and `"crates/build-target-b"` to workspace `members`.
- `crates/adapters-hardware-tap/` — `Cargo.toml`, `src/lib.rs`, `src/uvc_uac/mod.rs`, `src/credentials.rs`.
- `crates/build-target-b/` — `Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `icons/`, `frontend-dist/index.html`, `src/main.rs`, `src/lib.rs`, `src/pipeline.rs`.
- `ui/target-b-companion/` — `index.html`, `src/main.ts`, `src/ipc.ts`, `src/companionController.ts`, `src/companionController.test.ts`; update `ui/tsconfig.json`, `ui/scripts/lint.mjs`, `ui/scripts/test.mjs`, and `ui/scripts/build.mjs`.
- `scripts/verify-binary-symbols.sh` — Fail-closed static symbol audit script for `build-target-b`.
- `.ai/doc-api.md` & `.ai/progress-tracker.md` — Sync Target B IPC surface (`get_hardware_tap_status`), `adapters-hardware-tap` adapters, and Phase 4 status.

---

## 3. Compile-Time & Containment Invariants
1. **Compile-Time Isolation**: `build-target-b` never enables `profile-a-auto-capable`, never links `adapters-windows`, and never compiles `InputPort`.
2. **Core Domain Purity**: `crates/core-domain` remains 100% OS- and hardware-agnostic.
3. **Fail-Closed Defaults**: `build-target-b` boots in `FsmState::Idle`, `AiMode::Local`, and `Presenting.Manual` with zero capture consent and zero primary-PC network egress.
4. **Secured Logging**: Zero `println!`, `eprintln!`, `dbg!` in Rust production sources; zero `console.*` in non-test `ui/` files; zero unredacted secrets/PII; use non-triggering `tracing` field names (e.g., `credential_present = true`, `redacted = true`) so CI's `security-and-logging-audit` regex (`api_key =`, `capability_token =`, `authorization =`, `secret_key =`, `password =`, `raw_transcript =`) passes cleanly.

---

## 4. Verification Plan
1. `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
2. `cargo test --workspace --exclude build-target-a --exclude build-target-b`, `cargo test -p build-target-a`, `cargo test -p build-target-b`, `cargo test -p adapters-hardware-tap`, and `cargo tree -p build-target-b -e features` (confirming `profile-a-auto-capable` and `adapters-windows` are absent).
3. `cargo build --release -p build-target-b` + `bash scripts/verify-binary-symbols.sh target/release/build-target-b.exe`.
4. `ui/`: `npm run lint`, `npm run typecheck`, `npm test`, `npm run build`.
5. CI `security-and-logging-audit` and `openapi-and-doc-api-sync` checks.
6. Minimum 2 conventional git commits (`feat(...)`, `docs(...)`, `tests(...)`).
