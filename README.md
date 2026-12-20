# crewdeck

crewdeck (a working codename) is a desktop AI studio.
You talk to one first mate; it plans the work and hands each task to a crew of coding agents (Devin, Claude and Codex), each in its own git worktree.
Work comes back as cards: a decision to make or a result to see.

It is written in Rust, with a Tauri 2 desktop shell and a React/TypeScript UI, and targets Linux, macOS and Windows.
The project is at an early stage: the app window shows the main screen over typed IPC to the store.
What you type goes to a Devin first mate, which hands tasks to Devin crewmates; this needs the `devin` CLI on your `PATH`, signed in.
If the first mate cannot start, for example because `devin` is missing or signed out, each message you type comes back as a note card that says why; Check again in the Agents section of Settings, or a restart of crewdeck, tries again.
Settings (Ctrl+, or Cmd+,) manages projects, checks each agent's sign-in and model, and picks how Claude signs in: your Claude Code login or an Anthropic API key, which is kept in the OS credential store.

## Install

Linux, macOS, and Windows packages are built by the bundle workflow.
They are not signed with a developer certificate for now; see [docs/install.md](docs/install.md) for each platform's install steps and warning prompts.

## Layout

| Path | What it is |
|---|---|
| `crates/crewdeck-types` | Shared domain types, their JSON Schema and the shared clock |
| `crates/crewdeck-store` | SQLite store with migrations and the one-writer task service |
| `crates/crewdeck-mcp` | Loopback MCP tool server with per-session keys and card validation |
| `crates/crewdeck-acp` | ACP runtime: the agent session trait, the agent runtime with Devin, Claude and Codex profiles and a scripted fake agent for tests |
| `crates/crewdeck-git` | Task worktrees, ownership markers, local landing, discard, and kept refs |
| `crates/crewdeck-forge` | GitHub pull requests through the `gh` CLI and merge cards pinned to the reviewed head |
| `crates/crewdeck-crew` | Crew supervisor for spawning, steering, resuming, and closing agent sessions |
| `crates/crewdeck-inbox` | Durable inbox service and the timer driver |
| `crates/crewdeck-mate` | First mate seat: prompt, MCP tools, inbox wakes, and settle |
| `crates/crewdeck-core` | Tauri-free core startup, project registration, and command operations |
| `crates/crewdeck-cli` | Headless CLI for running and controlling the core |
| `crates/crewdeck-app` | The Tauri 2 desktop app (binary `crewdeck`) |
| `crates/xtask` | Repo tooling (`cargo xtask contract`) |
| `ui/` | The React/TypeScript UI (Vite) |
| `contract/` | Generated JSON Schema and TypeScript types for the UI |

The headless CLI is documented in [docs/cli.md](docs/cli.md).
It runs the same Devin first mate and Devin crewmates as the app, without a window.
The app and `crewdeck-cli run` share the same default data folder, and only one of them can own it at a time: a second `crewdeck-cli run` exits with `crewdeck is already running on this data folder`, while a second app stays open with a notice and a Retry button.

## What happens after a crash

If crewdeck or the computer stops at any point, reopening crewdeck picks up where it left off.
Tasks, cards, stored card answers and queued inbox messages are kept in the database.
Builder crewmates are recovered by resuming them, by redelivering unfinished work to a replacement session, or by marking them stopped with the reason and telling the first mate.
Review crewmates are not resumed; an interrupted review is marked stopped and replaced by a fresh review after the first mate settles the task again.
The exact recovery rules are in [docs/cli.md](docs/cli.md#restart-recovery).
The first mate resumes its own session or starts fresh with a summary of every open task and card.
A message that was being handled when crewdeck stopped is delivered once more, and the agent handling it is told to check what was already done before repeating anything.
A stored merge answer is carried out once, even when the stop came in the middle of the merge.
Open permission requests are expired because their waiting agent process is gone; the card says the crewmate will ask again if it still needs the permission.
A damaged database is reported when crewdeck opens, and the file is left untouched.
Power loss is covered because every write is synced to disk before crewdeck moves on.

## Build and test

Install Rust with [rustup](https://rustup.rs); the toolchain version is pinned in `rust-toolchain.toml` and installs itself on first use.
SQLite is bundled, so the store crates need no extra system packages.
`crewdeck-git`, `crewdeck-crew`, `crewdeck-forge` and their tests need `git` on your `PATH`.
`crewdeck-forge` also needs the GitHub CLI (`gh`), signed in with `gh auth login`; its tests use a fake `gh` instead.
The UI needs Node 24.

On Linux the Tauri app needs the WebKitGTK development packages:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev build-essential pkg-config file
```

Build the UI once before touching the app crate; `generate_context!` needs `ui/dist` to exist:

```sh
cd ui && npm ci && npm run build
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

The UI checks run in `ui/`:

```sh
npm run typecheck
npm run lint
npm test
npm run build
```

## Run the app

On Linux (including WSL2 with WSLg), one command builds and runs the app off-screen under `xvfb-run` (install the `xvfb` package):

```sh
cd ui && npm ci && npm run app
```

This is the form for checks and agents; it never opens a window on your display.
To see the window yourself, run the visible form instead:

```sh
cd ui && npm ci && npm run app:visible
```

Both forms pass extra arguments after `--` to the app binary.
Use `--data-dir <DIR>` for a separate data folder, for example `npm run app -- --data-dir /tmp/crewdeck-x`.
Without it the app uses the default application data folder, shared with `crewdeck-cli run`; only one of them can own it at a time.

The first mate and the crewmates launch the `devin` CLI by default.
To launch something else, set the test hooks described in [docs/cli.md](docs/cli.md#test-hooks).

For a release build:

```sh
cd ui && npm ci && npm run build
cargo build --release -p crewdeck-app
```

The app crate turns on `tauri/custom-protocol` by default, so the binary serves the bundled UI from `ui/dist`.
The binary lands at `target/release/crewdeck` and takes the same `--data-dir <DIR>` flag.
For checks, run it off-screen:

```sh
xvfb-run -a -s "-screen 0 1440x900x24" env -u WAYLAND_DISPLAY GDK_BACKEND=x11 ./target/release/crewdeck --data-dir /tmp/crewdeck-x
```

To see the window yourself:

```sh
./target/release/crewdeck
```
