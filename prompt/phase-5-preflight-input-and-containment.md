# Phase 5 Implementation Plan: Preflight Input Adapter & Containment (Target A)

## 1. Goal & Scope
Implement **Phase 5 (Week 5)** of the Bulaba (`profile-gated-assistant`) roadmap from `.ai/progress-tracker.md` and `tasks/Bulaba Implementation Plan.pdf`:

1. **Preflight Input Adapter, DPI/UIA Coordinate Mapper & Global Panic Hook (`crates/adapters-windows/src/input/mod.rs`)**:
   - **DPI & UIA/Normalized Coordinate Mapper**:
     - Query `GetDpiForMonitor` (`Win32::UI::HiDpi`) for the monitor containing the target `HWND` / point and combine with target window client/screen bounds and optional Windows UI Automation (UIA) element bounding rectangles (`IUIAutomation` with explicit `CoInitializeEx` COM apartment handling).
     - Separate pure geometry/DPI/zoom mapping math (`monitor_dpi`, `window_rect`, `uia_rect`, `NormalizedCoords` -> physical `(x, y)`) from Win32/COM FFI so deterministic unit tests run on headless CI without physical monitors, achieving `< 3 px` targeting error across `100%`, `125%`, `150%`, and `200%` Windows DPI scaling and `80%`, `100%`, and `125%` Chrome zoom.
   - **Preflight `HWND` Hit-Testing**:
     - Verify `GetForegroundWindow()` and `WindowFromPoint` / `GetAncestor(..., GA_ROOT)` against `hwnd_allowlist` before any click or text injection.
     - Reject any occluded, minimized, non-allowlisted, or mismatched `HWND` fail-closed (`DomainError::HwndMismatch`).
   - **`WindowsInputAdapter` (`core_domain::ports::InputPort`)**:
     - `foreground_hwnd()` -> `GetForegroundWindow()` as `u64`.
     - `preflight_hit_test(action, allowlist)` -> validates allowlist membership, foreground `HWND`, target bounds, and DPI-mapped hit-test.
     - `send_text_chunk(hwnd, chunk)` -> re-verifies `GetForegroundWindow() == hwnd`, checks the atomic abort flag before each keystroke, and injects UTF-8 `15–25` char chunks via `SendInput` (`KEYEVENTF_UNICODE`) with randomized `25–65 ms` inter-key jitter using an **interruptible** wait (`Arc<(Mutex<bool>, Condvar)>` or Win32 manual-reset event) woken immediately by `abort_and_flush()` so panic abort never blocks on a `65 ms` sleep. (v1 omits best-effort backspace compensation in favor of abort-before-batch with zero chars leaked to a new `HWND`.)
     - `send_click(hwnd, coords)` -> re-verifies `GetForegroundWindow() == hwnd`, maps `NormalizedCoords` via `GetDpiForMonitor` + target bounds, and dispatches mouse click via `SendInput`.
     - `abort_and_flush()` -> sets atomic abort flag immediately, wakes the interruptible jitter `Condvar`/event in `< 1 ms` to cancel any in-progress dispatch, and releases modifier keys if needed.
   - **Global Panic Abort Hotkey (`Ctrl+Shift+Escape`)**:
     - Register `Ctrl+Shift+Escape` via `RegisterHotKey` / `WH_KEYBOARD_LL` (`Win32::UI::WindowsAndMessaging`) on a dedicated listener thread in `adapters-windows/src/input`. The hook callback MUST remain lock-free and non-blocking (`< 1 ms`: set atomic abort flag, wake `Condvar`/event, signal abort channel) so Windows never times out or bypasses the hook; the abort handler invokes `input.abort_and_flush()`, `fsm.policy_gate_mut().trigger_panic()`, `purge_ephemeral_media()`, and transitions `SessionFsm` through `Containment.Aborting -> Presenting.Manual` in `< 50 ms`.

2. **Build Target A Host Integration (`crates/build-target-a`)**:
   - Replace the `const fn` stub `os_input_permission_ready()` with a real Windows preflight check (active input desktop / UIA COM readiness / panic-hook registration; fail-closed `false` on non-Windows or any initialization failure), plus an explicit test-only readiness override on `AppState::with_components` so `build-target-a` unit tests remain deterministic in headless CI.
   - Wire `WindowsInputAdapter` and an `AutoAction` runner into `AppState` bound strictly to `SessionFsm::policy_gate()` / `policy_gate_mut()` (do **not** instantiate a duplicate `ExecutionPolicyGate`, which would mismatch `gate_id` / `auth_generation` and fail with `StaleBatch`). Handle both `ActionType::Click` (`preflight_hit_test` -> `send_click`) and `ActionType::TypeText` (`preflight_hit_test` -> `StatefulBatchDispatcher::new_for_gate` + `dispatch_next` loop), reverting immediately through `Containment.Aborting -> Presenting.Manual` on any `HwndMismatch`, `InvalidToken`, `PanicHotkey`, or adapter error.
   - Update `AppState::execute_panic_abort()` to call `input.abort_and_flush()` and `fsm.policy_gate_mut().trigger_panic()` alongside `purge_ephemeral_media()` and the FSM transition, and wire the `Ctrl+Shift+Escape` global panic listener in `build-target-a::run()` to `AppState::execute_panic_abort()` + `fsm://state-changed`.
   - Cross-check `target_hwnd_allowlist` in `enable_auto_mode` against the verified token's `claims.hwnd_allowlist`, and expose read-only target window enumeration / foreground `HWND` inspection IPC (`list_target_windows`, `get_foreground_hwnd` — pending human-in-the-loop confirmation) so the Target A overlay UI can populate `target_hwnd_allowlist` safely.

3. **Target A Overlay UI (`ui/target-a-overlay`)**:
   - Enable the gated `Auto (Gated)` workflow when `os_input_permission_ready` is `true`, allowing the operator to select an allowlisted target `HWND`, mint a session-scoped `CapabilityToken` via `issue_capability_token`, and enter `Presenting.Auto` via `enable_auto_mode`.
   - Surface containment abort reasons (`panic_hotkey`, `hwnd_mismatch`, `invalid_token`, `schema_fail`) clearly in the overlay UI, and sync `PanicAbortResult.cleanup_error?: string` in `ui/shared/src/types.ts`.

4. **Verification, Fault Injection & Benchmarks**:
   - **DPI & Chrome Zoom Matrix Tests**: Deterministic unit tests across `100%`, `125%`, `150%`, `200%` Windows DPI and `80%`, `100%`, `125%` Chrome zoom asserting `< 3 px` error and accurate preflight `HWND` rejection.
   - **Per-Chunk Foreground `HWND` Fault Injection**: Simulate a foreground window switch mid-stream between `15–25` char chunks; assert immediate `Containment.Aborting -> Presenting.Manual` with zero characters leaked to the new window.
   - **Panic Abort Latency Benchmark**: Trigger panic abort across `1,000` iterations during active batch dispatch, asserting `< 50 ms` total cancellation and queue-flush latency.
   - **Live Windows Hardware/Monitor Tests**: Gate physical `SendInput` / multi-DPI monitor tests behind `#[ignore]` so CI runs deterministically without physical multi-DPI monitors.

5. **Documentation & Contract Sync**:
   - Update `.ai/doc-api.md` with any new `adapters-windows/src/input` types, `InputPort` implementation details, and Target A IPC commands/metrics.
   - Update `.ai/progress-tracker.md` for Phase 5.

---

## 2. Files to Create / Modify
- `crates/adapters-windows/Cargo.toml` — Add any required `Win32_UI_Input_KeyboardAndMouse` / `Win32_UI_Accessibility` features if needed for `SendInput` / UIA.
- `crates/adapters-windows/src/lib.rs` — Export `pub mod input;`.
- `crates/adapters-windows/src/input/mod.rs` — DPI/UIA coordinate mapper, preflight `HWND` hit-tester, `WindowsInputAdapter` (`InputPort`), `25–65 ms` jitter scheduler, and `RegisterHotKey` / `WH_KEYBOARD_LL` `Ctrl+Shift+Escape` panic listener + deterministic unit/fault-injection/benchmark tests.
- `crates/build-target-a/src/lib.rs` — `os_input_permission_ready()`, `ExecutionPolicyGate` + `StatefulBatchDispatcher` auto-action runner, global panic-abort wiring, and tests.
- `ui/target-a-overlay/src/{ipc.ts,overlayController.ts,overlayController.test.ts,main.ts}` & `ui/shared/src/types.ts` — Target `HWND` allowlist selection + `Auto (Gated)` toggle flow.
- `.ai/doc-api.md` & `.ai/progress-tracker.md` — Sync Phase 5 contracts and status.

---

## 3. Compile-Time & Containment Invariants
1. **Compile-Time Isolation**: `adapters-windows` (including `src/input`) MUST remain linked **only** by `build-target-a`, never by `core-domain` or `build-target-b`.
2. **Core Domain Purity**: `crates/core-domain` remains 100% OS- and hardware-agnostic.
3. **Fail-Closed Containment**: Default to `Presenting.Manual`; any `HWND` mismatch, invalid/expired capability token, malformed AI JSON, or `Ctrl+Shift+Escape` panic hotkey immediately flushes the batch queue and reverts to `Presenting.Manual` in `< 50 ms`.
4. **Secured Logging**: Zero `println!`, `eprintln!`, `dbg!`, or `console.*`; redact all capability tokens, secrets, and raw user/transcript PII.

---

## 4. Verification Plan
1. `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
2. `cargo test --workspace --exclude build-target-a --exclude build-target-b`, `cargo test -p adapters-windows`, `cargo test -p build-target-a`, `cargo test -p build-target-b`.
3. `cargo build --release -p build-target-b` + `bash scripts/verify-binary-symbols.sh target/release/build-target-b.exe`.
4. `ui/`: `npm run lint`, `npm run typecheck`, `npm test`, `npm run build`.
5. Minimum 2 conventional git commits (`feat(...)`, `tests(...)`, `docs(...)`).
