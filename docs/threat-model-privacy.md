# Bulaba (`profile-gated-assistant`) — Threat Model & Privacy

## 1. Threat Boundaries & Mitigations

| Threat / Risk | Mitigation in Bulaba | Verification |
| :--- | :--- | :--- |
| **Unauthorized Auto-Execution in Target B** | `InputPort`, `profile-a-auto-capable`, `adapters-windows`, and auto-execution UI are compiled out of `build-target-b`. | `scripts/verify-binary-symbols.sh` CI gate |
| **Forged or Stale `Presenting.Auto` Activation** | Requires UI toggle + OS permission check + HMAC-SHA256 signed `CapabilityTokenClaims` (`expires_at_ms`, `nonce`, `hwnd_allowlist`). | `ExecutionPolicyGate` & `build-target-a` tests |
| **Window Focus Switch Mid-Typing** | Preflight `HWND` hit-test + per-chunk (`15–25` chars) foreground `HWND` check; mismatch aborts to `Presenting.Manual`. | `fsm_invariants.rs` & `build-target-a` tests |
| **Runaway Auto-Execution** | Global `Ctrl+Shift+Escape` panic hotkey + lock-free `InterruptibleAbortSignal` reverts to `Presenting.Manual` in `< 50 ms`. | `multithreaded_panic_abort_mid_jitter_dispatch_completes_under_50ms_with_zero_leaked_chars` |
| **Prompt Injection via OCR / Audio** | Untrusted OCR and transcripts are wrapped in `<<<BULABA_UNTRUSTED_OCR_START/END>>>` and `<<<BULABA_UNTRUSTED_TRANSCRIPT_START/END>>>` with embedded delimiter neutralization. | `ai-router/src/security` & `phase6_benchmarks_and_faults.rs` |
| **Malformed AI Payloads / Silent Cloud Failover** | `#[serde(deny_unknown_fields)]`, `[0.0, 1.0]` coordinate bounds, truncated SSE rejection, and strict `cloud_consent_confirmed` gate. | `contract_mock_server.rs` & `phase6_benchmarks_and_faults.rs` |

---

## 2. All-Party Recording Consent & Ephemeral Memory

- **Consent Gate**: Capture cannot leave `Idle` until `grant_capture_consent(true)` is explicitly recorded. Revoking consent (`grant_capture_consent(false)`) purges all media buffers immediately.
- **Volatile RAM Only**: `VideoRingBuffer` (4 frames) and `AudioFifoBuffer` (10s 16 kHz mono PCM) never write to disk and are wiped on `panic_abort` or session termination.
- **PII/Secret Redaction**: Before Cloud Mode egress, `redact_pii_and_secrets()` scrubs emails, SSNs, bearer tokens, and API key patterns.

---

## 3. OS Keychain Credential Handling & Secured Logging

- **Credential Storage**: Cloud API keys and capability-signing keys reside in Windows Credential Manager (`WindowsCredentialProvider` / `HardwareCredentialProvider`) or OS Keychain—never in `.env` files, config files, or WebView2 JS state.
- **Structured JSON Logging**: All production logs use `tracing` JSON formatting with `Authorization` headers, API keys, capability tokens, and raw transcript/OCR PII redacted. `println!`, `eprintln!`, `dbg!`, and `console.*` are banned in production sources and enforced by CI (`security-and-logging-audit`).

---

## 4. Non-Stealth Operational Honesty

- `WDA_EXCLUDEFROMCAPTURE` is strictly **advisory** and can be bypassed by full-monitor capture or hardware capture.
- Bulaba is a disclosed, consent-gated decision-support tool and makes **no stealth, lockdown-browser (SEB), or anti-proctoring claims**.

---

## 5. Release Packaging, Checksums & Code-Signing Requirements

For production distribution, CI release pipelines must:
1. Build release binaries in isolation:
   - `cargo build --release -p build-target-a`
   - `cargo build --release -p build-target-b`
2. Run `bash scripts/verify-binary-symbols.sh target/release/build-target-b.exe` and fail the release if any forbidden input symbol is detected.
3. Generate SHA-256 provenance checksums (`sha256sum` / `Get-FileHash -Algorithm SHA256`) for both `build-target-a.exe` and `build-target-b.exe` and publish `SHA256SUMS.txt` alongside the release artifacts.
4. **Code Signing**: Sign both `.exe` binaries (and installer packages) with an Authenticode EV / organization code-signing certificate (`signtool.exe` with RFC 3161 timestamping) before distribution so Windows SmartScreen and OS accessibility/input permission prompts verify publisher identity.
