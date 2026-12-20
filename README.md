# crewdeck

crewdeck is a desktop AI studio for supervised software work.
You talk to one first mate.
It plans the work and hands tasks to crewmate coding agents, each in its own git worktree.
Work comes back as cards: a decision to make, a permission to approve, or a result to review.
In v0.1, the first mate and crewmates run through the Devin CLI.

![crewdeck main screen with a merge decision card](docs/images/crewdeck-main-decision.png)

## Quick start

1. Install crewdeck with [the install guide](docs/install.md).
2. Make sure `git --version` works in a terminal.
   The install guide has [per-platform Git installation notes](docs/install.md#other-software-needed).
3. Install the [Devin CLI](https://docs.devin.ai/cli) and sign in with `devin auth login`.
4. Open crewdeck, then open Settings with Ctrl+, on Linux or Windows, or Cmd+, on macOS.
5. In Projects, add a folder that is a git repository.
6. Close Settings, type a task in the input pill, and press Enter.
7. Answer the cards that appear.
   When the work is finished, the merge card offers Land or Discard.

If crewdeck reports that `devin` is missing even though `devin auth login` works in a terminal, the app may not have the terminal's `PATH`.
On macOS, close crewdeck and reopen it with `/Applications/crewdeck.app/Contents/MacOS/crewdeck`.
Keep the terminal open while using crewdeck.
[The user guide](docs/guide.md#if-crewdeck-cannot-find-devin) covers the same recovery for Linux desktop launchers.

Read [the user guide](docs/guide.md) for the full first run, card shortcuts, review, landing, crash recovery, and known limits.

## Command line

crewdeck also has a headless CLI for running and controlling the same core.
See [the CLI reference](docs/cli.md).

## Project status and safety

crewdeck is at an early stage.
The packages are not signed with a developer certificate yet, so each platform can show an install warning.
The known limits are collected in [the user guide](docs/guide.md#known-limits).

## Development

Developer setup, repository layout, build steps, and check commands live in [docs/development.md](docs/development.md).
