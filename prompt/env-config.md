# Plan: Environment Variable Configuration & `.env` Support

## Goal
Ensure all important non-secret 12-Factor environment variables are documented in `.env.example` and that changes in `.env` (or process environment variables) directly affect `ai-router`, `build-target-a`, `build-target-b`, and `scripts/run-benchmarks.sh`.

## Security & Containment Invariants
1. **Secrets Never in `.env`**: Cloud API keys and `capability_signing_key` remain exclusively in Windows Credential Manager / OS Keychain (`WindowsCredentialProvider` / `HardwareCredentialProvider`).
2. **Fail-Closed Defaults**:
   - `AiMode::Local` (`127.0.0.1`) and `Presenting.Manual` remain the boot defaults.
   - `cloud_consent_confirmed` is **never** configurable via `.env` (always boots `false`).
   - `LocalProviderConfig` still enforces `validate_loopback_url` (`127.0.0.1`, `::1`, `localhost`).
   - `CloudProviderConfig` still enforces `validate_cloud_url` (`https://` for non-loopback).
3. **Core Domain Purity**: `crates/core-domain` remains 100% OS- and env-agnostic.
4. **Compile-Time Isolation**: `build-target-b` does not read Target A-only variables (e.g. `BULABA_CAPABILITY_TTL_MS`) and does not link `InputPort` or `adapters-windows`.

## Files to Create / Modify
- `.env.example`: Document all important environment variables with safe defaults.
- `crates/ai-router/src/env.rs` (new): Zero-dependency `.env` parser/loader (`load_dotenv`, `load_dotenv_from_path`, typed env parsing helpers) that respects already-set process environment variables.
- `crates/ai-router/src/local/mod.rs`: Add `LocalProviderConfig::from_env()`.
- `crates/ai-router/src/cloud/mod.rs`: Add `CloudProviderKind::from_str_lenient()` / `CloudProviderConfig::from_env()`.
- `crates/ai-router/src/security/mod.rs`: Add `SecurityPolicy::from_env()`.
- `crates/ai-router/src/lib.rs`: Export `env` module and add `AiRouterConfig::from_env()`.
- `crates/build-target-a/src/lib.rs`: Call `ai_router::env::load_dotenv()` in `run()` before `init_structured_logging()`; use `AiRouterConfig::from_env()`, `BULABA_SESSION_ID`, `BULABA_CREDENTIAL_PREFIX`, and `BULABA_CAPABILITY_TTL_MS`.
- `crates/build-target-b/src/lib.rs`: Call `ai_router::env::load_dotenv()` in `run()` before `init_structured_logging()`; use `AiRouterConfig::from_env()`, `BULABA_SESSION_ID`, and `BULABA_CREDENTIAL_PREFIX`.
- `scripts/run-benchmarks.sh`: Source `.env` (without overriding exported env vars) if present.
- `.ai/doc-api.md` & `.ai/progress-tracker.md`: Document the new `ai_router::env` / `from_env()` surface and environment variables.

## Verification
- Unit tests in `crates/ai-router` for `.env` parsing, precedence (process env > `.env` > defaults), `LocalProviderConfig::from_env()`, `CloudProviderConfig::from_env()`, `SecurityPolicy::from_env()`, and `AiRouterConfig::from_env()` (including fail-closed `cloud_consent_confirmed == false`).
- Unit tests in `build-target-a` and `build-target-b` verifying `AppState` / `capability_ttl_ms` / `credential_prefix` respect environment overrides.
- `ui` lint, typecheck, and test suites (`npm --prefix ui run lint`, `typecheck`, `test`).
- Note: `cargo` / `rustc` is not installed in this Windows host environment; Rust compilation/tests will be noted as not executed locally if `cargo` remains unavailable.
