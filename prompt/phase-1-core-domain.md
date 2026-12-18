# Phase 1 Implementation Plan: Core Domain & Invariants (`crates/core-domain` + OpenAPI 3.1)

## 1. Goal & Scope
Implement **Phase 1 (Week 1)** of the Bulaba (`profile-gated-assistant`) roadmap:
- Create the root Cargo workspace (`Cargo.toml`) with compile-time feature gating (`profile-a-auto-capable`).
- Create the authoritative OpenAPI 3.1 specification (`api/openapi/openapi.yaml`) covering `/healthz`, `/ready`, `/v1/chat/completions`, `/v1/audio/transcriptions`, `Idempotency-Key` / `X-Request-Id` correlation headers, sanitized `ErrorResponse` (`additionalProperties: false`), and fail-closed shared schemas (`AssistantSuggestion`, `ProposedAction` with `additionalProperties: false` and `[0.0, 1.0]` numeric bounds).
- Implement `crates/core-domain` as a 100% OS- and hardware-agnostic pure Rust crate with:
  - **Deterministic FSM (`src/fsm/`)**: `Idle -> Capturing -> Inferring -> [Presenting.Manual | Presenting.Auto] -> [Containment.Aborting -> Presenting.Manual | Idle]`, first-run capture consent gate (`Idle -> Capturing` blocked until `capture_consent_granted`), Local Mode default / Cloud Mode opt-in, `PanicAbort` handling from any active state (`Capturing`, `Inferring`, `Presenting.*`), and 3-precondition `Presenting.Auto` gate (UI toggle + OS permission + valid signed capability token).
  - **Bounded Media Buffers (`src/buffers/`)**: 4-frame drop-oldest video ring (non-blocking) and 10-second 16 kHz audio FIFO (160,000 samples) emitting timestamped `AudioGapMarker` on overflow for clean VAD reset, overflow counters (`video_ring`, `audio_fifo`), and `clear()` / volatile-memory purge on abort or session end.
  - **Monotonic Clock & A/V Aligner (`src/clock/`)**: `MonotonicClock` trait (`now_ms() -> u64`) and `±250 ms` A/V aligner using underflow-safe `u64::abs_diff` with explicit empty/out-of-sync states.
  - **Execution Policy Gate (`src/policy/`)**: `TokenVerifier` trait + `CapabilityTokenClaims` validation (signature, `expires_at_ms > now_ms`, single-session `nonce` anti-replay, `hwnd_allowlist`), UTF-8 char-safe `15–25` character stateful batch dispatcher (re-verifying foreground `HWND`, token TTL, and panic flag before every chunk, handling `< 15` char tail chunks, rejecting empty payloads), and `< 50 ms` panic-abort state transition (`Containment.Aborting -> Presenting.Manual`).
  - **Modality-Aware Prompt Router (`src/router/`)**: Persona/modality routing metadata without OS or network dependencies.
  - **Core Domain Port Traits (`src/ports/`)**: `ScreenPort`, `AudioPort`, `InferencePort`, `TokenVerifier`, and feature-gated `InputPort` (`#[cfg(feature = "profile-a-auto-capable")]`), plus `AssistantSuggestion` and `ProposedAction` (`#[serde(deny_unknown_fields)]` + explicit `validate()` rejecting `NaN`/infinite values, out-of-range `[0.0, 1.0]` coords/confidence, inconsistent `action_type` payloads, and `"auto_action"` when `profile-a-auto-capable` is disabled).
  - **Observability & Abort Taxonomy (`src/lib.rs`)**: Typed `AbortReason` (`PanicHotkey`, `HwndMismatch`, `InvalidToken`, `SchemaFail`) and buffer overflow counters aligned with `.ai/doc-api.md`.
  - **Deterministic Property & Fake-Port Tests (`tests/`)**: `proptest` suites and in-memory fake-port FSM invariant tests (including mid-batch `HWND` mismatch with zero leaked chars, nonce replay, `NaN`/out-of-bounds validation, and `AudioGapMarker` resets).

---

## 2. Files to Create / Modify
- `Cargo.toml` — Workspace manifest (`resolver = "2"`, `members = ["crates/core-domain"]`).
- `api/openapi/openapi.yaml` — OpenAPI 3.1.0 specification matching `.ai/doc-api.md`.
- `crates/core-domain/Cargo.toml` — Pure Rust dependencies (`serde`, `serde_json`, `thiserror`, `tracing`; `proptest` in `[dev-dependencies]`; `profile-a-auto-capable` feature).
- `crates/core-domain/src/lib.rs` — Public module exports and domain error/metric types.
- `crates/core-domain/src/fsm/mod.rs` — Deterministic FSM states, events, transitions, and guards.
- `crates/core-domain/src/buffers/mod.rs` — 4-frame drop-oldest video ring & 10s 16 kHz audio FIFO + `AudioGapMarker`.
- `crates/core-domain/src/clock/mod.rs` — `MonotonicClock` trait & `±250 ms` A/V aligner.
- `crates/core-domain/src/policy/mod.rs` — `ExecutionPolicyGate`, `CapabilityTokenClaims`, `15–25` char chunker, and abort triggers.
- `crates/core-domain/src/router/mod.rs` — Modality-aware prompt router & persona filters.
- `crates/core-domain/src/ports/mod.rs` — `ScreenPort`, `AudioPort`, `InferencePort`, feature-gated `InputPort`, and `AssistantSuggestion`/`ProposedAction`.
- `crates/core-domain/tests/fsm_invariants.rs` — In-memory fake-port FSM & containment tests.
- `crates/core-domain/tests/property_buffers_clock.rs` — `proptest` invariants for ring buffers, `AudioGapMarker`, A/V alignment, and chunking.
- `.ai/doc-api.md` — Sync exact Rust port trait signatures (`TokenVerifier`, `ScreenPort`, `AudioPort`, `InferencePort`, `InputPort`), `AbortReason`/error types, and schema details.
- `.ai/progress-tracker.md` — Mark Phase 1 in progress / completed with session notes.
- `.github/workflows/ci.yml` — Guard `--exclude build-target-a --exclude build-target-b` so Phase 1 CI passes before Target A/B crates exist.

---

## 3. Compile-Time & Containment Invariants
1. **Core Domain Purity**: `crates/core-domain` has zero `windows`, `tauri`, `tokio`, `reqwest`, or OS/hardware dependencies.
2. **Feature-Gated `InputPort`**: `InputPort` and `Presenting.Auto` execution dispatch are gated behind `#[cfg(feature = "profile-a-auto-capable")]`; compiling without the feature proves `InputPort` is absent.
3. **Fail-Closed Containment**: Default state is `Idle` -> `Presenting.Manual` with `Local` AI mode. Any invalid token, `HWND` mismatch, malformed schema (`deny_unknown_fields`), or panic abort transitions through `Containment.Aborting` back to `Presenting.Manual` (or `Idle` on session dismiss/fatal reset).
4. **Secured Logging**: Zero `println!`, `eprintln!`, or `dbg!`; `tracing` fields never log raw tokens, secrets, or transcripts.

---

## 4. Verification & Commit Plan
1. **Formatting & Linting**: `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings`.
2. **Feature-Gate Matrix**:
   - `cargo test -p core-domain` (Target B / read-only profile: `InputPort` compiled out)
   - `cargo test -p core-domain --features profile-a-auto-capable` (Target A profile: `InputPort` enabled)
3. **OpenAPI 3.1 Validation**: Python `pyyaml` check confirming `openapi: 3.1.x` and valid YAML structure.
4. **Logging Audit**: Verify no `println!`, `eprintln!`, `dbg!`, or unredacted secret fields in `crates/core-domain/src/`.
5. **Git Commits** (minimum 2 conventional commits):
   - `chore: initialize Cargo workspace and OpenAPI 3.1 contract`
   - `feat(core-domain): implement deterministic FSM, bounded buffers, clock aligner, and policy gate`
   - `tests(core-domain): add fake-port FSM invariants and property-based buffer/clock tests`
