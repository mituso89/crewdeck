# crewdeck development

This page holds the developer setup and repository notes that used to be in the README.
For user documentation, start with [the user guide](guide.md).

## Layout

| Path | What it is |
|---|---|
| `crates/crewdeck-types` | Shared domain types, their JSON Schema and the shared clock |
| `crates/crewdeck-store` | SQLite store with migrations and the one-writer task service |
| `crates/crewdeck-mcp` | Loopback MCP tool server with per-session keys and card validation |
| `crates/crewdeck-acp` | ACP runtime: the agent session trait, the agent runtime with Devin, Claude and Codex profiles and a scripted fake agent for tests |
| `crates/crewdeck-process` | Runs a program without a shell, with a time limit and cut output, and ends everything it started |
| `crates/crewdeck-git` | Task worktrees, check folders, ownership markers, local landing, discard, kept refs, the refs of moved tasks, clones of new projects, and the commits of unfinished tasks for a live copy |
| `crates/crewdeck-forge` | Pull requests on GitHub through the `gh` CLI and on GitLab and Azure DevOps through their web APIs, merge cards pinned to the reviewed head, reading and writing Azure DevOps tickets, cards shared as secret gists, and moving tasks between computers |
| `crates/crewdeck-hooks` | Hooks: the short facts, signing, the JSON, Slack and Teams forms, the driver that sends messages and runs scripts, and the before-start scripts |
| `crates/crewdeck-crew` | Crew supervisor for spawning, steering, resuming, and closing agent sessions |
| `crates/crewdeck-inbox` | Durable inbox service and the timer driver |
| `crates/crewdeck-assistant` | Assistant seat: prompt, MCP tools, inbox wakes, and settle |
| `crates/crewdeck-core` | Tauri-free core startup, project registration, `Core` that answers every request, the door for the CLI and other computers, the service key store, the saved code hosts, the hook service, keeping the computer awake, the connections to other computers, the messages that wait for them, live copies and take overs, and the policy that turns all of these off |
| `crates/crewdeck-cli` | Headless CLI for running and controlling the core, and for running it as a service |
| `crates/crewdeck-app` | The Tauri 2 desktop app (binary `crewdeck`) |
| `crates/xtask` | Repo tooling (`cargo xtask contract`) |
| `ui/` | The React/TypeScript UI (Vite) |
| `contract/` | Generated JSON Schema and TypeScript types for the UI, and the hook message format |

The headless CLI is documented in [the CLI reference](cli.md).
It runs the same assistant and crewmates as the app, without a window.
The app and `crewdeck-cli run` share the same default data folder, and only one of them can own it at a time.
A second `crewdeck-cli run` exits with `crewdeck is already running on this data folder`.
A second app stays open with a notice and a Retry button.

## Build and test

Install Rust with [rustup](https://rustup.rs).
The toolchain version is pinned in `rust-toolchain.toml` and installs itself on first use.
SQLite is bundled, so the store crates need no extra system packages.
`crewdeck-git`, `crewdeck-crew`, `crewdeck-forge` and their tests need `git` on your `PATH`.
The tests for landing or merging several tasks together and for [moving a task](guide.md#moving-a-task-to-another-computer) need the Git versions named in [the user guide](guide.md#landing-several-tasks-together).
The `crewdeck-acp` tests need `git` and `node` on your `PATH`, and on Linux and macOS also `/bin/bash` and `/bin/zsh`.
The `crewdeck-cli` tests also need `/bin/bash` and `/bin/zsh` on Linux and macOS.
On Linux, the `crewdeck-cli` tests also need the OpenSSH client and server (`openssh-client` and `openssh-server`): they start a throwaway server at `/usr/sbin/sshd` that only this computer can reach, with its own keys and settings.
Run the tests from your own terminal: the core refuses programs that a crewmate of crewdeck started, so the door and CLI tests fail inside a crewmate's session.
Projects that finish with a pull request on GitHub or share cards also need the GitHub CLI (`gh`), signed in with `gh auth login`; the tests use a fake `gh` instead.
The UI needs Node 24.

On Linux the Tauri app needs the WebKitGTK development packages:

```sh
sudo apt-get install libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev build-essential pkg-config file
```

Build the UI once before touching the app crate.
`generate_context!` needs `ui/dist` to exist:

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

CI adds `--no-fail-fast` to `cargo test`, so one run reports the failures of every test program.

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

CI also runs the release script tests; see [Update signing](#update-signing).

`cargo test` skips the test of the real key store, because it writes to the key store of your computer and then deletes what it wrote.
The CLI tests keep service keys in memory for the same reason; see [Trials that add a key](#trials-that-add-a-key).
CI runs that test by name on Linux, macOS and Windows; run it yourself after changing how crewdeck talks to a key store:

```sh
cargo test --locked -p crewdeck-core --test secret_stores -- --ignored --exact the_key_store_of_this_computer_keeps_replaces_and_deletes_a_value
```

The test of the real service is skipped too, because it installs crewdeck's service for the user who runs it and then removes it.
CI runs it by name on Linux and macOS.
Run it yourself only in a container or a throwaway account:

```sh
cargo test --locked -p crewdeck-cli --test service -- --ignored --exact of_this_computer::the_service_of_this_computer_starts_and_stops_crewdeck
```

## Trials that add a key

Set `CREWDECK_TEST_KEYS_IN_MEMORY=1` for any trial that adds a code host, a webhook or a service key.
Every build of the app and of `crewdeck-cli run` then keeps those keys in memory and never uses the key store of your computer.
Without it, a made-up key goes into your real key store; inside WSL that is the Windows Credential Manager.

```sh
cd ui && CREWDECK_TEST_KEYS_IN_MEMORY=1 npm run app -- --data-dir /tmp/crewdeck-x
CREWDECK_TEST_KEYS_IN_MEMORY=1 crewdeck-cli --data-dir /tmp/crewdeck-x run
```

Both say so once on stderr when they start: check for that line before you add a key.
Use a data folder of its own for the trial, because the data folder still lists the keys after their values are gone.

## Run the app

On Linux, including WSL2 with WSLg, one command builds and runs the app off-screen under `xvfb-run`.
Install the `xvfb` package first:

```sh
cd ui && npm ci && npm run app
```

This is the form for checks and agents.
It never opens a window on your display.
To see the window yourself, run the visible form instead:

```sh
cd ui && npm ci && npm run app:visible
```

Both forms pass extra arguments after `--` to the app binary.
Use `--data-dir <DIR>` for a separate data folder, for example `npm run app -- --data-dir /tmp/crewdeck-x`.
Without it the app uses the default application data folder, shared with `crewdeck-cli run`.
Only one of them can own it at a time.

The assistant launches the `devin` CLI, or the Claude adapter through `npx` when the assistant is set to Claude, and builder crewmates launch their project's crew agent.
To launch something else, set the test hooks described in [the CLI reference](cli.md#test-hooks).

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

## Publish a release

Pushing a `v*` tag runs the [Bundles workflow](../.github/workflows/bundles.yml), which builds the installers and the Linux downloads with only the CLI, signs the update files and publishes everything with `latest.json` and a `SHA256SUMS` file as a GitHub Release.
The tag must be `v` followed by the workspace version in `Cargo.toml`.
The release text comes from `docs/releases/<tag>.md`, which must be in the tagged commit.
Use absolute links pinned to the tag in that file, because it is also the body of the release page.
Running the workflow by hand only builds these files and does not publish a release.

### Update signing

Installed apps read `latest.json` from the newest release and accept an update only when it is signed with the key whose public half is in `crates/crewdeck-app/tauri.conf.json`.
The private key and its password are the repository secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
Only the `Sign the update files` step of the `sign` job gets them, after all packages are built, and only for a pushed `v*` tag in this repository.
The next step checks each signature against the public key in the app before it writes `latest.json`, so a wrong key stops the release.

`scripts/release-updates.mjs` does the signing and writes the file.
Its tests make their own throwaway keys.

If the private key is lost, installed apps cannot accept further updates and must be installed again by hand.

### The start script of the AppImage

The start script `AppRun` comes from linuxdeploy and begins with `/usr/bin/env`.
When an older crewdeck AppImage starts the new one after an update, `env` gets the old AppImage's libraries and can fail before the script runs.
`npm run bundle` therefore ends with `scripts/repair-appimage.mjs`: the script then begins with `/bin/bash` and first drops the library folders of any AppImage from `LD_LIBRARY_PATH`.
Packaging stops with an error when `AppRun` is missing, is not the script that linuxdeploy writes, or did not get the repair.

The app itself keeps the AppImage's `LD_LIBRARY_PATH`, because the WebKit helper programs of its window need it.
Every other program that crewdeck starts must get the user's own value, and must not get the AppImage's `PYTHONHOME`, which stops every Python program.
Pass each new `Command` to `clean_program_env` from `crewdeck-types`, which does both.
The functions of `crewdeck-process` already do this for the programs they start.

### Tests of the release scripts

The tests of both scripts run in CI.
They need the UI packages from `npm ci` in `ui/` and `squashfs-tools`; run them from the repository root:

```sh
node --test scripts/*.test.mjs
```

## Contract

The JSON Schema in `contract/crewdeck.schema.json` is the published contract between Rust and the UI.
It also holds `HookMessage`, the format of the [hook messages](hooks.md) for other systems.
It also holds `CoreRequest`, the typed list of requests to the core, each with its own id and the id of the device that sends it, and `CoreReply`, the answer to one.
`Core::act` in `crewdeck-core` is the one place that carries out these requests.
The app's window reaches it through the `request` command and `Core::answer`; `crewdeck-cli` reaches it through the door, the loopback server that `Door` opens, and `Core::carry_out`, which carries out each request id once.
Another computer comes in through `crewdeck-cli connect` and the door's `/link` route, which answers the questions in `LinkAsk`: what the computer is, whether something changed, any `CoreRequest`, how the app's updater stands or that it should start, and the steps of a [live copy](live-copy.md) in `CopyAsk`.
The question about the updater is also asked when the connection versions differ, so `LinkHello`, `LinkAsk::Update` and its answer must keep their form in every version; the tests in `crates/crewdeck-core/src/computers/wire.rs` hold them to it.
The window of this computer sends such a request with the Tauri command `request_on_computer`; `core.tsx` gives each part of the UI the right computer.
A message to the assistant there goes through `send_to_computer` instead, which keeps it until that computer takes it.
`AllComputers` in `crewdeck-core` does the work that can involve two computers, such as changing the computer of a project.
Requests that only concern the window or this computer, such as key bindings and the list of other computers, stay Tauri commands of the app, so another computer cannot send them.
So does [moving a task straight to a computer](move-to-a-computer.md): `Computers` in `crewdeck-core` carries it out from the window's side and sends the `CoreCommand::DirectMove` steps to the computers on both ends.
Everything that reaches another computer must first ask `RemoteAccess::require`, which knows whether [an administrator turned it off](remote-access.md).
`SshSetup::ready` does that for every connection from here, the door for every request from another computer, `Computers::end` for both ends of a move straight to a computer, and `needs_remote_access` names the other requests, such as the ones that move a task through GitHub.
To add a request, add it to `CoreCommand`, carry it out in `Core::act`, and say in `Look::after` whether it changes something and what a repeat shows.
`PhoneRequest::of` names the only requests that a phone may send, and a new request is closed to phones until it is added there.
A phone may answer a card with `AnswerCard` only when `CardPurpose::needs_proof` is false; a merge or a permission needs `AnswerWithProof`, which carries a fresh Face ID or fingerprint proof.
Never edit generated files in `contract/` by hand.
Wire names are camelCase.
Enum tags are `type` for events and `kind` for card shapes and core requests; a core request keeps its fields under `input`.
