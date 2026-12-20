# crewdeck

crewdeck is a desktop AI studio for supervised software work.
You talk to one assistant.
It plans the work and hands tasks to crewmate coding agents, each in its own git worktree.
Work comes back as cards: a decision to make, a permission to approve, or a result to review.
In v0.1, the assistant and crewmates run through the Devin CLI.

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

For Devin, Settings > Agents can show the program crewdeck will launch and the install or sign-in command needed.
[The user guide](docs/guide.md#first-start-and-signing-in-devin) explains how crewdeck finds the Devin CLI and checks sign-in.

Read [the user guide](docs/guide.md) for the full first run, card shortcuts, review, landing, crash recovery, and known limits.

## Command line

crewdeck also has a headless CLI for running and controlling the same core.
See [the CLI reference](docs/cli.md).

## What workers can read

crewdeck can only mediate reads that the agent asks it about.
A builder crewmate can read, grep and glob inside its own task worktree without asking.
Secret stores are always refused without a card: SSH, AWS, GitHub CLI, Google Cloud, Azure and Docker credentials, the agent credential stores `~/.codex/auth.json`, `~/.claude/.credentials.json` and the Devin `credentials.toml`, the home-folder copies of `.netrc`, `_netrc`, `.git-credentials`, `.npmrc` and `.pypirc`, OS keychain stores, and crewdeck's own data folder outside the task worktree.
This holds even when an environment variable such as `AWS_SHARED_CREDENTIALS_FILE`, `AWS_CONFIG_FILE`, `GH_CONFIG_DIR`, `CLOUDSDK_CONFIG`, `AZURE_CONFIG_DIR`, `DOCKER_CONFIG`, `NETRC`, `XDG_CONFIG_HOME`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `XDG_DATA_HOME` or `APPDATA` points such a store inside the task worktree, and a content search over a folder that contains one is refused too.
A file named `.npmrc`, `.yarnrc.yml`, `.pypirc`, `.netrc` or `.git-credentials` outside those secret stores, including inside the worktree, asks you with a card that shows the exact resolved path.
The file that `NPM_CONFIG_USERCONFIG` points to also asks you, even when it is inside the worktree.
Any file named `.env` or matching `.env.*` is always refused without a card, even inside the worktree.
A content search over a folder that contains such an env file is refused too, because the search would show its contents.
A content search over a folder that contains one of these package-manager credential files asks you with a card instead.
A file name search does not show file contents and can run inside the worktree.
Any other read outside the worktree asks you with a card that shows the exact resolved path.
Devin shell commands, edits and web fetches ask as before.
Review crewmates keep their own stricter read rule.
A shell command that plainly names a secret path is refused when it reaches a permission card.
This check is best effort, and nested or expanded forms it cannot see still reach a permission card.
Devin builders always start in normal permission mode, even when your Devin configuration or environment chooses another mode.
An agent's own user or project configuration can approve tools without asking crewdeck.
Permission allow rules, skills with `allowed-tools` or permission `allow` rules, and `PermissionRequest` hooks can bypass crewdeck.
When a task worktree contains project Devin hooks or permission allow rules, a project skill that approves tools, or project Claude settings with allow rules, crewdeck adds one warning to the task activity.
Run `devin skills list` to check your skills; the `/hooks` command in a Devin session shows the loaded hooks.
Codex shell commands are not confined by crewdeck.
Claude builders ask crewdeck before reads, searches and shell commands.
Claude builders load the user's and the project's Claude settings, and those settings can allow reads or sandboxed shell commands without asking crewdeck.

Known limits:

- Other files that might hold secrets, beyond the listed secret stores, `.env` files and package-manager credential files, are not specially protected inside the worktree.
- Worktree files named `_netrc` or `.yarnrc` are not specially protected.
- npmrc files named through `npm_config_userconfig`, `NPM_CONFIG_GLOBALCONFIG` or `npm_config_globalconfig` are not specially protected.
- `AWS_WEB_IDENTITY_TOKEN_FILE`, `GOOGLE_APPLICATION_CREDENTIALS`, `CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE`, `AZURE_CLIENT_CERTIFICATE_PATH` and `AZURE_FEDERATED_TOKEN_FILE` targets inside the worktree are not specially protected.

## Project status and safety

crewdeck is at an early stage.
The packages are not signed with a developer certificate yet, so each platform can show an install warning.
The known limits are collected in [the user guide](docs/guide.md#known-limits).

## Development

Developer setup, repository layout, build steps, and check commands live in [docs/development.md](docs/development.md).
