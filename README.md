# crewdeck

crewdeck is a desktop AI studio for supervised software work.
You talk to one assistant.
It plans the work and hands tasks to crewmate coding agents, each in its own git worktree.
Work comes back as cards: a decision to make, a permission to approve, or a result to review.
The assistant runs through the Devin CLI, and each project chooses Devin, Claude, or Codex for its builder crewmates.

![crewdeck main screen with a merge decision card](docs/images/crewdeck-main-decision.png)

## Quick start

1. Download the installer for your platform from the [latest release](https://github.com/mituso89/crewdeck/releases/latest) and install it with [the install guide](docs/install.md).
   [The v0.2.0 release notes](docs/releases/v0.2.0.md) list what is in this release.
2. Make sure `git --version` works in a terminal.
   The install guide has [per-platform Git installation notes](docs/install.md#other-software-needed).
3. Install the [Devin CLI](https://docs.devin.ai/cli) and sign in with `devin auth login`.
4. Open crewdeck, then open Settings with Ctrl+, on Linux or Windows, or Cmd+, on macOS.
5. In Projects, add a folder that is a git repository.
6. Keep the project's crew agent as Devin, or choose Claude or Codex.
   Before choosing one of those, sign in to it and install [the other software it needs](docs/install.md#other-software-needed).
7. Close Settings, type a task in the input pill, and press Enter.
8. Answer the cards that appear.
   When the work is finished, the merge card offers Land or Discard.

On Linux and macOS, Codex builders run in a sandbox that crewdeck configures.
On Windows, Codex builders are not sandboxed by default: permission cards are the only check, and an allowed command runs with your full user access.
On every platform, rules in your Codex configuration (`~/.codex/rules`) can still run commands without asking crewdeck.
[The user guide](docs/guide.md#claude-and-codex) lists the model each crew agent uses and what to know before choosing Claude or Codex.

For Devin, Settings > Agents can show the program crewdeck will launch and the install or sign-in command needed.
[The user guide](docs/guide.md#first-start-and-signing-in-devin) explains how crewdeck finds the Devin CLI and checks sign-in.

Read [the user guide](docs/guide.md) for the full first run, card shortcuts, review, landing, crash recovery, and known limits.

## Devin cloud workers

A project can run its Devin builder crewmates in Devin's cloud instead of on this computer; see [the user guide](docs/guide.md#devin-cloud-workers).

## Command line

crewdeck also has a headless CLI for running and controlling the same core.
See [the CLI reference](docs/cli.md).

## What workers can read

Read [the user guide](docs/guide.md#what-workers-can-read) for the builder read rules and known limits.

## Project status and safety

crewdeck is at an early stage.
The packages are not signed with a developer certificate yet, so each platform can show an install warning.
The known limits are collected in [the user guide](docs/guide.md#known-limits).

## Development

Developer setup, repository layout, build steps, and check commands live in [docs/development.md](docs/development.md).
