# Phase 6 Implementation Plan: Fault Injection, Benchmarks & Artifacts

## 1. Goal & Scope
Implement **Phase 6 (Week 6)** of the Bulaba (`profile-gated-assistant`) roadmap from `.ai/progress-tracker.md` and `tasks/Bulaba Implementation Plan.pdf`:

1. **Fault-Injection & Latency Benchmark Suites**:
   - **AI Router Streaming Latency & Fault-Injection (`crates/ai-router/tests/phase6_benchmarks_and_faults.rs`)**:
     - Measure `p50`/`p95` pre-buffered streaming latency (Local Mode vs. Cloud Mode, hotkey-triggered and VAD-triggered) across `N` iterations reusing a single in-process Axum OpenAI-compatible mock server and `AiRouter` instance (avoiding per-iteration server setup noise), asserting `p95 < 1200 ms` (Cloud), `p95 < 2500 ms` (Local), and `p95 < 1800 ms` (VAD pre-buffered).
     - Expand fault-injection beyond `contract_mock_server.rs` to cover **truncated SSE streams** and **HTTP 429** rate-limit responses alongside adversarial prompt-injection payloads, malformed JSON, unknown fields (`deny_unknown_fields`), out-of-range coordinates, and HTTP 503 responses; verify strict delimiter containment, PII redaction, no silent Local-to-Cloud failover without consent, and fail-closed reversion.
     - Gate live local Ollama / Whisper STT benchmarks behind `#[ignore]` so CI stays fast and deterministic without heavy model weights.
   - **Target A End-to-End Containment & Panic-Abort Verification (`crates/build-target-a/src/lib.rs`)**:
     - Add a multi-threaded end-to-end fault-injection test that spawns `execute_auto_action()` on a background thread with active `25–65 ms` inter-key jitter and invokes `execute_panic_abort()` mid-dispatch, proving lock-free `input_abort_signal` wakeup (zero lock-starvation), buffer purge, zero post-abort leaked characters, and `SessionFsm` reversion through `Containment.Aborting -> Presenting.Manual` in `< 50 ms` across repeated iterations.
   - **Chrome Focus & Click-Through Audit (`crates/adapters-windows` / `#[ignore]` hardware-UI harness)**:
     - Add an `#[ignore]` Windows/Chrome telemetry test verifying that interacting with overlay controls and clicking through transparent regions over standard and F11 fullscreen Chrome (`WS_EX_NOACTIVATE` + `WM_NCHITTEST` / `GetCursorPos`) never fires `document.hidden`, `visibilitychange`, or `window.onblur`.
   - **Automated Benchmark Runner (`scripts/run-benchmarks.sh`)**:
     - Cross-platform bash runner executing isolated crate test/benchmark suites (matching CI's `--exclude` isolation—never unified `cargo test --workspace`) covering DPI/HWND-abort, `±250 ms` A/V sync drift, Target B synthetic HDMI tap latency, fault-injection, and streaming latency with pass/fail summary output.

2. **Finalized `/docs` Artifacts**:
   - `docs/requirements.md` — One-page scope, consent boundaries, EDID-managing HDMI splitter specification for Target B, and all 7 deliberate exclusions / v1 deferrals from `Bulaba Implementation Plan.pdf` (Shared-Binary Profile Gating, Transactional Input Rollback, Stealth/SEB/Auto-Exposure, Biometric Profiling, macOS Target A, External Chrome Zoom Heuristics, Decoupled Whisper Weights in CI).
   - `docs/architecture-blueprint.md` — Hexagonal 4-layer diagram (Mermaid), compile-time `InputPort` exclusion in Target B, Win32 `WM_NCHITTEST` / `GetCursorPos` hit-testing flow, and post-v1 macOS adapter extension spec (`NSWindow.sharingType`, BlackHole).
   - `docs/trade-offs.md` — Engineering rationale for separate binaries vs. runtime toggles, per-chunk `HWND` containment vs. impossible rollback, UIA/DPI mapping vs. brittle Chrome zoom math, randomized jitter vs. v1 biometric profiling, and risk-first build order.
   - `docs/benchmarks.md` — Reproducible methodology defining the pre-buffered streaming latency measurement window (`< 1.2 s` Cloud / `< 2.5 s` Local / `< 1.8 s` VAD), mixed-DPI `< 3 px` accuracy, `< 50 ms` panic-abort measurements, `±250 ms` A/V alignment under overload/jitter, and Target B HDMI tap latency (distinguishing CI mock-server baselines from `#[ignore]` live-hardware runs).
   - `docs/threat-model-privacy.md` — All-party recording consent controls, ephemeral volatile-memory policy, OS keychain credential handling, prompt-injection sanitization, and explicit non-stealth operational boundaries.

3. **Release Packaging, Documentation Sync & Git Audit**:
   - Build both `build-target-a` and `build-target-b` release binaries, run `scripts/verify-binary-symbols.sh` on `build-target-b`, generate SHA-256 provenance checksums, and document code-signing release requirements.
   - Verify `.ai/doc-api.md` and `api/openapi/openapi.yaml` remain synchronized.
   - Reconcile `.ai/progress-tracker.md` Phases 1–5 statuses based on verified test/CI results and record Phase 6 completion notes.
   - Audit Git commit history and create at least two conventional commits (`tests(...)`, `feat(...)`, `docs(...)`).

---

## 2. Files to Create / Modify
- `prompt/phase-6-fault-injection-benchmarks-and-artifacts.md` — This Phase 6 plan.
- `crates/ai-router/tests/phase6_benchmarks_and_faults.rs` — Streaming `p50`/`p95` latency benchmarks + adversarial fault-injection suite.
- `crates/build-target-a/src/lib.rs` — Multi-threaded Target A panic-abort latency test under active `25–65 ms` jitter batch dispatch.
- `crates/adapters-windows/src/overlay/mod.rs` (or `tests/`) — `#[ignore]` Chrome focus & click-through telemetry audit (`document.hidden`, `visibilitychange`, `window.onblur`).
- `scripts/run-benchmarks.sh` — Automated DPI, HWND-abort, A/V sync, Target B HDMI tap & streaming latency runner (using isolated crate invocations).
- `docs/requirements.md`
- `docs/architecture-blueprint.md`
- `docs/trade-offs.md`
- `docs/benchmarks.md`
- `docs/threat-model-privacy.md`
- `.ai/progress-tracker.md` — Reconcile Phases 1–5 statuses and update Phase 6 completion notes.

---

## 3. Compile-Time & Containment Invariants
1. **No Threshold Relaxation**: All calibrated thresholds (`< 50 ms` panic abort, `< 3 px` DPI error, `±250 ms` A/V alignment, `15–25` char chunks, `25–65 ms` jitter, `p95 < 1.2 s` Cloud / `< 2.5 s` Local / `< 1.8 s` VAD) remain strictly enforced.
2. **Compile-Time Isolation**: `build-target-b` remains completely isolated from `adapters-windows`, `InputPort`, and `profile-a-auto-capable`.
3. **Secured Logging**: Zero `println!`, `eprintln!`, `dbg!`, or `console.*` in production crate/UI sources; all secrets and raw PII redacted.

---

## 4. Verification Plan
1. **UI Checks**: `cd ui && npm run lint && npm run typecheck && npm test`.
2. **Secured Logging & OpenAPI Audit**: Verify zero forbidden macros/console calls and validate `api/openapi/openapi.yaml` (OpenAPI 3.1).
3. **Rust Checks (Feature-Isolated)**:
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace --exclude build-target-a --exclude build-target-b`
   - `cargo test -p build-target-a`
   - `cargo test -p build-target-b`
   - `bash scripts/run-benchmarks.sh`
4. **Release Build, Symbol Audit & Provenance**:
   - `cargo build --release -p build-target-a`
   - `cargo build --release -p build-target-b`
   - `bash scripts/verify-binary-symbols.sh target/release/build-target-b.exe`
   - Generate SHA-256 checksums for `build-target-a.exe` and `build-target-b.exe` (and note code-signing requirements for CI release artifacts).
   - *(Note: Rust toolchain / CI runner required if `cargo` is not installed locally.)*
5. **Git Commit Audit**: Verify conventional commit history and at least 2 commits for Phase 6.
