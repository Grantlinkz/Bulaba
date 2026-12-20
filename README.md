# Bulaba (`profile-gated-assistant`)

Bulaba is a **remote-only, disclosed decision-support and accessibility/workflow assistant** built as a Rust Modular Monolith with **Hexagonal Architecture (Ports & Adapters)** and **Tauri v2**.

It boots fail-closed into **`Presenting.Manual`** and **Local Mode (`127.0.0.1`)** across all environments, while isolating opt-in, preflight-validated automated execution (**`Presenting.Auto`**) strictly to **Build Target A (Windows 10/11 Same-OS Overlay)**. **Build Target B (Read-Only Hardware Tap Companion)** compiles out `InputPort` and all auto-execution UI at compile time.

---

## Dual Build Targets

| Target | Role | Platform / Ingestion | Input Capability |
| :--- | :--- | :--- | :--- |
| **`build-target-a`** | Windows Same-OS Overlay | Windows 10 (2004+) / Windows 11 (`WS_EX_NOACTIVATE`, `HWND_TOPMOST`, `WM_NCHITTEST` / `GetCursorPos` click-through, advisory `WDA_EXCLUDEFROMCAPTURE`, DXGI + WASAPI loopback) | `Presenting.Manual` (default) + opt-in `Presenting.Auto` gated by UI toggle, OS permissions, signed HMAC-SHA256 capability token, and per-chunk foreground `HWND` verification |
| **`build-target-b`** | Read-Only Hardware Tap Companion | Secondary device ingesting unencrypted HDMI via EDID-managing 1-to-2 splitter + USB 3.0 UVC/UAC capture card | **Zero** — `InputPort` and auto-execution UI are compiled out (`scripts/verify-binary-symbols.sh` CI gate); Cloud Mode TLS/HTTP permitted |

---

## Key Engineering & Security Guarantees

- **Compile-Time Isolation**: `build-target-b` omits `profile-a-auto-capable` and never links `adapters-windows` or `InputPort`. Verified via [`scripts/verify-binary-symbols.sh`](scripts/verify-binary-symbols.sh).
- **Fail-Closed Containment (`< 50 ms`)**: `Ctrl+Shift+Escape`, foreground `HWND` mismatch between `15–25` character chunks, invalid capability token, or malformed AI JSON immediately purges ephemeral buffers, cancels in-flight inference, and reverts to `Presenting.Manual`.
- **Deterministic Media & A/V Sync**: 4-frame drop-oldest video ring + 10-second 16 kHz PCM audio FIFO with `AudioGapMarker` kept in volatile RAM only, aligned within `±250 ms` on a monotonic clock.
- **OpenAI-Compatible AI Router (`crates/ai-router`)**: Supports localhost-bound Ollama / LM Studio + local STT (`127.0.0.1` / `::1` / `localhost` enforced) and explicit-consent Cloud Mode (`OpenAI-compatible`, `Deepgram`, `Gemini`, `Claude`) with prompt-injection delimiters, PII redaction, and `#[serde(deny_unknown_fields)]` validation.
- **Secrets in OS Keychain**: Cloud API keys and `capability_signing_key` live exclusively in Windows Credential Manager / OS Keychain—never in `.env` or logs.

---

## Repository Layout

```text
.
├── .env.example                  # 12-Factor non-secret environment configuration template
├── Cargo.toml                    # Rust workspace manifest
├── api/openapi/openapi.yaml      # OpenAPI 3.1 contract for AI Router & schemas
├── crates/
│   ├── core-domain/              # Pure OS/hardware-agnostic FSM, buffers, clock, policy, ports
│   ├── ai-router/                # Local/Cloud OpenAI-compatible router, .env loader, security
│   ├── adapters-windows/         # Target A Win32 overlay, DXGI/WASAPI capture, UIA/SendInput
│   ├── adapters-hardware-tap/    # Target B UVC/UAC capture & OS credential provider
│   ├── build-target-a/           # Tauri v2 host for Target A (profile-a-auto-capable)
│   └── build-target-b/           # Tauri v2 host for Target B (read-only companion)
├── ui/                           # TypeScript frontend (shared, target-a-overlay, target-b-companion)
├── scripts/
│   ├── run-benchmarks.sh         # Isolated crate test & benchmark runner
│   └── verify-binary-symbols.sh  # Target B symbol audit gate
├── docs/                         # Requirements, architecture blueprint, trade-offs, benchmarks, threat model
└── .ai/                          # Authoritative specs, Doc API contract, security & workflow rules
```

---

## Configuration (`.env`)

Copy `.env.example` to `.env` to override non-secret runtime settings (process environment variables already set in your shell take precedence):

```bash
cp .env.example .env
```

Important variables include:
- `RUST_LOG` (default `info`)
- `BULABA_LOCAL_BASE_URL`, `BULABA_LOCAL_CHAT_MODEL`, `BULABA_LOCAL_STT_MODEL`, `BULABA_LOCAL_REQUEST_TIMEOUT_MS`
- `BULABA_CLOUD_ENABLED` (`false` by default; `cloud_consent_confirmed` always boots `false`), `BULABA_CLOUD_PROVIDER`, `BULABA_CLOUD_BASE_URL`, `BULABA_CLOUD_CHAT_MODEL`, `BULABA_CLOUD_CREDENTIAL_KEY`
- `BULABA_MAX_OCR_CHARS`, `BULABA_MAX_TRANSCRIPT_CHARS`, `BULABA_REDACT_PII_ON_CLOUD_EGRESS`
- `BULABA_CAPABILITY_TTL_MS` (Target A only)

> [!IMPORTANT]
> Never store Cloud API keys or `capability_signing_key` in `.env`. Provision them in Windows Credential Manager / OS Keychain under `BULABA_CREDENTIAL_PREFIX` (default `Bulaba/`).
>
> **Credential Encoding & Migration:** `adapters-windows` decodes Windows Credential Manager `CredentialBlob` values as UTF-16LE by default (matching the Windows Credential Manager UI). Programmatic UTF-8 blobs must carry an explicit `utf8:` prefix (or UTF-8 BOM `0xEF 0xBB 0xBF`). Before upgrading from older builds that accepted unmarked UTF-8 blobs, reprovision any existing unmarked UTF-8 entries in Windows Credential Manager as UTF-16LE or prefix them with `utf8:`.

---

## Development & Verification

### UI Frontend (`ui/`)

```bash
npm --prefix ui run lint
npm --prefix ui run typecheck
npm --prefix ui test
npm --prefix ui run build
```

### Rust Workspace & Isolated Target Suites

Run the isolated crate test and benchmark suites (mirrors CI feature-isolation):

```bash
./scripts/run-benchmarks.sh
```

Or run formatting, linting, and per-crate checks directly:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p core-domain
cargo test -p ai-router
cargo test -p adapters-windows
cargo test -p build-target-a
cargo test -p adapters-hardware-tap
cargo test -p build-target-b
```

To verify Target B compile-time isolation on a built binary:

```bash
cargo build -p build-target-b --release
./scripts/verify-binary-symbols.sh target/release/build-target-b.exe
```

---

## Documentation

- [Architecture Overview](architecture.md) & [Detailed Blueprint](docs/architecture-blueprint.md)
- [Requirements](docs/requirements.md) | [Trade-Offs](docs/trade-offs.md) | [Benchmarks](docs/benchmarks.md) | [Threat Model & Privacy](docs/threat-model-privacy.md)
- [Authoritative Doc API & IPC Contracts](.ai/doc-api.md) | [OpenAPI 3.1 Spec](api/openapi/openapi.yaml) | [UI Context & Design Tokens](.ai/ui-context.md)
