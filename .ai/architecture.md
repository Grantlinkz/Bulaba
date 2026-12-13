# System Architecture - Bulaba (`profile-gated-assistant`)

## 1. Hexagonal 4-Layer Blueprint & Production Backend Alignment

Bulaba is structured as a **Rust Modular Monolith using Hexagonal Architecture (Ports & Adapters)**, aligned with the 5 architectural layers from `Production Grade Backend Concepts.pdf`:

1. **Layer 1 — API, Routing & IPC Boundary (`ai-router`, Tauri IPC, `InferencePort`)**:
   - **Entry Points & Contracts**: Tauri v2 hosts (`build-target-a`, `build-target-b`) bootstrap the runtime, load 12-Factor environment/config, and initialize the `core-domain` FSM and `ai-router`.
   - **Input Validation & Sanitization**: Strict JSON schema validation (`fail-closed` serde/JSON Schema validator) on all AI Router responses and Tauri IPC payloads before they reach `core-domain`.
   - **Rate Limiting & Idempotency**: Local token-cap / request-throttling in `ai-router` and idempotent failover between Local Mode (`127.0.0.1` Ollama/LM Studio + local STT) and explicit-consent Cloud Mode (Deepgram/OpenAI Realtime STT + Gemini/GPT-4o/Claude).
2. **Layer 2 — Ephemeral State & Bounded Media Buffers (`core-domain/src/buffers`)**:
   - **Zero Persistent A/V Storage**: Raw video frames and audio samples stay strictly in ephemeral volatile memory—never written to disk.
   - **4-Frame Drop-Oldest Video Ring**: Non-blocking ring buffer that drops the oldest frame under backpressure.
   - **10-Second 16 kHz Audio FIFO + `AudioGapMarker`**: Emits an explicit `AudioGapMarker` on overflow to cleanly reset VAD without corrupting transcript alignment.
3. **Layer 3 — Concurrency, Monotonic Clocks & Domain Governance (`core-domain/src/{fsm,clock,policy,router}`)**:
   - **Deterministic FSM**: `Idle -> Capturing -> Inferring -> [Presenting.Manual | Presenting.Auto] -> [Containment.Aborting -> Presenting.Manual | Idle]` (`Containment.Aborting` reverts to `Presenting.Manual` on Auto containment abort to preserve manual cards, or `Idle` on session dismiss/fatal reset).
   - **Monotonic A/V Aligner**: Per-process monotonic clock trait keeping audio-to-video alignment within `±250 ms`.
   - **Execution Policy Gate**: Enforces non-destructive target allowlists, 15–25 character batch chunking, capability-token verification, and `< 50 ms` panic abort (`Containment.Aborting -> Presenting.Manual`).
   - **Singleton Lifecycle**: Coordinated single-instance lifecycle for the structured logger, monotonic clock, and HTTP connection pool.
4. **Layer 4 — Security, Identity & Compile-Time Isolation (`adapters-windows`, `adapters-hardware-tap`, `ai-router/src/security`)**:
   - **AuthN / AuthZ**: `Presenting.Auto` gated by OS input permissions, target `HWND` allowlist, and a time-bounded, session-scoped signed capability token.
   - **Secrets Management**: Cloud API keys stored exclusively in Windows Credential Manager / OS Keychain (never in source control, config files, or logs).
   - **Prompt-Injection & PII Defense**: Delimiter isolation around untrusted OCR/audio transcripts and PII redaction before cloud egress or logging.
5. **Layer 5 — Observability, Health & Graceful Degradation (`tracing`, `api/openapi/openapi.yaml`)**:
   - **Structured JSON Logging**: Machine-parseable JSON logs with correlated `session_id` / `trace_id` and strict secret/PII redaction.
   - **Metrics & Probes**: Latency histograms (`p50`/`p95` capture-to-present, panic-abort `< 50 ms`), DPI targeting error (`< 3 px`), buffer overflow counters, and local health/readiness state for AI providers and capture adapters.
   - **Graceful Degradation**: Fail-closed reversion to `Presenting.Manual` on any error, `HWND` mismatch, or malformed AI response.

---

## 2. Repository & Cargo Workspace Structure

```text
profile-gated-assistant/
├── Cargo.toml                      # Workspace manifest & compile-time feature profiles
├── api/
│   └── openapi/
│       └── openapi.yaml            # OpenAPI 3.1 contract for AI Router HTTP endpoints & shared JSON schemas
├── prompt/                         # Phase/feature implementation plans written before substantial code changes
├── docs/
│   ├── requirements.md             # One-page scope, consent boundaries, EDID splitter spec & v1 cuts
│   ├── architecture-blueprint.md   # Hexagonal 4-layer diagrams + macOS v2 extension spec
│   ├── trade-offs.md               # Build isolation, containment, risk-first schedule & UIA vs zoom
│   ├── benchmarks.md               # DPI (<3 px), pre-buffered streaming p95 latency & <50 ms abort
│   └── threat-model-privacy.md     # Recording consent, ephemeral memory & prompt-injection rules
├── crates/
│   ├── core-domain/                # 100% OS- & hardware-agnostic pure Rust crate
│   │   ├── src/
│   │   │   ├── fsm/                # Deterministic FSM & Presenting.Manual/Auto guards
│   │   │   ├── buffers/            # 4-frame drop-oldest video ring & 10s audio FIFO + AudioGapMarker
│   │   │   ├── clock/              # Monotonic clock trait & ±250 ms A/V aligner
│   │   │   ├── policy/             # Execution Policy Gate, allowlists, 15-25 char chunking & abort
│   │   │   ├── router/             # Modality-aware prompt router & persona filters
│   │   │   └── ports/              # ScreenPort, AudioPort, InferencePort & feature-gated InputPort
│   │   └── tests/                  # Deterministic property tests & in-memory fake-port suites
│   ├── ai-router/                  # OpenAI-compatible inference & streaming STT router
│   │   ├── src/
│   │   │   ├── contract/           # Strict JSON schemas & fail-closed validator
│   │   │   ├── security/           # Prompt-injection delimiters, PII redactor & token caps
│   │   │   ├── local/              # Localhost Ollama/LM Studio & local STT client
│   │   │   └── cloud/              # Streaming Cloud STT & multimodal LLM clients
│   │   └── tests/                  # Mock-server contract tests & fail-closed schema tests
│   ├── adapters-windows/           # Windows 10/11 Profile A drivers (linked ONLY by build-target-a)
│   │   └── src/
│   │       ├── capture/            # DXGI compositor grab & WASAPI loopback audio driver
│   │       ├── overlay/            # WS_EX_NOACTIVATE, WM_NCHITTEST / GetCursorPos hit-test loop
│   │       └── input/              # GetDpiForMonitor + UIA mapper, HWND preflight, jitter & hooks
│   ├── adapters-hardware-tap/      # Profile B read-only drivers (linked ONLY by build-target-b)
│   │   └── src/
│   │       └── uvc_uac/            # USB UVC video frame reader & UAC audio stream reader
│   ├── build-target-a/             # Binary Crate A: Windows Same-OS Overlay (Tauri v2 host)
│   │   ├── Cargo.toml              # Enables `profile-a-auto-capable`; links adapters-windows
│   │   └── src/                    # IPC bridge, capability token verifier & WH_KEYBOARD_LL listener
│   └── build-target-b/             # Binary Crate B: Read-Only Companion (Tauri v2 host)
│       ├── Cargo.toml              # Compiles out InputPort; links adapters-hardware-tap
│       └── src/                    # Read-only IPC bridge (zero OS input dependencies)
├── ui/
│   ├── shared/                     # Shared talking-point cards, code blocks & Local/Cloud switcher
│   ├── target-a-overlay/           # Transparent click-through overlay UI + gated Auto toggle
│   └── target-b-companion/         # Fullscreen companion dashboard (auto-execution UI omitted)
└── scripts/
    ├── verify-binary-symbols.sh    # CI check: zero input symbols in Target B (allows TLS/HTTP)
    └── run-benchmarks.sh           # Automated DPI, HWND-abort & streaming latency runner
```

---

## 3. Compile-Time Isolation & macOS v2 Extension Point

- **Target A (`build-target-a`)** enables Cargo feature `profile-a-auto-capable`, which compiles `InputPort` and links `adapters-windows`.
- **Target B (`build-target-b`)** omits `profile-a-auto-capable`, compiles out `InputPort` entirely, and links `adapters-hardware-tap`.
- **macOS v2 Extension Spec**: Deferred from v1; future `adapters-macos` will implement `ScreenPort`/`AudioPort` via `NSWindow.sharingType` and BlackHole virtual audio routing without altering `core-domain`.
