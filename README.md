# crewdeck

crewdeck (a working codename) is a desktop AI studio.
You talk to one first mate; it plans the work and hands each task to a crew of coding agents (Devin, Claude and Codex), each in its own git worktree.
Work comes back as cards: a decision to make or a result to see.

It is written in Rust, with a Tauri 2 desktop shell and a React/TypeScript UI, and targets Linux, macOS and Windows.
The project is at an early stage: this repository holds the foundation crates, not the app yet.

## Layout

| Path | What it is |
|---|---|
| `crates/crewdeck-types` | Shared domain types, their JSON Schema and the shared clock |
| `crates/crewdeck-store` | SQLite store with migrations and the one-writer task service |
| `crates/crewdeck-mcp` | Loopback MCP tool server with per-session keys and card validation |
| `crates/crewdeck-acp` | ACP runtime: the agent session trait, the agent runtime with Devin, Claude and Codex profiles and a scripted fake agent for tests |
| `crates/crewdeck-git` | Task worktrees, ownership markers, local landing, discard, and kept refs |
| `crates/crewdeck-inbox` | Durable inbox service and the timer driver |
| `crates/xtask` | Repo tooling (`cargo xtask contract`) |
| `contract/` | Generated JSON Schema and TypeScript types for the UI |

## Build and test

Install Rust with [rustup](https://rustup.rs); the toolchain version is pinned in `rust-toolchain.toml` and installs itself on first use.
SQLite is bundled; the only other requirement is `git` on your `PATH`, which `crewdeck-git` and its tests run.

```sh
cargo build
cargo test
```

The full set of checks that CI runs:

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo xtask contract --check
```

After changing a type in `crewdeck-types`, regenerate the contract and commit it:

```sh
cargo xtask contract
```
