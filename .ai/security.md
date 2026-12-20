# Security & Threat Model - Bulaba (`profile-gated-assistant`)

## 1. Security Architecture & Threat Boundaries

Bulaba enforces defense-in-depth across compile-time build boundaries, runtime side-effect containment, credential isolation, and secured observability:

1. **Compile-Time Binary Isolation (Build Target A vs. Build Target B)**:
   - Shared-binary runtime toggles are permanently excluded as a security boundary.
   - `build-target-b` omits `profile-a-auto-capable`, compiles out `InputPort`, omits all auto-execution UI (`ui/target-b-companion`), and links only `adapters-hardware-tap`.
   - **CI Gate (`scripts/verify-binary-symbols.sh` + `cargo tree` isolation check)**: Inspects `build-target-b` with `llvm-nm` / `nm` / `dumpbin` and fails the build if any OS input-injection symbol (`SendInput`, `keybd_event`, `mouse_event`, `SetWindowsHookEx`, `CGEventPost`, `uinput`) is present in binary symbols, or if `keybd_event`, `mouse_event`, `SetWindowsHookEx`, `CGEventPost`, or `uinput` appears in PE COFF imports, while permitting standard TLS/HTTP symbols for companion-device Cloud Mode. Because Tauri v2's `tao` windowing crate unconditionally imports `SendInput` from `USER32.dll` in Windows PE COFF imports, CI also enforces a `cargo tree -p build-target-b` gate confirming `adapters-windows`, `profile-a-auto-capable`, `InputPort`, and `Win32_UI_Input_KeyboardAndMouse` are completely absent from Target B's dependency and feature graph. (`build-target-b` must also avoid Tauri plugins/features such as `global-shortcut` that transitively import `SetWindowsHookEx` on Windows.)

2. **Fail-Closed `Presenting.Auto` Containment (Target A Only)**:
   - Both binaries boot into `Presenting.Manual` with Local Mode (`127.0.0.1`) selected by default.
   - Entering `Presenting.Auto` requires all 3 preconditions:
     1. Explicit operator UI toggle.
     2. Verified Windows accessibility/input permissions + target `HWND` allowlist selection.
     3. A valid, time-bounded, session-scoped signed capability token.
   - **Per-Chunk Foreground `HWND` Verification**: Re-verify the foreground `HWND` before every `15–25` character chunk. Any window switch triggers `Containment.Aborting -> Presenting.Manual` with zero characters leaked.
   - **Global Panic Abort (`< 50 ms`)**: `Ctrl+Shift+Escape` (`RegisterHotKey` / `WH_KEYBOARD_LL`) flushes the batch queue and reverts to `Presenting.Manual` in `< 50 ms`.

3. **Prompt-Injection & AI Payload Hardening**:
   - Untrusted OCR screen text and audio transcripts are wrapped in explicit prompt-injection delimiters (`ai-router/src/security/`) and sanitized before LLM inference.
   - All AI outputs are validated against strict JSON schemas (`fail-closed`); malformed payloads or out-of-range coordinates immediately revert the FSM to `Presenting.Manual`.

4. **Consent, Secrets Management & Ephemeral Memory**:
   - **First-Run Consent Gate**: Explicit operator consent for audio/screen capture (all-party recording compliance) and explicit opt-in before Cloud Mode egress. (Biometric dwell/flight profiling and biometric consent workflows are deferred to v2.)
   - **Secrets & Capability Signing**: Cloud API keys (Deepgram, OpenAI, Gemini, Claude) and capability-signing keys live exclusively in Windows Credential Manager / OS Keychain—never in `.env` committed to Git, config files, or logs. The Rust backend signs and verifies `CapabilityTokenClaims` so WebView2/JS and untrusted AI payloads cannot forge or extend `Presenting.Auto` TTL or `hwnd_allowlist`.
   - **Ephemeral Memory**: Video rings and 10s audio FIFOs remain strictly in volatile RAM and are purged on session end or abort.

5. **Non-Stealth Operational Honesty**:
   - `WDA_EXCLUDEFROMCAPTURE` is treated strictly as advisory (bypassable by full-monitor capture). Bulaba makes no stealth or anti-proctoring claims.

---

## 2. Secured Logging Invariants

All logs must be machine-parseable structured JSON (`tracing` JSON subscriber) with correlated `trace_id` / `session_id`:
- **Strict Redaction**: Never log `Authorization` headers, Cloud API keys, signed capability tokens, OS Keychain secrets, raw screen OCR dumps, or unredacted user/transcript PII/PHI.
- **No Raw Stdout/Debug**: `println!`, `eprintln!`, `dbg!`, and `console.log` are forbidden in production source files and audited in CI (`security-and-logging-audit`).
