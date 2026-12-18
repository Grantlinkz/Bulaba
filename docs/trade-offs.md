# Bulaba (`profile-gated-assistant`) — Engineering Trade-Offs

## 1. Separate Binaries vs. Runtime Profile Toggles (ADR-001)
- **Decision**: Maintain two separate binary crates (`build-target-a` and `build-target-b`) with Cargo feature `profile-a-auto-capable` compiled out of Target B.
- **Trade-off**: Slightly higher build matrix maintenance (two Tauri hosts and isolated Cargo test invocations) in exchange for a **verifiable compile-time security boundary**. A runtime toggle leaves `SendInput` / `SetWindowsHookEx` in the binary's import table and memory space; separate binaries let `scripts/verify-binary-symbols.sh` prove zero OS input symbols exist in Target B.

## 2. Per-Chunk `HWND` Containment vs. Impossible Input Rollback (ADR-002)
- **Decision**: Reject transactional OS input rollback as impossible; instead enforce preflight `HWND` hit-testing, `15–25` character chunking, per-chunk foreground `HWND` verification, and `< 50 ms` `Ctrl+Shift+Escape` panic abort (`Containment.Aborting -> Presenting.Manual`).
- **Trade-off**: If a user switches windows mid-typing, up to one already-emitted `15–25` character chunk may remain in the original window (with zero characters leaked to the newly focused window), rather than attempting fragile synthetic `Ctrl+Z` undo sequences that can corrupt application state.

## 3. UIA / `GetDpiForMonitor` Mapping vs. Brittle Chrome Zoom Math (ADR-003)
- **Decision**: Map UIA bounding rectangles and `[0.0, 1.0]` normalized VLM/OCR coordinates using `GetDpiForMonitor` + preflight `HWND` hit-testing (`< 3 px` accuracy), cutting external Chrome zoom heuristics.
- **Trade-off**: Relies on OS UIA trees and normalized coordinates rather than scraping browser zoom factors via accessibility/extension hooks, eliminating brittle per-browser zoom drift across `100%–200%` mixed-DPI monitors and `80%–125%` Chrome zoom.

## 4. Randomized `25–65 ms` Jitter vs. v1 Biometric Profiling
- **Decision**: Defer biometric dwell/flight profiling and its associated biometric consent/storage compliance to v2; use a simple interruptible `25–65 ms` randomized inter-key jitter scheduler (`InterruptibleAbortSignal`) in v1.
- **Trade-off**: Simpler deterministic scheduling and zero biometric data handling, while ensuring `execute_panic_abort()` wakes the jitter wait lock-free in microseconds (`< 50 ms` total abort latency).

## 5. Risk-First Build Order & Drop-Oldest Buffers (ADR-004, ADR-005)
- **Decision**: Build `core-domain` FSM/buffers and `ai-router` fail-closed contracts first (Phases 1–2), validate the Win32 `WS_EX_NOACTIVATE` overlay spike early (Phase 2), and use non-blocking drop-oldest buffers (`4-frame` video ring + `10s` audio FIFO with `AudioGapMarker`).
- **Trade-off**: Under heavy backpressure, older frames/samples are dropped rather than stalling capture threads, preserving `±250 ms` monotonic A/V alignment and clean VAD resets.
