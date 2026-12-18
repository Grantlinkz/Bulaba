# Phase 2 Implementation Plan: AI Router + Win32 Overlay Spike

## 1. Goal & Scope
Implement **Phase 2 (Week 2)** of the Bulaba (`profile-gated-assistant`) roadmap from `.ai/progress-tracker.md` and `tasks/Bulaba Implementation Plan.pdf`:

1. **Unified AI Router (`crates/ai-router`)**:
   - Implement `InferencePort` (from `crates/core-domain`) behind an OpenAI-compatible router, plus an async streaming & STT API (and document any new STT/streaming surface in `.ai/doc-api.md`):
     - **Sync/Async Bridge & Cancellation**: Bridge async `reqwest` into sync `InferencePort::infer` safely (without nested-runtime panics when invoked from Tauri async commands) and support in-flight request cancellation on `panic_abort`.
     - **Local Mode (default)**: localhost-bound (`127.0.0.1` / `::1` / `localhost` enforced—reject non-loopback URLs to prevent accidental egress) Ollama / LM Studio `/v1/chat/completions` + local STT `/v1/audio/transcriptions` with optional bearer token auth.
     - **Cloud Mode (explicit-consent opt-in)**: streaming Cloud STT + multimodal LLM clients (OpenAI-compatible / Deepgram / Gemini / Claude adapters) gated by explicit consent (`DomainError::CloudConsentRequired`) and OS Keychain / `CredentialProvider` trait (never hardcoded or logged).
     - **Consented Idempotent Failover, Pooling & Health**: `/healthz`, `/ready`, `Idempotency-Key`, and `X-Request-Id` propagation aligned with `api/openapi/openapi.yaml`; shared `reqwest::Client` connection pool, connect/request timeouts aligned with `< 1.2 s` (Cloud) / `< 2.5 s` (Local) p95 budgets, and 429/rate-limit backpressure. Never silently fail over from `Local` to `Cloud` without explicit user consent.
   - **Security & Fail-Closed Contract (`src/contract/`, `src/security/`)**:
     - Reconcile `api/openapi/openapi.yaml` (`ChatCompletionRequest` multimodal content + `ResponseFormat.json_schema`, OpenAI-compatible `choices[].message.content` parsed into `AssistantSuggestion`, and SSE `stream: true`) and enforce strict `#[serde(deny_unknown_fields)]` parsing into `core_domain::ports::AssistantSuggestion` + `.validate()`, failing closed (`DomainError::SchemaValidation` / `AbortReason::SchemaFail`) on any malformed JSON, unknown field, `NaN`/out-of-range coordinate, or disabled `auto_action`.
     - Prompt-injection delimiter wrapping around untrusted `ocr_context` and `transcript_segment` inputs.
     - PII/secret redactor and token cap enforcement before cloud egress and before structured JSON logging.
   - **Contract & Fault-Injection Tests (`tests/`)**:
     - Lightweight in-process OpenAI-compatible mock HTTP server (no heavy Whisper/LLM weights in CI).
     - Contract tests for `/healthz`, `/ready`, `/v1/chat/completions` (streaming & non-streaming), `/v1/audio/transcriptions`, loopback-only Local Mode enforcement, no-silent-Local-to-Cloud failover, malformed/unknown-field fail-closed handling, prompt-injection delimiter containment, and PII redaction.

2. **Win32 + WebView2 Focus/Transparency Overlay Spike (`crates/adapters-windows` spike)**:
   - Implement the minimal Win32 + WebView2 overlay window spike in `crates/adapters-windows/src/overlay/` (linked ONLY by Target A, never by `core-domain` or `build-target-b`):
     - `WS_EX_NOACTIVATE` + `HWND_TOPMOST` + `WM_MOUSEACTIVATE` (`MA_NOACTIVATE`) non-focus-stealing host window embedding a transparent WebView2 surface (`wry` / `webview2-com` or WebView2 child HWND handling).
     - `WM_NCHITTEST` / `GetCursorPos` dynamic `WS_EX_TRANSPARENT` toggling (`SetWindowLongPtrW`) across host and WebView2 child HWNDs (`Chrome_WidgetWin_*`) so clicks over non-control regions pass through cross-process to Chrome.
     - Advisory `WDA_EXCLUDEFROMCAPTURE` flag application.
   - **Verification**:
     - Unit/mocked state-machine tests for hit-test region toggling (`#[cfg(test)]` without requiring a live display in CI).
     - `#[ignore]` hardware/desktop integration harness (plus documented local runbook command `cargo test -p adapters-windows -- --ignored` and minimal browser telemetry check) validating zero Chrome `document.hidden`, `visibilitychange`, or `window.onblur` events across standard and F11 fullscreen Chrome.

---

## 2. Files to Create / Modify
- `Cargo.toml` — Add `"crates/ai-router"` and `"crates/adapters-windows"` to workspace `members` (keeping `core-domain` 100% OS- and network-agnostic).
- `crates/ai-router/Cargo.toml` — Features: `default = []`, `profile-a-auto-capable = ["core-domain/profile-a-auto-capable"]` (off by default so `build-target-b` can link `ai-router` safely). Dependencies: `core-domain`, `serde`, `serde_json`, `thiserror`, `tracing`, `tokio`, `reqwest` (rustls), `bytes`, `futures-util`; `axum` / `tokio-test` in `[dev-dependencies]` for mock OpenAI-compatible server tests.
- `crates/ai-router/src/lib.rs` — Public router struct implementing `core_domain::ports::InferencePort` (safe sync/async bridge + cancellation), async streaming/STT API, config (loopback guard, timeouts, pool), health/readiness types, and `CredentialProvider` trait.
- `crates/ai-router/src/contract/mod.rs` — Strict OpenAI-compatible request/response DTOs (`deny_unknown_fields`), fail-closed `AssistantSuggestion` parser, and `ErrorResponse` mapping.
- `crates/ai-router/src/security/mod.rs` — Prompt-injection delimiter wrapper, PII/secret redactor, loopback URL validator, and token-cap enforcer.
- `crates/ai-router/src/local/mod.rs` — Localhost (`127.0.0.1` / `::1` / `localhost`) Ollama/LM Studio & local STT HTTP client.
- `crates/ai-router/src/cloud/mod.rs` — Explicit-consent Cloud Mode streaming STT & multimodal LLM client with OS Keychain/credential lookup and rate-limit/429 handling.
- `crates/ai-router/tests/contract_mock_server.rs` — Mock OpenAI-compatible server contract tests & fail-closed schema/prompt-injection/PII/consented-failover tests.
- `crates/adapters-windows/Cargo.toml` — Windows-only (`windows`, plus WebView2/`wry` or `webview2-com`) overlay spike crate; never linked by `core-domain` or future `build-target-b`.
- `crates/adapters-windows/src/lib.rs` & `crates/adapters-windows/src/overlay/mod.rs` — `WS_EX_NOACTIVATE`, `HWND_TOPMOST`, `WM_MOUSEACTIVATE`, WebView2 child HWND `WS_EX_TRANSPARENT` / `WM_NCHITTEST` / `GetCursorPos` hit-test region logic, and `WDA_EXCLUDEFROMCAPTURE` spike (with `#[ignore]` live Chrome focus-loss harness).
- `.ai/doc-api.md` & `api/openapi/openapi.yaml` — Reconcile OpenAI-compatible `ChatCompletionRequest`/`ChatCompletionChoice` schemas (multimodal content, `json_schema`, SSE streaming) and sync any new STT/streaming/health/readiness contracts.
- `.ai/progress-tracker.md` — Verify Phase 1 `core-domain` tests pass, then mark Phase 1 `Completed` and update Phase 2 status.

---

## 3. Compile-Time & Containment Invariants
1. **Core Domain Purity**: `crates/core-domain` remains 100% pure Rust with zero `tokio`, `reqwest`, or `windows` dependencies.
2. **Compile-Time Isolation**: `crates/adapters-windows` is strictly isolated from `core-domain` and future `build-target-b`; `crates/ai-router` keeps `profile-a-auto-capable` disabled by default.
3. **Fail-Closed AI Parsing & Consented Egress**: Any unknown JSON field, missing required field, `NaN`/out-of-bounds `[0.0, 1.0]` coordinate, or `auto_action` without `profile-a-auto-capable` returns `DomainError::SchemaValidation` / `AutoCapabilityDisabled` so the FSM reverts to `Presenting.Manual`. Local Mode never silently fails over to Cloud Mode or non-loopback hosts.
4. **Secured Logging & CI Hygiene**: Zero `println!`, `eprintln!`, `dbg!`; all `tracing` logs are structured JSON with `Authorization`, API keys, tokens, and raw transcript/OCR PII redacted. Use CI-safe log field names (e.g., `credential_configured`, `redacted_field`) so `.github/workflows/ci.yml`'s `security-and-logging-audit` regex does not flag `api_key =`, `authorization =`, `capability_token =`, `secret_key =`, `password =`, or `raw_transcript =`.

---

## 4. Verification & Commit Plan
1. **Formatting & Linting**: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
2. **Tests**:
   - `cargo test --workspace` (runs `core-domain` + `ai-router` mock-server contract tests + `adapters-windows` unit tests; physical/live-desktop tests gated with `#[ignore]`).
   - `cargo test -p core-domain --features profile-a-auto-capable` and `cargo test -p ai-router --features profile-a-auto-capable`.
3. **OpenAPI 3.1 & Logging Audit**: Validate `api/openapi/openapi.yaml` (`pyyaml`) and run the CI `security-and-logging-audit` regex check across `crates/`.
4. **Git Commits** (minimum 2 conventional commits):
   - `feat(ai-router): implement OpenAI-compatible router, prompt-injection delimiters, PII redactor, and fail-closed validator`
   - `tests(ai-router): add mock-server contract tests and fail-closed schema validation suite`
   - `feat(adapters-windows): add Win32 WS_EX_NOACTIVATE and WM_NCHITTEST click-through overlay spike`
   - `docs: mark Phase 1 complete and update Phase 2 Doc API and progress tracker`
