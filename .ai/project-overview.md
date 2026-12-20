# Project Overview - Bulaba (`profile-gated-assistant`)

## 1. Product Definition

**Bulaba** (`profile-gated-assistant`) is a **remote-only, disclosed decision-support and accessibility/workflow assistant** built as a Modular Monolith with Hexagonal Architecture (Ports & Adapters) in Rust and Tauri v2.

It defaults to 100% passive, manual delivery (`Presenting.Manual`) across all environments while isolating opt-in, preflight-validated automated execution (`Presenting.Auto`) strictly to authorized **Build Target A (Windows 10/11 Same-OS Overlay)** desktop sessions. **Build Target B (Read-Only Hardware Tap Companion)** compiles out `InputPort` and all auto-execution UI at compile time.

---

## 2. Dual Build Targets

| Target | Role | OS / Hardware | Input Capability |
| :--- | :--- | :--- | :--- |
| **`build-target-a`** | Same-OS Overlay Desktop App | Windows 10 (2004+) / Windows 11 (`WS_EX_NOACTIVATE`, `HWND_TOPMOST`, `WM_NCHITTEST` / `GetCursorPos` click-through, `WDA_EXCLUDEFROMCAPTURE`, DXGI + WASAPI loopback) | `Presenting.Manual` (default) + opt-in `Presenting.Auto` gated by UI toggle, OS permissions, signed capability token, and per-chunk foreground `HWND` verification |
| **`build-target-b`** | Read-Only Hardware Tap Companion | Secondary laptop/tablet ingesting unencrypted HDMI via external EDID-managing 1-to-2 HDMI splitter + USB 3.0 UVC/UAC capture card | **Zero** — `InputPort` and all auto-execution UI are compiled out (`verify-binary-symbols.sh` CI gate); Cloud Mode TLS/HTTP permitted |

---

## 3. Strategic Objectives & Measurable Success Criteria

1. **Compile-Time Isolation Boundaries**:
   - Automated symbol inspection (`llvm-nm` / `nm` / `dumpbin` via `scripts/verify-binary-symbols.sh`) confirms zero OS input-injection symbols (`SendInput`, `keybd_event`, `mouse_event`, `SetWindowsHookEx`, `CGEventPost`, `uinput`) in `build-target-b`, while explicitly permitting standard TLS/HTTP client symbols for companion-device Cloud Mode.
2. **Strict Core Domain Purity**:
   - `crates/core-domain` isolates 100% of FSM governance (`Idle -> Capturing -> Inferring -> [Presenting.Manual | Presenting.Auto] -> [Containment.Aborting -> Presenting.Manual | Idle]`), bounded ring buffers, monotonic clock alignment, and execution policies with zero OS or hardware dependencies.
3. **Fail-Closed Side-Effect Containment (`< 50 ms` Panic Abort)**:
   - Global panic hotkey (`Ctrl+Shift+Escape` via `RegisterHotKey` / `WH_KEYBOARD_LL`), any foreground `HWND` mismatch between 15–25 character chunks, or an invalid capability token enters `Containment.Aborting`, flushes the batch queue, and reverts the FSM to `Presenting.Manual` in `< 50 ms` (or transitions to `Idle` on explicit session dismiss/fatal reset).
4. **Spatial Grounding Accuracy (`< 3 px`)**:
   - `GetDpiForMonitor` combined with Windows UI Automation (UIA) bounding rectangles or normalized VLM/OCR coordinates achieves `< 3 px` targeting error across `100%–200%` mixed-DPI displays and `80%–125%` Chrome zoom, verified by preflight `HWND` hit-testing.
5. **End-to-End Latency Budgets (Pre-Buffered Streaming Baseline)**:
   - Hotkey-triggered capture-to-first-presented-tokens `p95`: `< 1.2 s` (Cloud Mode) and `< 2.5 s` (Local Mode).
   - Continuous VAD-triggered spoken bullet presentation `p95` (measured from end-of-speech using pre-buffered audio, Cloud Mode / audio-only fast path): `< 1.8 s`.
6. **A/V Synchronization & Buffer Determinism**:
   - Audio-to-video alignment stays within `±250 ms` on a per-process monotonic clock with zero producer blocking under overload (4-frame drop-oldest video ring + 10-second 16 kHz audio FIFO with `AudioGapMarker`).

---

## 4. Deliberate Exclusions & v1 Deferrals

- **Shared-Binary Profile Gating (Permanent Exclusion)**: Separate build targets (`build-target-a` vs. `build-target-b`) are mandatory to enforce compile-time security boundaries.
- **Transactional Input Rollback (Permanent Exclusion)**: OS keystrokes/clicks cannot be undone once emitted; replaced by preflight `HWND` validation, 15–25 character batching, abort-before-batch, and best-effort backspace compensation.
- **Stealth, Lockdown Browsers (SEB), & Auto-Exposure Fallback (Permanent Exclusion)**: Advisory OS flags (`WDA_EXCLUDEFROMCAPTURE`) are bypassable by full-monitor capture; no software architecture defeats physical room scans or gaze tracking.
- **Biometric Dwell/Flight Profiling (Deferred to v2)**: Replaced in v1 by simple randomized inter-key jitter (`25–65 ms`) to avoid biometric compliance overhead and scheduler complexity.
- **macOS Target A Implementation (Deferred to v2)**: Locked strictly to Windows 10/11 for v1; BlackHole audio routing and `NSWindow.sharingType` are documented strictly as architectural extension points.
- **External Chrome Zoom Heuristics (Cut)**: Replaced by UIA bounding rects and VLM/OCR normalized coordinates mapped through Per-Monitor DPI + preflight `HWND` verification.
- **Bundled Whisper Weights in CI (Decoupled)**: Local STT integration is tested against local/nightly runners and mock OpenAI-compatible servers in CI to eliminate binary bloat.
