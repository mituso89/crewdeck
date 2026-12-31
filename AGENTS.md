# crewdeck

Desktop AI studio in Rust: one assistant and a crew of coding agents (Devin, Claude, Codex) over ACP.
Tauri 2 shell with a React/TypeScript UI; the app window exists with typed IPC to the store.

## Clean-room rule

crewdeck is written fresh. It is inspired by the ideas of Infinitary, but never copy its code, prompts, docs or other text.
Do not open Infinitary's source to write crewdeck code.

## Layout

- `crates/crewdeck-types`: shared domain types (Project, Task, TaskEvent, Card, AgentSession, InboxMessage, Timer) and the app IPC types (Snapshot, SubmitText, AnswerCard, StoreChanged, CommandError) with `serde` and `schemars`, and the shared `Clock`.
- `crates/crewdeck-store`: SQLite store (bundled, WAL), numbered migrations, the one-writer task service.
- `crates/crewdeck-mcp`: loopback MCP tool server with per-session keys and card validation.
- `crates/crewdeck-acp`: ACP runtime: the agent session trait, the agent runtime with Devin, Claude and Codex profiles, and a scripted fake ACP agent binary for tests.
- `crates/crewdeck-git`: task git worktrees, ownership markers, local landing, discard, and kept refs through the system `git` CLI.
- `crates/crewdeck-forge`: GitHub pull requests through the system `gh` CLI, GitLab merge requests and Azure DevOps pull requests through their web APIs, and merge cards pinned to the reviewed head.
- `crates/crewdeck-inbox`: durable inbox service and the timer driver.
- `crates/crewdeck-crew`: the crew supervisor: spawn, steer, interrupt, resume, permissions, and shutdown.
- `crates/crewdeck-assistant`: the assistant seat: prompt, MCP tools, inbox wakes, and settle.
- `crates/crewdeck-core`: the Tauri-free core shared by the app and the CLI: data folder lock (`core.lock`), assistant startup, project registration, `Core` (the one place that answers every request) and the loopback door that the CLI uses.
- `crates/crewdeck-cli`: the headless CLI (binary `crewdeck-cli`); see `docs/cli.md`.
- `crates/crewdeck-app`: the Tauri 2 desktop app (binary `crewdeck`).
- `crates/xtask`: repo tooling, run as `cargo xtask <command>`.
- `ui/`: the React/TypeScript UI (Vite).
- `contract/`: generated JSON Schema and TypeScript types. Never edit by hand.

## Checks

Run all of these before every commit; CI runs the same on Linux, macOS and Windows.
The app crate needs the UI built first (`cd ui && npm ci && npm run build`), because `generate_context!` requires `ui/dist`:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo xtask contract --check
```

The UI has its own checks, run in `ui/`: `npm run typecheck`, `npm run lint`, `npm test` and `npm run build`.

The desktop app is only ever run off-screen for checks, never on the user's display: `xvfb-run -a -s "-screen 0 1440x900x24" env -u WAYLAND_DISPLAY GDK_BACKEND=x11 <command>`.
`npm run app` already uses that form; `npm run app:visible` is only for a human who wants to see the window.
Stop any process started for a check by its own PID, never by a name pattern.

## Contract

- The JSON Schema in `contract/crewdeck.schema.json` is the published contract between Rust and the UI.
- After changing any type in `crewdeck-types`, run `cargo xtask contract` and commit `contract/` in the same commit.
- Wire names are camelCase; enum tags are `type` (events) and `kind` (card shapes).
- The TypeScript emitter refuses schema keywords it does not know; extend `crates/xtask/src/ts.rs` deliberately, with a test.

## Store rules

- One writer: every write goes through `Writer` (one thread owns the write connection). Never write with another connection.
- Every task change appends a `TaskEvent` in the same transaction. `task_events` is append-only.
- Task and session state changes must pass `TaskState::can_transition_to` and `SessionState::can_transition_to`.
- Migrations are forward-only: add `crates/crewdeck-store/migrations/NNNN_name.sql` and list it in `MIGRATIONS`. Never edit a shipped migration.
- The database version is the position in `MIGRATIONS`, not the file number: always append a new step after the last step on main, in merge order, whatever its file number.
  When a branch is brought up to main before it merges, its step goes after every step that landed first, and its file is renamed to the next number then.
- Reads use `Store::reader()` connections; they are blocking, so call them off the async runtime in async code.
- Card bodies are untrusted agent HTML: store and pass them as text, never parse or render them outside a sandboxed frame.
  The only exception: `crewdeck-forge` may parse a card body, and only to make the plain-text copy for sharing.

## Code style

- Rust edition 2024, toolchain pinned in `rust-toolchain.toml`. No `unsafe`.
- No explanatory comments in code; explain the why in the PR description.
- Follow `docs/rust-practices.md` (adapted from the Apollo Rust Best Practices guide); the workspace lints enforce what tools can.
- Dependencies: caret versions in `Cargo.toml`, `Cargo.lock` committed, prefer releases at least 7 days old.

## Commits

- Conventional Commits: `type(scope): subject`, for example `feat(store): add task service`.
- Small, focused commits; no agent co-author lines.
