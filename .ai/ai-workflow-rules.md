# AI Workflow Rules - Bulaba (`profile-gated-assistant`)

## Development Approach

Build Bulaba (`profile-gated-assistant`) incrementally following a spec-driven workflow:
- The version-controlled specification and context files in [`.ai/`](.) define system invariants, data structures, and operational boundaries (local planning PDFs in `tasks/` are gitignored and distilled into `.ai/`).
- Adhere strictly to the Hexagonal 4-layer architecture and 5 production backend layers documented in [`.ai/architecture.md`](architecture.md) and the scope boundaries in [`.ai/project-overview.md`](project-overview.md).
- Implement against [`.ai/doc-api.md`](doc-api.md), [`.ai/code-standards.md`](code-standards.md), [`.ai/security.md`](security.md), and [`.ai/progress-tracker.md`](progress-tracker.md) without deviating from architectural decision records (ADR-001 through ADR-005).

---

## Human-in-the-Loop Rules

- **Plan First**: Write the implementation plan in the `prompt/` directory (e.g., `prompt/<feature-or-phase>.md`) before making substantial code changes, and await confirmation when requirements are ambiguous.
- **Ambiguity Escalation**: Calibrated thresholds are documented in [`.ai/project-overview.md`](project-overview.md) and [`.ai/code-standards.md`](code-standards.md) (4-frame video ring, 10s 16 kHz audio FIFO, `±250 ms` A/V aligner, `15–25` char chunking, `25–65 ms` jitter, `< 50 ms` panic abort, `< 3 px` DPI accuracy, `p95 < 1.2 s` Cloud / `< 2.5 s` Local). If a task alters these thresholds or relaxes a security gate, ask for clarification first.
- **Destructive Action Guards**: Always request human confirmation before modifying compile-time isolation boundaries (`build-target-a` vs. `build-target-b`), removing `verify-binary-symbols.sh` checks, or breaking published OpenAPI 3.1 / IPC schemas.
- **Demonstrate & Verify**: Provide clear test, lint, symbol-audit, and OpenAPI sync verification output after completing any unit of work.

---

## Non-Negotiable Invariants

1. **Continuous Doc API & OpenAPI Maintenance**: [`.ai/doc-api.md`](doc-api.md) MUST be updated on **every code change or addition**, regardless of how small the modification is, whenever any HTTP endpoint, AI Router schema, Tauri IPC command/event, `core-domain` port trait, or metric changes; `api/openapi/openapi.yaml` (OpenAPI 3.1) MUST be kept in sync whenever any HTTP endpoint or shared JSON schema changes.
2. **Secured Logging**: All logs must be structured JSON. Strictly redact `Authorization` headers, API keys, capability tokens, OS Keychain secrets, and raw user/transcript PII/PHI before emission. Never use `println!`, `eprintln!`, `dbg!`, or `console.log`.
3. **Compile-Time Isolation**: Never link `adapters-windows` or enable `profile-a-auto-capable` in `build-target-b`.
4. **Core Domain Purity**: Keep `crates/core-domain` 100% OS- and hardware-agnostic.
5. **Fail-Closed Containment**: Default to `Presenting.Manual`; revert in `< 50 ms` on panic hotkey, `HWND` mismatch, invalid token, or malformed AI JSON.
6. **Git Commit Standards**:
   - **Git Commit Frequency**: Commit code as you build. Every working session or phase must contain **at least two git commits**.
   - **Conventional Commit Patterns**: All git commit messages must strictly adhere to the following prefixes:
     - `feat:` for new features 
     - `fix:` for bug fixes
     - `refactor:` for code refactoring
     - `docs:` for documentation updates
     - `tests:` for tests addition and modification
     - `chore:` for maintenance tasks and environment setup

---

## Pre-Commit Verification Checklist

Before committing code, submitting changes, or marking a task complete:

1. **Formatting & Linting**: Run `cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` (and UI `npm run lint` / `npm run typecheck`).
   - **Local WSL Verification (when Rust/Cargo is installed in WSL rather than Windows)**:
     ```powershell
     wsl bash -lc "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace"
     ```
2. **Test Suites**: Run `cargo test --workspace` (and UI `npm test`), ensuring deterministic property tests and fail-closed schema tests pass.
3. **Security, Symbol & Secured Logging Audit**: Run `scripts/verify-binary-symbols.sh` on `build-target-b` and verify zero `println!`, `dbg!`, `console.log`, or unredacted secrets/PII in logs.
4. **Doc API & OpenAPI Sync**: Confirm [`.ai/doc-api.md`](doc-api.md) and `api/openapi/openapi.yaml` reflect any new or modified endpoints, schemas, IPC commands, ports, or metrics.
5. **Progress Tracker**: Update [`.ai/progress-tracker.md`](progress-tracker.md) with session notes and completed items.
