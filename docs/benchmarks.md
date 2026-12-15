# Bulaba (`profile-gated-assistant`) — Benchmarks & Verification Methodology

## 1. Performance Budgets & Measured Baselines

| Metric | Target Budget | Verification Suite | Execution Environment |
| :--- | :--- | :--- | :--- |
| **Cloud Streaming Latency (`p95`)** | `< 1200 ms` | `crates/ai-router/tests/phase6_benchmarks_and_faults.rs` | CI (in-process Axum SSE mock server) |
| **Local Streaming Latency (`p95`)** | `< 2500 ms` | `crates/ai-router/tests/phase6_benchmarks_and_faults.rs` | CI (mock) + `#[ignore]` live Ollama |
| **VAD Pre-Buffered Streaming (`p95`)** | `< 1800 ms` | `crates/ai-router/tests/phase6_benchmarks_and_faults.rs` | CI (pre-buffered audio + SSE mock) |
| **Panic Abort Latency** | `< 50 ms` | `crates/build-target-a/src/lib.rs` (`multithreaded_panic_abort_mid_jitter_dispatch_completes_under_50ms_with_zero_leaked_chars`) | CI (active `25–65 ms` jitter thread) |
| **Mixed-DPI Targeting Error** | `< 3 px` | `crates/adapters-windows/src/input/mod.rs` (`dpi_and_chrome_zoom_*`) | CI (100%–200% DPI & 80%–125% zoom) |
| **A/V Sync Alignment** | `±250 ms` | `crates/core-domain/tests/property_buffers_clock.rs` | CI (proptest + monotonic clock) |
| **Chrome Focus Loss** | `0` events | `crates/adapters-windows/src/overlay/mod.rs` (`phase6_chrome_focus_and_click_through_audit`) | `#[ignore]` live Windows + Chrome |
| **Target B HDMI Tap Status** | Deterministic | `crates/adapters-hardware-tap/src/uvc_uac/mod.rs` | CI (synthetic UVC/UAC + HDCP frames) |

---

## 2. Pre-Buffered Streaming Latency Methodology

1. **Measurement Window**:
   - **Hotkey-triggered**: Elapsed wall-clock time (`Instant::now()`) from `AiRouter::infer_async()` invocation to receipt and fail-closed schema validation of the complete `AssistantSuggestion` SSE stream.
   - **VAD-triggered (pre-buffered)**: Elapsed time from end-of-speech audio chunk submission (`transcribe_audio` + `AudioOnly` `infer_async`) to validated `AssistantSuggestion`.
2. **Server Reuse**: `phase6_benchmarks_and_faults.rs` reuses a single in-process Axum OpenAI-compatible mock server and a single `AiRouter` instance across `N = 25` iterations (after connection-pool warm-up) to eliminate per-iteration socket/server setup noise.
3. **CI vs. Live Hardware Separation**:
   - CI runs deterministic mock-server and synthetic-adapter suites via `scripts/run-benchmarks.sh` (using isolated crate invocations matching CI's `--exclude` isolation).
   - Live local Ollama / Whisper STT and live Windows/Chrome focus telemetry tests are gated with `#[ignore]` and executed on physical hardware via `bash scripts/run-benchmarks.sh --live`.

---

## 3. Panic-Abort & Containment Latency Methodology

- `build-target-a` spawns `execute_auto_action()` on a background thread with `25–65 ms` inter-key jitter (`WindowsInputAdapter::with_backend(..., (25, 65))`).
- Once typing begins, the main thread invokes `execute_panic_abort()`, which triggers the lock-free `InterruptibleAbortSignal` (`AtomicBool` + `Condvar::notify_all()`), flushes `InputPort`, purges `VideoRingBuffer` and `AudioFifoBuffer`, and transitions `SessionFsm` through `Containment.Aborting -> Presenting.Manual`.
- Both `panic_abort_latency_ms` and wall-clock duration are asserted `< 50 ms`, with **zero post-abort leaked characters** after joining the background thread.

---

## 4. Reproducible Execution

```bash
# Run all CI-safe isolated benchmark & fault-injection suites
bash scripts/run-benchmarks.sh

# Run with live local Ollama / Whisper and Windows/Chrome telemetry
bash scripts/run-benchmarks.sh --live
```
