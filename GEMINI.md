# GEMINI.md — Project Instructions for Bulaba (`profile-gated-assistant`)

Before planning, editing, or reviewing any code in this repository, you MUST read and follow [`.ai/agents.md`](.ai/agents.md) and the full [`.ai/`](.ai/) specification suite (alongside [`.ai.md`](.ai.md)):

- **[`.ai/agents.md`](.ai/agents.md)** — Primary agent persona, execution protocol, and implementation workflow.
- **[`.ai/project-overview.md`](.ai/project-overview.md)** — Product definition, Build Target A vs. Build Target B isolation, measurable success criteria, and deliberate exclusions.
- **[`.ai/architecture.md`](.ai/architecture.md)** — Hexagonal 4-layer architecture mapped to the 5 production backend layers, Cargo workspace layout, and compile-time isolation boundaries.
- **[`.ai/doc-api.md`](.ai/doc-api.md)** — Authoritative Doc API & OpenAPI 3.1 contracts, fail-closed JSON schemas, core-domain port traits, Tauri IPC commands/events, and metrics.
- **[`.ai/code-standards.md`](.ai/code-standards.md)** — Rust / Tauri v2 / TypeScript coding conventions, deterministic FSM, monotonic clock, bounded media buffers, and error handling.
- **[`.ai/ui-context.md`](.ai/ui-context.md)** — Dark-only UI design tokens, Target A click-through overlay vs. Target B read-only companion UI architecture, and shared vanilla TypeScript components.
- **[`.ai/security.md`](.ai/security.md)** — Threat model, compile-time `InputPort` exclusion (`verify-binary-symbols.sh`), `Presenting.Auto` capability tokens, `< 50 ms` panic abort, OS Keychain secrets, and secured logging.
- **[`.ai/ai-workflow-rules.md`](.ai/ai-workflow-rules.md)** — Spec-driven development workflow, human-in-the-loop guards, and pre-commit verification checklist.
- **[`.ai/progress-tracker.md`](.ai/progress-tracker.md)** — Risk-adjusted 6-week implementation roadmap, ADRs (ADR-001 to ADR-005), and operational runbooks.

---

## Mandatory Engineering Invariants

1. **Continuous Doc API & OpenAPI 3.1 Sync**: Always update [`.ai/doc-api.md`](.ai/doc-api.md) on **every code change or addition**, no matter how small the modification is, whenever any HTTP endpoint, AI Router schema, Tauri IPC command/event, `core-domain` port, or metric is created or modified; keep `api/openapi/openapi.yaml` in sync whenever any HTTP endpoint or shared JSON schema changes.
2. **Secured Logging**: All logs must be structured JSON (`tracing` JSON formatter). Strictly redact `Authorization` headers, API keys, signed capability tokens, OS Keychain secrets, and raw user/transcript PII/PHI before emission. Never use `println!`, `eprintln!`, `dbg!`, or `console.log` in production code.
3. **Compile-Time Isolation & Core Domain Purity**: Keep `crates/core-domain` 100% OS- and hardware-agnostic. Never link `adapters-windows` or `InputPort` into `build-target-b`.
4. **Fail-Closed Containment**: Default to `Presenting.Manual`; revert in `< 50 ms` on `Ctrl+Shift+Escape`, foreground `HWND` mismatch, invalid capability token, or malformed AI JSON.

---

## Git Commit Standards

- **Git Commit Frequency**: Commit code as you build. Every working session or phase must contain **at least two git commits**.
- **Conventional Commit Patterns**: All git commit messages must strictly adhere to the following prefixes:
  - `feat:` for new features 
  - `fix:` for bug fixes
  - `refactor:` for code refactoring
  - `docs:` for documentation updates
  - `tests:` for tests addition and modification
  - `chore:` for maintenance tasks and environment setup
