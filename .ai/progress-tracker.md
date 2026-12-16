# Progress Tracker & Implementation Roadmap - Bulaba (`profile-gated-assistant`)

## 1. Risk-Adjusted 6-Week Implementation Phases

This roadmap tracks the implementation milestones distilled from `tasks/Bulaba Implementation Plan.pdf`:

| Phase | Duration | Focus Area & Deliverables | Exit Gate / Verification | Status |
| :--- | :--- | :--- | :--- | :--- |
| **Phase 0: Repository & AI Spec Alignment** | Pre-Week 1 | - `.gitignore` excluding `tasks/`, GitHub Actions CI (`lint-and-typecheck`, `security-and-logging-audit`, `openapi-and-doc-api-sync`, `test-suites`).<br>- Updated `.ai.md`, `.ai/*`, and `GEMINI.md` aligned with Bulaba (`profile-gated-assistant`) and `Production Grade Backend Concepts.pdf`.<br>- Pressure-test hardening: FSM exit clarity (`Containment.Aborting -> Presenting.Manual | Idle`), `grant_capture_consent` & `issue_capability_token` IPC contracts, `CapabilityTokenClaims`, hardware test mocking rules, and CI workflow fixes. | CI workflow configured; all `.ai/` specs and `GEMINI.md` synchronized and pressure-tested. | Completed |
| **Phase 1: Core Domain & Invariants** | Week 1 | - Workspace `Cargo.toml`, `api/openapi/openapi.yaml`, `crates/core-domain` FSM, port traits (`TokenVerifier`, `ScreenPort`, `AudioPort`, `InferencePort`, feature-gated `InputPort`), monotonic clock trait, 4-frame drop-oldest video ring + 10s 16 kHz audio FIFO with `AudioGapMarker`, `±250 ms` A/V aligner, and `ExecutionPolicyGate`. | 100% pass rate on deterministic property tests and in-memory fake-port FSM invariants. | Implemented (CI verification pending) |
| **Phase 2: AI Router + Win32 Overlay Spike** | Week 2 | - `crates/ai-router` (OpenAI-compatible mock/Ollama/Cloud streaming clients, prompt-injection delimiters, PII redactor, fail-closed JSON validator).<br>- **In parallel**: Win32 + WebView2 focus/transparency spike validating `WS_EX_NOACTIVATE` and `WM_NCHITTEST` / `GetCursorPos` click-through toggling. | AI contract tests pass with fail-closed JSON handling; overlay spike proves zero Chrome `visibilitychange` / `window.onblur` events. | Implemented (CI verification pending) |
| **Phase 3: Build Target A Overlay & Capture** | Week 3 | - Harden Week 2 Win32 overlay into `build-target-a`, integrate DXGI compositor capture (`DxgiScreenAdapter`), advisory `WDA_EXCLUDEFROMCAPTURE`, WASAPI loopback audio (`WasapiLoopbackAdapter`), `WindowsCredentialProvider`, HMAC `HmacCapabilityAuthority`, deterministic `VadDetector`, and `ui/` overlay workspace. | Zero focus-loss events across standard and F11 fullscreen Chrome; streaming VAD pipeline meets `±250 ms` alignment. | Implemented (CI verification pending) |
| **Phase 4: Build Target B (Read-Only Companion)** | Week 4 | - Implement `adapters-hardware-tap` (USB UVC/UAC ingestion), fullscreen companion dashboard UI (`ui/target-b-companion`, zero auto-execution controls), and Cargo feature isolation stripping `InputPort`.<br>- Implement `scripts/verify-binary-symbols.sh`. | CI `verify-binary-symbols.sh` confirms zero OS input symbols while allowing Cloud Mode TLS/HTTP; end-to-end HDMI tap latency benchmarked. | Implemented (CI verification pending) |
| **Phase 5: Preflight Input Adapter & Containment (Target A)** | Week 5 | - Implement `GetDpiForMonitor` + UIA/normalized coordinate mapper, preflight `HWND` hit-testing, foreground `HWND` verification before every 15–25 char chunk, `25–65 ms` randomized jitter scheduler, and `RegisterHotKey` / `WH_KEYBOARD_LL` panic abort. | Coordinate accuracy `< 3 px` across `100%–200%` mixed DPI & `80%–125%` Chrome zoom; panic abort and `HWND`-mismatch abort verified `< 50 ms`. | Implemented (CI verification pending) |
| **Phase 6: Fault Injection, Benchmarks & Artifacts** | Week 6 | - Implemented `crates/ai-router/tests/phase6_benchmarks_and_faults.rs` (`p50`/`p95` streaming latency & truncated SSE/429/503/schema fault injection), `crates/build-target-a/src/lib.rs` multi-threaded `< 50 ms` panic-abort test under `25–65 ms` jitter, `#[ignore]` Chrome focus & click-through audit in `adapters-windows`, `scripts/run-benchmarks.sh`, and finalized `/docs/*` artifacts (`requirements.md`, `architecture-blueprint.md`, `trade-offs.md`, `benchmarks.md`, `threat-model-privacy.md`).<br>- Added `.env.example` and 12-Factor `.env` / environment configuration loading (`ai_router::env`, `from_env()` configs, `build-target-a`, `build-target-b`, `scripts/run-benchmarks.sh`) while keeping secrets in OS Keychain / Credential Manager. | UI lint/typecheck/tests & secured logging audit pass locally; Rust `cargo` test/benchmark/release-binary & `verify-binary-symbols.sh` gates pending CI runner (`cargo` not installed locally). | Implemented (CI verification pending) |

---

## 2. Architecture Decision Records (ADRs)

- **ADR-001: Compile-Time Dual-Target Isolation over Shared-Binary Runtime Toggles**: Separate binary crates (`build-target-a` and `build-target-b`) enforce security boundaries at compile time by stripping `InputPort` and auto-execution UI from Target B, verified via CI symbol inspection (`verify-binary-symbols.sh`).
- **ADR-002: Batch-Gated Side-Effect Containment over Transactional OS Input Rollback**: Because OS keystrokes/clicks cannot be undone once emitted, `Presenting.Auto` uses preflight `HWND` hit-testing, `15–25` character chunking, per-chunk foreground `HWND` verification, and `< 50 ms` panic abort (`Containment.Aborting -> Presenting.Manual`).
- **ADR-003: UIA Bounding Rects + `GetDpiForMonitor` over External Chrome Zoom Heuristics**: Combines `GetDpiForMonitor` with UIA/normalized VLM coordinates and preflight `HWND` hit-testing to achieve `< 3 px` accuracy across mixed DPI and `80%–125%` Chrome zoom.
- **ADR-004: Drop-Oldest Ring Buffers & `AudioGapMarker` over Blocking Media Queues**: Prevents producer stalls under backpressure while keeping `±250 ms` monotonic A/V alignment and clean VAD resets.
- **ADR-005: Fail-Closed OpenAI-Compatible AI Router**: Wraps localhost (`127.0.0.1`) and explicit-consent cloud providers behind strict JSON schemas (`deny_unknown_fields`) and prompt-injection delimiters, reverting to `Presenting.Manual` on any violation.

---

## 3. Operational Runbooks

### Runbook 1: `Presenting.Auto` Unexpectedly Reverts to `Presenting.Manual`
1. Inspect structured JSON logs for `bulaba_containment_aborts_total` and `abort_reason` (`panic_hotkey`, `hwnd_mismatch`, `invalid_token`, `schema_fail`).
2. If `hwnd_mismatch`, verify the target window did not lose focus or spawn a modal dialog mid-chunk.
3. If `schema_fail`, inspect the sanitized `ai-router` validation error without logging raw prompt/transcript PII.

### Runbook 2: A/V Alignment Drift Exceeds `±250 ms` or VAD Stalls
1. Check `bulaba_av_sync_drift_ms` and `bulaba_buffer_overflow_total{buffer="audio_fifo"}`.
2. Confirm `AudioGapMarker` events triggered clean VAD resets and no blocking I/O occurred on the capture thread.

### Runbook 3: CI Symbol Audit Fails on `build-target-b`
1. Run `scripts/verify-binary-symbols.sh` locally on the release binary to identify the offending symbol.
2. Trace which crate transitively enabled `profile-a-auto-capable` or linked `adapters-windows` / OS input APIs, and sever the dependency in `Cargo.toml`.

---

## 4. Git Commit Standards

- **Git Commit Frequency**: Commit code as you build. Every working session or phase must contain **at least two git commits**.
- **Conventional Commit Patterns**: All git commit messages must strictly adhere to the following prefixes:
  - `feat:` for new features 
  - `fix:` for bug fixes
  - `refactor:` for code refactoring
  - `docs:` for documentation updates
  - `tests:` for tests addition and modification
  - `chore:` for maintenance tasks and environment setup
