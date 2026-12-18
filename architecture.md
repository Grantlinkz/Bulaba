# System Architecture — Bulaba (`profile-gated-assistant`)

Bulaba is a **Rust Modular Monolith** structured around **Hexagonal Architecture (Ports & Adapters)** and **Tauri v2**, enforcing strict compile-time isolation between **Build Target A** (`profile-a-auto-capable`) and **Build Target B** (read-only companion).

For the full blueprint and Win32 / macOS v2 extension details, see [docs/architecture-blueprint.md](docs/architecture-blueprint.md) and [.ai/architecture.md](.ai/architecture.md).

---

## 1. Hexagonal 4-Layer Architecture

```mermaid
flowchart LR
    subgraph L1["Layer 1: Tauri v2 Hosts & IPC"]
        A["build-target-a<br/>(profile-a-auto-capable)"]
        B["build-target-b<br/>(Read-Only Companion)"]
    end

    subgraph L2["Layer 2: Pure Core Domain (crates/core-domain)"]
        FSM["SessionFsm<br/>Idle -> Capturing -> Inferring<br/>-> Presenting.Manual | Auto<br/>-> Containment.Aborting"]
        BUF["Bounded Media Buffers<br/>4-Frame Video Ring + 10s Audio FIFO<br/>(AudioGapMarker, ±250ms Aligner)"]
        POL["ExecutionPolicyGate<br/>15-25 char chunking, TokenVerifier"]
    end

    subgraph L3["Layer 3: Domain Ports"]
        SP["ScreenPort / AudioPort"]
        IP["InferencePort"]
        INP["InputPort<br/>(cfg profile-a-auto-capable ONLY)"]
    end

    subgraph L4["Layer 4: Adapters & AI Router"]
        WIN["adapters-windows<br/>DXGI, WASAPI, Overlay, UIA/SendInput"]
        TAP["adapters-hardware-tap<br/>USB 3.0 UVC/UAC + EDID Status"]
        AIR["ai-router<br/>Local (127.0.0.1) & Opt-In Cloud<br/>deny_unknown_fields + Delimiters"]
    end

    A --> FSM
    B --> FSM
    FSM --> BUF
    FSM --> POL
    FSM --> SP
    FSM --> IP
    POL -. "Target A Only" .-> INP
    SP --> WIN
    SP --> TAP
    IP --> AIR
    INP -. "Target A Only" .-> WIN
```

---

## 2. Five Production Backend Layers

1. **API, Routing & IPC Boundary (`crates/ai-router`, Tauri v2 IPC, `InferencePort`)**
   - `build-target-a` and `build-target-b` load `.env` / 12-Factor environment config via `ai_router::env` before initializing structured logging and `AppState`.
   - All AI responses are validated fail-closed (`#[serde(deny_unknown_fields)]` / OpenAPI 3.1 `additionalProperties: false` in `api/openapi/openapi.yaml`).
2. **Ephemeral State & Bounded Media Buffers (`crates/core-domain/src/buffers`)**
   - Raw video frames and audio samples stay strictly in volatile RAM and are purged on consent revocation, session end, or `panic_abort`.
   - **4-frame drop-oldest video ring** and **10-second 16 kHz mono PCM audio FIFO** with explicit `AudioGapMarker` on overflow so VAD resets cleanly without blocking producers.
3. **Concurrency, Monotonic Clocks & Domain Governance (`crates/core-domain/src/{fsm,clock,policy,router}`)**
   - Deterministic `SessionFsm`: `Idle -> Capturing -> Inferring -> [Presenting.Manual | Presenting.Auto] -> [Containment.Aborting -> Presenting.Manual | Idle]`.
   - `MonotonicClock` keeps A/V alignment within `±250 ms`.
   - `ExecutionPolicyGate` + `StatefulBatchDispatcher` enforce target `HWND` allowlists, `15–25` character batching, and `< 50 ms` containment abort.
4. **Security, Identity & Compile-Time Isolation (`crates/adapters-windows`, `crates/adapters-hardware-tap`, `crates/ai-router/src/security`)**
   - `Presenting.Auto` (Target A only) requires UI toggle + OS input permission (`preflight_os_input_ready`) + backend-signed HMAC-SHA256 `CapabilityTokenClaims` + per-chunk foreground `HWND` verification.
   - Cloud API keys and `capability_signing_key` reside exclusively in Windows Credential Manager / OS Keychain.
   - Untrusted OCR and audio transcripts are wrapped in prompt-injection delimiters (`<<<BULABA_UNTRUSTED_OCR_START/END>>>`, `<<<BULABA_UNTRUSTED_TRANSCRIPT_START/END>>>`) and PII-redacted before cloud egress.
5. **Observability, Health & Graceful Degradation (`tracing` JSON, `api/openapi/openapi.yaml`)**
   - Structured JSON logs (`RUST_LOG`) with `session_id` / `trace_id` correlation and zero unredacted secrets/PII.
   - Any `HWND` mismatch, invalid token, malformed AI JSON, or `Ctrl+Shift+Escape` panic hotkey reverts to `Presenting.Manual` in `< 50 ms`.

---

## 3. Compile-Time Target Isolation

| Boundary | `build-target-a` | `build-target-b` |
| :--- | :--- | :--- |
| Cargo feature `profile-a-auto-capable` | Enabled | **Omitted** |
| `core_domain::ports::InputPort` | Compiled in | **Compiled out** |
| OS Driver Crate | `adapters-windows` | `adapters-hardware-tap` |
| UI Package | `ui/target-a-overlay` | `ui/target-b-companion` (no auto-execution UI) |
| Symbol Gate (`scripts/verify-binary-symbols.sh`) | N/A | Fails if `SendInput`, `keybd_event`, `mouse_event`, `SetWindowsHookEx`, `CGEventPost`, or `uinput` appear |

---

## 4. Crate & Frontend Dependency Map

- **`crates/core-domain`**: 100% OS- and hardware-agnostic (`no tauri`, `no reqwest`, `no windows`). Owns `SessionFsm`, `VideoRingBuffer`, `AudioFifoBuffer`, `MonotonicClock`, `ExecutionPolicyGate`, `PromptRouter`, and port traits.
- **`crates/ai-router`**: Implements `InferencePort` over OpenAI-compatible HTTP/SSE (`/healthz`, `/ready`, `/v1/chat/completions`, `/v1/audio/transcriptions`), loopback validation for Local Mode, HTTPS validation for Cloud Mode, `.env` / env config loading, and fail-closed schema parsing.
- **`crates/adapters-windows`**: Target A only. Win32 non-activating overlay (`WS_EX_NOACTIVATE`, `WM_NCHITTEST` / `GetCursorPos`, advisory `WDA_EXCLUDEFROMCAPTURE`), DXGI + WASAPI loopback capture, `GetDpiForMonitor` + UIA coordinate mapping (`< 3 px`), `WindowsInputAdapter`, and `WindowsCredentialProvider`.
- **`crates/adapters-hardware-tap`**: Target B only. USB 3.0 UVC/UAC capture (`HardwareTapScreenAdapter`, `HardwareTapAudioAdapter`), HDCP black-frame detection, and `HardwareCredentialProvider`.
- **`ui/`**: TypeScript strict-mode frontends (`ui/shared`, `ui/target-a-overlay`, `ui/target-b-companion`) bundled with `esbuild` into `ui/dist/`.
