# crewdeck

Desktop AI studio in Rust: one first mate and a crew of coding agents (Devin, Claude, Codex) over ACP.
Tauri 2 shell with a React/TypeScript UI later; today the repo holds the foundation crates.

## Clean-room rule

crewdeck is written fresh. It is inspired by the ideas of Infinitary, but never copy its code, prompts, docs or other text.
Do not open Infinitary's source to write crewdeck code.

## Layout

- `crates/crewdeck-types`: shared domain types (Project, Task, TaskEvent, Card, AgentSession, InboxMessage, Timer) with `serde` and `schemars`, and the shared `Clock`.
- `crates/crewdeck-store`: SQLite store (bundled, WAL), numbered migrations, the one-writer task service.
- `crates/crewdeck-mcp`: loopback MCP tool server with per-session keys and card validation.
- `crates/crewdeck-acp`: ACP runtime: the agent session trait, the agent runtime with Devin, Claude and Codex profiles, and a scripted fake ACP agent binary for tests.
- `crates/crewdeck-git`: task git worktrees, ownership markers, local landing, discard, and kept refs through the system `git` CLI.
- `crates/crewdeck-inbox`: durable inbox service and the timer driver.
- `crates/xtask`: repo tooling, run as `cargo xtask <command>`.
- `contract/`: generated JSON Schema and TypeScript types. Never edit by hand.

## Checks

Run all of these before every commit; CI runs the same on Linux, macOS and Windows:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo xtask contract --check
```

## Contract

- The JSON Schema in `contract/crewdeck.schema.json` is the published contract between Rust and the UI.
- After changing any type in `crewdeck-types`, run `cargo xtask contract` and commit `contract/` in the same commit.
- Wire names are camelCase; enum tags are `type` (events) and `kind` (card shapes).
- The TypeScript emitter refuses schema keywords it does not know; extend `crates/xtask/src/ts.rs` deliberately, with a test.

## Store rules

- One writer: every write goes through `Writer` (one thread owns the write connection). Never write with another connection.
- Every task change appends a `TaskEvent` in the same transaction. `task_events` is append-only.
- Task state changes must pass `TaskState::can_transition_to`.
- Migrations are forward-only: add `crates/crewdeck-store/migrations/NNNN_name.sql` and list it in `MIGRATIONS`. Never edit a shipped migration.
- Reads use `Store::reader()` connections; they are blocking, so call them off the async runtime in async code.
- Card bodies are untrusted agent HTML: store and pass them as text, never parse or render them outside a sandboxed frame.

## Code style

- Rust edition 2024, toolchain pinned in `rust-toolchain.toml`. No `unsafe`.
- No explanatory comments in code; explain the why in the PR description.
- Follow `docs/rust-practices.md` (adapted from the Apollo Rust Best Practices guide); the workspace lints enforce what tools can.
- Dependencies: caret versions in `Cargo.toml`, `Cargo.lock` committed, prefer releases at least 7 days old.

## Commits

- Conventional Commits: `type(scope): subject`, for example `feat(store): add task service`.
- Small, focused commits; no agent co-author lines.
