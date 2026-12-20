# Documented APIs & Contracts - Bulaba (`profile-gated-assistant`)

This document is the authoritative specification for all OpenAPI 3.1 AI Router / diagnostic HTTP contracts, fail-closed JSON schemas, `core-domain` port traits, and Tauri v2 IPC commands/events.

> [!IMPORTANT]
> **Continuous Doc API & OpenAPI 3.1 Updates**: [`.ai/doc-api.md`](doc-api.md) MUST be updated on **every code change or addition**, regardless of how small the modification is, whenever any HTTP endpoint, AI Router schema, Tauri IPC command/event, `core-domain` port trait, or metric changes. `api/openapi/openapi.yaml` (OpenAPI 3.1) MUST be kept in sync whenever any HTTP endpoint or shared JSON schema changes.

---

## 1. OpenAPI 3.1 Specification (`api/openapi/openapi.yaml`)

The `ai-router` crate wraps localhost-bound offline models (`127.0.0.1` Ollama / LM Studio + local STT) and explicit-consent Cloud Mode providers (Deepgram / OpenAI Realtime STT + Gemini / GPT-4o / Claude) behind an **OpenAI-compatible `InferencePort`** and local diagnostic/health contract.

### Operational & AI Router Endpoints (OpenAPI 3.1)

| Method | Endpoint | Purpose | Mode / Scope |
| :--- | :--- | :--- | :--- |
| `GET` | `/healthz` | Liveness check for local AI Router / mock server | Local / Test |
| `GET` | `/ready` | Readiness check (verifies active Local/Cloud provider reachability & OS Keychain credential status) | Local / Test |
| `POST` | `/v1/chat/completions` | OpenAI-compatible multimodal inference endpoint (`text` + `image_url`, `ResponseFormat.json_schema`, `choices[].message.content` parsed fail-closed into `AssistantSuggestion`, and SSE `stream: true` chunks) | Local (`127.0.0.1`) & Cloud (Opt-In: OpenAI, Anthropic, etc.) |
| `POST` | `/v1beta/openai/chat/completions` | Gemini OpenAI-compatible multimodal chat completions endpoint (used when `CloudProviderKind::Gemini` is configured with a root `base_url`; if `base_url` already ends with `/v1beta/openai`, `/chat/completions` is appended directly) | Cloud (Opt-In: Gemini) |
| `POST` | `/v1/audio/transcriptions` | OpenAI-compatible STT transcription endpoint for 16 kHz PCM audio segments | Local (`127.0.0.1`) & Cloud (Opt-In) |

### `ai-router` Rust Surface (`crates/ai-router`)
- `AiRouter`: Implements `core_domain::ports::InferencePort` (panic-free sync/async bridge + `cancel_in_flight()` for `panic_abort`) and exposes async `healthz()`, `ready(mode)`, `infer_async(request)`, and `transcribe_audio(mode, pcm_bytes, language, idempotency_key, request_id)`.
- `env` (`crates/ai-router/src/env.rs`): 12-Factor `.env` loader (`load_dotenv()`, `load_dotenv_from_path()`) and typed env readers (`env_string`, `env_bool`, `env_positive_u64`, `env_positive_usize`); process env vars always take precedence over `.env`, and `.env` values are never logged.
- `AiRouterConfig::from_env()`, `LocalProviderConfig::from_env()`, `CloudProviderConfig::from_env()`, `SecurityPolicy::from_env()`: Load non-secret runtime settings from `.env` / environment variables (documented in `.env.example`), keeping `cloud_consent_confirmed` fail-closed `false` at boot.
- `CredentialProvider`: Trait abstracting OS Keychain / Windows Credential Manager secret lookup (`get_secret(key)`).
- **Security & Containment**: Loopback-only enforcement (`127.0.0.1`, `::1`, `localhost`) in Local Mode, `DomainError::CloudConsentRequired` gate and PII/secret redaction in Cloud Mode, prompt-injection delimiters (`<<<BULABA_UNTRUSTED_OCR_START/END>>>`, `<<<BULABA_UNTRUSTED_TRANSCRIPT_START/END>>>`), and no silent Local-to-Cloud failover without explicit `cloud_consent_confirmed`.

---

## 2. Fail-Closed AI Router & Domain Schema Contracts

All AI responses parsed by `ai-router/src/contract/` use strict schema validation (`deny_unknown_fields` in Serde / `additionalProperties: false` in OpenAPI 3.1). Any malformed JSON, unknown field, or out-of-bounds coordinate triggers **fail-closed reversion to `Presenting.Manual`**.

`AssistantSuggestion` and `ProposedAction` are owned by `crates/core-domain` (pure Rust + `serde` with `#[serde(deny_unknown_fields)]`) so `InferencePort` operates on domain types without OS/network dependencies.

### `AssistantSuggestion` (Strict JSON Output from `ai-router`)
- `suggestion_id` (`string`, UUID/ULID): Unique suggestion identifier for idempotency and audit correlation.
- `mode` (`"manual_card" | "auto_action"`): Requested presentation mode (Target B rejects or ignores `"auto_action"` at compile time; Target A requires `Presenting.Auto` + capability token).
- `talking_points` (`array<string>`): Concise spoken/visual bullet points for the operator.
- `proposed_action` (`ProposedAction | null`): Optional automated action (`RequestClick` / `RequestType`), strictly validated by `ExecutionPolicyGate`.
- `confidence` (`number`, `0.0..=1.0`): Model confidence score.
- `trace_id` (`string`): Correlated trace identifier.

### `ProposedAction`
- `action_type` (`"click" | "type_text"`): Domain-level intent (`RequestClick` / `RequestType`) with zero OS mechanics.
- `target_hint` (`string`): Semantic UIA/label hint for adapter preflight verification.
- `normalized_coords` (`{ x: number, y: number } | null`): Normalized `[0.0, 1.0]` coordinates mapped by `adapters-windows` (`GetDpiForMonitor` + UIA + preflight `HWND` hit-test).
- `text_payload` (`string | null`): Text to inject in `15–25` character batches after per-chunk foreground `HWND` verification.

### `CapabilityTokenClaims` (`Target A Only`, signed HMAC-SHA256 / Ed25519)
- `session_id` (`string`, UUID/ULID): Current session identifier.
- `issued_at_ms` (`u64`): Monotonic/epoch issuance timestamp.
- `expires_at_ms` (`u64`): Short-lived expiration timestamp (time-bounded).
- `hwnd_allowlist` (`array<u64>`): Authorized target `HWND` handles for `Presenting.Auto`.
- `nonce` (`string`): Single-session anti-replay nonce.

---

## 3. Core Domain Port Traits (`crates/core-domain/src/ports/`)

`core-domain` port traits are pure Rust (no `tokio::net`, `reqwest`, or OS handles); adapters bridge async I/O and hardware/OS APIs.

| Port Trait | Availability | Responsibility |
| :--- | :--- | :--- |
| `TokenVerifier` | Target A & Target B | `fn verify(&self, raw_token: &str, now_ms: u64) -> Result<CapabilityTokenClaims, DomainError>` — Verifies signed capability tokens without exposing signing keys to `core-domain`. |
| `ScreenPort` | Target A & Target B | `fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError>` — Captures frames into the 4-frame drop-oldest video ring with monotonic timestamps. |
| `AudioPort` | Target A & Target B | `fn read_pcm_samples(&mut self, now_ms: u64) -> Result<Vec<i16>, DomainError>` — Captures 16 kHz mono PCM audio into the 10s FIFO, emitting `AudioGapMarker` on overflow. |
| `InferencePort` | Target A & Target B | `fn infer(&mut self, request: &InferenceRequest) -> Result<AssistantSuggestion, DomainError>` — Streams prompts/audio to `ai-router` with prompt-injection delimiters and fail-closed schema validation. |
| `InputPort` | **Target A ONLY** (`#[cfg(feature = "profile-a-auto-capable")]`) | `foreground_hwnd(&self) -> Result<u64, DomainError>`, `preflight_hit_test(&self, action: &ProposedAction, allowlist: &[u64]) -> Result<u64, DomainError>`, `send_text_chunk(&mut self, hwnd: u64, chunk: &str) -> Result<(), DomainError>`, `send_click(&mut self, hwnd: u64, coords: NormalizedCoords) -> Result<(), DomainError>`, `abort_and_flush(&mut self) -> Result<(), DomainError>`. **Compiled out in Target B.** |

### Core Domain Abort & Error Taxonomy (`crates/core-domain/src/lib.rs`)
- `AbortReason`: `PanicHotkey` (`"panic_hotkey"`), `HwndMismatch` (`"hwnd_mismatch"`), `InvalidToken` (`"invalid_token"`), `SchemaFail` (`"schema_fail"`).
- `DomainError`: `ConsentRequired`, `CloudConsentRequired`, `InvalidTransition { from, event }`, `SchemaValidation(String)`, `TokenVerification(String)`, `HwndMismatch { actual }`, `EmptyBatchPayload`, `AutoCapabilityDisabled`, `PortError(String)`, `BatchAdapterFailure { operation, message, flush_error }`, `ContainmentAbort(AbortReason)`, `ContainmentAbortWithFlushError { reason, flush_error }`.

---

## 4. Tauri v2 IPC Commands & Events

### Target A (`build-target-a`) & Shared Commands
- `get_session_state` $\rightarrow$ Returns `SessionStateSnapshot` (`session_id`, `state`, `ai_mode`, `capture_consent_granted`, `cloud_consent_granted`, `os_input_permission_ready`, `abort_reason`, `revision`, and optional/default `capture_paused`, `buffers_purged`, `cleanup_error`).
- `grant_capture_consent(accepted)` $\rightarrow$ Records explicit first-run operator consent for audio/screen capture (required for all-party recording compliance before leaving `Idle`). On withdrawal (`accepted: false`), revokes capture authority and bumps capture/turn generations *before* purging ephemeral media buffers, reporting cleanup outcome via `buffers_purged` and `cleanup_error` on `SessionStateSnapshot`.
- `set_ai_mode(mode, consent_confirmed)` $\rightarrow$ Switches between `Local` (default) and `Cloud` (requires explicit opt-in + OS Keychain credential).
- `panic_abort()` $\rightarrow$ Immediately purges `VideoRingBuffer` / `AudioFifoBuffer`, cancels in-flight AI requests (across STT and chat), and reverts FSM to `Presenting.Manual` (or `Idle` if already `Idle`) in `< 50 ms`, returning `PanicAbortResult` (`snapshot`, `panic_abort_latency_ms`, `buffers_purged`, optional `cleanup_error` when media cleanup fails so `buffers_purged: true` is reported only when cleanup actually ran). On **Target A**, `panic_abort()` also persistently pauses capture (`capture_paused: true`) until `resume_capture()` or re-consent; **Target B** performs purge-and-revert without persistent capture pause.

### Target A Exclusive & Capture Commands (`build-target-a`)
- `trigger_capture()` (Target A) $\rightarrow$ Hotkey-triggered capture-to-inference flow: extracts the active VAD utterance and any remaining `AudioFifoBuffer` samples, derives `transcript_segment` (via `AiRouter::transcribe_audio_cancellable`) and `ocr_context`, and returns an explicit no-context error (reverting FSM cleanly to `Presenting.Manual`) when neither is available; completion and `ai://suggestion-ready` emission are bound to the active turn ID.
- `resume_capture()` (Target A) $\rightarrow$ Clears `capture_paused` after `panic_abort` when capture consent remains granted and containment is not active.
- `update_overlay_interactive_rects(rects)` $\rightarrow$ Reports UI `[data-interactive="true"]` CSS-pixel client-area `InteractiveRect`s to the Win32 `OverlayClickThroughController` so non-control regions remain click-through.

### Target A Exclusive Commands (`profile-a-auto-capable`) & `adapters-windows/src/input`
- `issue_capability_token(target_hwnd_allowlist)` $\rightarrow$ Verifies Windows accessibility/input permissions (`os_input_permission_ready` via `preflight_os_input_ready()`, fail-closed `false` on non-Windows or COM/UIA init failure) and mints a short-lived, session-scoped HMAC-SHA256 signed `CapabilityToken` via `HmacCapabilityAuthority` (signing key stays in OS Keychain / backend memory).
- `enable_auto_mode(capability_token, target_hwnd_allowlist)` $\rightarrow$ Transitions to `Presenting.Auto` only if UI toggle + OS accessibility/input permission + valid signed capability token + exact `target_hwnd_allowlist` subset match against `claims.hwnd_allowlist` all pass.
- `list_target_windows()` $\rightarrow$ Returns `Vec<TargetWindowInfo>` (`hwnd`, `title`, `class_name`, `rect`, `is_visible`, `is_minimized`) for operator allowlist selection.
- `get_foreground_hwnd()` $\rightarrow$ Returns current foreground `HWND` as `u64` (`0` if unavailable).
- `execute_auto_action(action)` $\rightarrow$ Executes a validated `ProposedAction` (`Click` via `preflight_hit_test` + `send_click`, or `TypeText` via `StatefulBatchDispatcher` bound to `SessionFsm::policy_gate_mut()`) using `WindowsInputAdapter` (`InputPort`), `GetDpiForMonitor` + UIA/normalized coordinate mapping (`< 3 px`), `25–65 ms` interruptible jitter (`InterruptibleAbortSignal`), and `Ctrl+Shift+Escape` (`PanicHotkeyListener`) `< 50 ms` containment revert to `Presenting.Manual`.

### Target B (`build-target-b`) Read-Only Companion Commands & Hardware Tap Adapters
- **Compile-Time Isolation**: `build-target-b` omits `profile-a-auto-capable`, `InputPort`, `issue_capability_token`, `enable_auto_mode`, `list_target_windows`, `get_foreground_hwnd`, `execute_auto_action`, and `update_overlay_interactive_rects`.
- `get_session_state`, `grant_capture_consent(accepted)`, `set_ai_mode(mode, consent_confirmed)`, `panic_abort()` $\rightarrow$ Same fail-closed semantics as Target A with `os_input_permission_ready: false`, except `panic_abort()` performs purge-and-revert without persistent capture pause (`capture_paused` is omitted).
- `trigger_capture()` (Target B) $\rightarrow$ Manual capture-to-inference command on the companion host: reads buffered hardware-tap PCM audio (active VAD utterance + `AudioFifoBuffer` remainder), transcribes it via `AiRouter::transcribe_audio_cancellable`, and refuses with an explicit no-context error (reverting FSM to `Presenting.Manual`) when no transcript or OCR context is available, without implying Target A's OS-capture guarantees.
- `get_hardware_tap_status()` $\rightarrow$ Returns `HardwareTapReport` (`status`: `HardwareTapStatus` = `"ready" | "no_signal" | "hdcp_black_frame" | "signal_degraded" | "audio_missing"`, `edid_splitter_locked`, `uvc_device_present`, `uac_device_present`, `consecutive_degraded_frames`, `last_updated_ms`).
- **`adapters-hardware-tap`**: Provides `HardwareTapScreenAdapter` (`ScreenPort`, 4-frame drop-oldest ring + HDCP black-frame detection), `HardwareTapAudioAdapter` (`AudioPort`, 10s 16 kHz PCM FIFO + `AudioGapMarker`), and `HardwareCredentialProvider` (`CredentialProvider` via `Win32_Security_Credentials` only, plus non-Windows fallback).

### Tauri Events (Backend $\rightarrow$ UI)
- `fsm://state-changed` — Emits `FsmStateChangedEvent { snapshot }` with sanitized FSM transitions and abort reasons.
- `ai://suggestion-ready` — Emits validated `AssistantSuggestion` payloads to `ui/shared`.
- `media://av-sync-status` — Emits `AvSyncStatusEvent` (`status`, `drift_ms`, `abs_drift_ms`, `gap_marker_detected`, buffer lengths/overflows) for `±250 ms` alignment health and `AudioGapMarker` VAD resets (`VadDetector`).

---

## 5. Observability Metrics & Structured Log Fields

*(All logs are structured JSON; secrets, capability tokens, API keys, and raw transcript PII are strictly redacted.)*

- `bulaba_capture_to_present_ms` (Histogram: `mode="local|cloud"`, `trigger="hotkey|vad"`) — Target `p95 < 1200 ms` (Cloud), `< 2500 ms` (Local), `< 1800 ms` (VAD pre-buffered streaming Cloud/audio fast path).
- `bulaba_panic_abort_latency_ms` (Histogram) — Target `< 50 ms`.
- `bulaba_dpi_targeting_error_px` (Histogram) — Target `< 3 px`.
- `bulaba_av_sync_drift_ms` (Gauge) — Target `[-250, +250] ms`.
- `bulaba_buffer_overflow_total{buffer="video_ring|audio_fifo"}` (Counter).
- `bulaba_containment_aborts_total{reason="panic_hotkey|hwnd_mismatch|invalid_token|schema_fail"}` (Counter).
