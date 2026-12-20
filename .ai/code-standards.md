# Code Standards - Bulaba (`profile-gated-assistant`)

## 1. Language, Runtime & Toolchain Standards

- **Rust**: Stable Rust (Edition 2021+), formatted with `cargo fmt --all` and linted with `cargo clippy --workspace --all-targets -- -D warnings`.
- **Desktop Host**: Tauri v2 (`build-target-a` and `build-target-b` as separate binary crates).
- **UI Frontend**: TypeScript (strict mode) in `ui/shared`, `ui/target-a-overlay`, and `ui/target-b-companion`.

---

## 2. Core Domain Purity (`crates/core-domain`)

- **Zero OS or Hardware Imports**: `core-domain` MUST NOT depend on `windows`, `tauri`, `reqwest`, `tokio::net`, or any OS/hardware crate.
- **Deterministic FSM**: All state transitions (`Idle -> Capturing -> Inferring -> [Presenting.Manual | Presenting.Auto] -> [Containment.Aborting] -> Idle`) must be pure, testable with in-memory fake ports, and deterministic under property tests.
- **Monotonic Clock Abstraction**: Inject time via a `MonotonicClock` trait (`now_ms() -> u64`) so `±250 ms` A/V alignment and `Presenting.Auto` token expiration are 100% deterministic in tests.

---

## 3. Bounded Media Buffers & Backpressure

- **4-Frame Drop-Oldest Video Ring**: Never block the video producer (`ScreenPort`). On capacity overflow, evict the oldest frame immediately and increment `bulaba_buffer_overflow_total{buffer="video_ring"}`.
- **10-Second 16 kHz Audio FIFO + `AudioGapMarker`**: On overflow, drop oldest samples, insert an explicit `AudioGapMarker` so VAD resets cleanly, and increment `bulaba_buffer_overflow_total{buffer="audio_fifo"}`.
- **Ephemeral Volatile Memory Only**: Never write raw video frames or audio buffers to disk.

---

## 4. Adapter & AI Router Patterns

- **Target A Overlay (`adapters-windows`)**:
  - Apply `WS_EX_NOACTIVATE` + `HWND_TOPMOST` so Chrome/Zoom/Teams never fire `visibilitychange`, `document.hidden`, or `window.onblur`.
  - Use `WM_NCHITTEST` / `GetCursorPos` to dynamically toggle `WS_EX_TRANSPARENT` over non-control regions.
  - Apply advisory `WDA_EXCLUDEFROMCAPTURE`.
- **Target A Input & Containment (`adapters-windows/src/input`)**:
  - Map coordinates via `GetDpiForMonitor` + UIA bounding rectangles (or normalized VLM/OCR coords) and run preflight `HWND` hit-testing (`< 3 px` error across `100%–200%` DPI and `80%–125%` Chrome zoom).
  - Batch text into `15–25` character chunks, verify foreground `HWND` before every chunk, and apply randomized `25–65 ms` inter-key jitter.
  - Wire `Ctrl+Shift+Escape` (`RegisterHotKey` / `WH_KEYBOARD_LL`) to flush the queue and revert to `Presenting.Manual` in `< 50 ms`.
- **AI Router (`crates/ai-router`)**:
  - Use `#[serde(deny_unknown_fields)]` on all response models; fail closed to `Presenting.Manual` on any schema violation.
  - Wrap untrusted OCR/audio text in strict prompt-injection delimiters before LLM submission.
- **Hardware & OS Test Isolation**:
  - Default `cargo test --workspace` runs in CI without physical capture cards or multi-DPI monitors. Unit/contract tests in `adapters-windows` and `adapters-hardware-tap` MUST use mocks/fakes, while physical-hardware or live-monitor tests MUST be gated with `#[ignore]`.

---

## 5. Secured Logging & Error Handling

- **Structured JSON Only**: Use `tracing` with JSON formatting in Rust and a structured logger in UI. Never use `println!`, `eprintln!`, `dbg!`, or `console.log` in production code.
- **Graceful Degradation**: Never `unwrap()` or `expect()` on untrusted input, network I/O, or Win32/hardware calls in production paths; return typed errors and fail closed to `Presenting.Manual`.
