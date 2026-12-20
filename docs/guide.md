# crewdeck user guide

This guide is for a first-time user.
It follows the app as it works in v0.1.

## Install

Install crewdeck with [the install guide](install.md).
It covers Linux, macOS, and Windows packages.
It also explains the unsigned-package warnings on each platform.

crewdeck needs the system `git` command for project work.
Install Git and make sure `git --version` works in a terminal, as described in [the install guide](install.md#other-software-needed).

crewdeck also needs the Devin CLI for the first mate and crewmates in v0.1.
Install it from the [Devin CLI quickstart](https://docs.devin.ai/cli) if it is not already installed.

## First start and signing in Devin

Open crewdeck.
The first screen has one input pill at the bottom.
Until you add a project, the pill says `Add a project to start`.

Before the first task, sign in to Devin on the same computer:

```sh
devin auth login
```

The command opens a browser sign-in flow or prints what to do next.
When it finishes, return to crewdeck.

Open Settings with Ctrl+, on Linux or Windows, or Cmd+, on macOS.
You can also use the gear button at the top right.
Open the Agents section.
crewdeck checks Devin, Claude, and Codex there.

The Devin row shows the exact `devin` program crewdeck will launch when the program is found.
crewdeck uses `devin auth status` and the result of its agent startup check.
It shows `Signed in` or `Not signed in` when those checks give a clear answer.
If they do not, the row shows `Unknown` or `Couldn't check` instead of guessing.
When the row reports `Not signed in`, it shows the `devin auth login` command with a copy button.
When `devin` is missing, the row says it was not found and shows the install command with a copy button.

If Devin is not signed in, the first session cannot start.
Your message comes back as a note card with a `devin sign-in required` reason.
Run the sign-in command in a terminal, finish the browser sign-in, and send the task again.

If the first mate still cannot start, the note card gives the reason.
After fixing that cause, send the task again or restart crewdeck.

### How crewdeck finds agent programs

crewdeck first looks for each agent program on the `PATH` it inherited when the app started.
On Linux and macOS, it then starts the user's shell as an interactive login shell and reads its `PATH` when a program is still missing.
A successful answer is cached while crewdeck stays open.
If a program is still missing, crewdeck checks the usual install folders.
On Linux and macOS these include `~/.local/bin`, `/opt/homebrew/bin`, and `/usr/local/bin`.
On Windows these are the usual user and system install folders for Devin and Node.js.
The same lookup covers `devin` and the `npx` and `node` programs used by the Claude and Codex adapters.

This means crewdeck can be opened from Finder, the Dock, or a Linux desktop launcher even when that app receives a short system `PATH`.
When a program is found, the Agents section shows its resolved path, so you can see exactly which binary crewdeck will start.

### Claude and Codex

You do not need Claude or Codex for crewdeck v0.1.
The first mate and every crewmate use Devin in this version.

The Agents section can still check Claude and Codex.
Their sign-in commands are:

```sh
claude auth login
codex login
```

Claude has two sign-in choices in Settings.
`Claude subscription` uses your Claude Code login.
`Anthropic API key` uses a key you paste into crewdeck.
The key is kept only in the computer's credential store and is not shown again.
The sign-in check cannot prove that a saved API key is valid.
A bad key is found only on first real use.

The Agents section also has model pickers.
In v0.1 these choices are saved, but crewdeck still starts the first mate with Devin's default model and builder crewmates with the `swe-2` model.

## Adding a project

A project is a folder on this computer that is a git repository.

1. Open Settings.
2. Open the Projects section.
3. Type the repository path, or choose `Choose folder` and pick it.
4. Choose `Add`.

If the folder is inside a repository rather than at its root, crewdeck uses the repository root.
The project then appears in the Projects list.

Removing a project only removes it from crewdeck.
It never deletes the folder or any files.
crewdeck refuses to remove a project that still has open tasks.

The input pill has no project picker and does not show which project will receive the task.
When you have more than one project, name the project in the task text so the first mate does not have to guess.
The task key on cards and the board starts with a short form of the project name.
Check that key when work starts.
If the first mate chooses the wrong project, send a correction at once and name the right project.

## Talking to the first mate

Type in the input pill and press Enter or the send button.
For example:

```text
Add a small command line utility that prints the project name, with tests.
```

The first mate reads the request, plans the work, and starts one or more crewmates.
Each crewmate works in its own git worktree on its own branch.
You do not need to create or clean up those worktrees yourself.

The first mate does not edit files or run shell commands itself.
It delegates that work to crewmates.

The latest exchange with the first mate appears above the input pill.
This is not a full chat history.
After a reply is handled, the line disappears after thirty minutes.

You can send more direction as another message while work is running.
Write plainly and include the project name when it matters.
Cards are still the place for decisions.

## Cards and how to answer them

Cards are how crewdeck asks for attention.
They appear in the center of the main screen.
A card shows its kind at the top left: `NOTE`, `DECISION`, `PERMISSION`, or `MERGE`.

When several cards are open, the pager under the card shows the position and total.
Use the `<` and `>` buttons to move through them.
`N NEW` means N cards in the deck have not been shown yet.
The small down-arrow button puts the current card aside by moving it to the end of the deck.
The expand button maximizes the card.
Escape restores or closes the overlay.

On Linux and Windows, card shortcuts use Ctrl.
On macOS, use Cmd for the same shortcuts, even though the buttons still show `Ctrl`.

### Note cards

A note card tells you something.
Receipts after landing or discarding work are note cards.

Choose `Got it` or press Ctrl+1 to acknowledge it.

### Decision cards

A decision card asks a question with two or more options.
Choose a button or press its shortcut.

When an option is recommended, Ctrl+1 is that option.
If no option is marked recommended, Ctrl+1 is the first option.
The remaining options are numbered in order.
The buttons are laid out with the highest number on the left and Ctrl+1 on the right.

Decision and merge cards have an optional `anything to add?` field.
Text you enter there is sent with your answer.
Permission cards do not have this field.

### Permission cards

A permission card appears when a crewmate asks to do something that needs your approval.
Read the body before answering.
It can show the tool kind, the command, and the file locations reported by the agent.

Choose `Allow once` to allow only that action.
Choose `Reject` to refuse it.
There is no always-allow choice in crewdeck.

Be especially careful with shell commands.
crewdeck shows the command on the card, but it does not check every path inside a shell command.
See [What workers can read](#what-workers-can-read) before approving access outside the project.

### Merge cards

A merge card appears when finished work is ready to leave its task branch.
It summarizes the commits, files, branch, and head commit.
When independent review ran, the card starts with the review summary.

Before choosing, you can inspect the committed work with git in the project repository.
Use the branch name shown on the card:

```sh
git log --stat <target-branch>..<task-branch>
git diff <target-branch>...<task-branch>
```

The usual choices are `Land` and `Discard`.
The first mate carries out the choice after you answer.
If the first mate is down, your stored answer waits and is carried out when it is back.
See [Landing locally and GitHub](#landing-locally-and-github) before choosing.

### Keyboard shortcuts

| Shortcut | Action |
|---|---|
| Ctrl+1 to Ctrl+9 | Answer the visible card with that numbered option |
| Ctrl+Shift+] | Show the next card |
| Ctrl+Shift+[ | Show the previous card |
| Ctrl+B | Open or close the task board |
| Ctrl+L | Focus the task input |
| Ctrl+, | Open Settings on Linux and Windows |
| Cmd+, | Open Settings on macOS |
| Escape | Close an overlay or Settings, or remove focus from an input |

## The task board and activity feed

The task board shows all tasks.
Open it with Ctrl+B or the board button at the top right.

Tasks are grouped as:

- `Waiting on you`: the task needs your attention.
- `Working`: a crewmate is actively working.
- `Queued`: work is accepted but not running yet.
- `Done`: finished, failed, or cancelled work.

The right edge has a small Tasks dock.
It shows the waiting and working counts.
Click it to expand a compact task list without opening the full board.
Done tasks are counted there but not listed.

The left edge has the Activity dock.
It shows recent events such as task creation, cards, answers, crewmate starts, reviews, merges, and stops.
Click it to expand the feed.
The most recent event stays visible in the collapsed dock.

## Review

Each project has a care level.
New projects use `Default` care.

Under `Default` care, finished work needs an independent review before crewdeck offers it for landing.
crewdeck starts a review crewmate, which is a second Devin session using a different model from the builder.
The review must match the exact commit being offered.
crewdeck checks the same requirement again before carrying out Land.

Under `Quick` care, this independent review is skipped.

The reviewer only gives an opinion.
The first mate decides what to do with it.
A `needs changes` review does not force changes by itself, but the first mate is told to weigh the findings.

Reviews time out after thirty minutes without a verdict.
If automatic model selection cannot find a reviewer model different from the builder model, the review does not run and the task stays open.
You can pin a different reviewer model or switch the project to Quick care.
Replace `opus` in the example with a model from the [Devin model list](https://docs.devin.ai/cli/models) that is not `swe-2`.

Care and reviewer model settings are command-line only in v0.1.
The examples use `crewdeck-cli` as the command name.
That works when the `.deb` package puts it on `PATH`, or after the optional PATH setup in [the install guide](install.md#headless-cli).
Otherwise start the same commands with the program for your package:

- Linux AppImage: `./squashfs-root/usr/bin/crewdeck-cli` after extracting the AppImage, while the terminal is in the folder that contains `squashfs-root`.
- macOS: `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli`.
- Windows PowerShell: `& "$env:LOCALAPPDATA\crewdeck\crewdeck-cli.exe"`, where the initial `&` is PowerShell's command operator.

The exact install locations and setup steps are in [the install guide](install.md#headless-cli).

```sh
crewdeck-cli care --project /path/to/repo quick
crewdeck-cli care --project /path/to/repo default
crewdeck-cli reviewer-model --project /path/to/repo opus
crewdeck-cli reviewer-model --project /path/to/repo auto
```

Without `--data-dir`, these commands use the normal desktop data folder.
They need a running `crewdeck-cli run` core on that same data folder.
They do not work while the desktop app owns that folder.

To change the settings used by the desktop app:

1. Close crewdeck.
2. Start the CLI core in one terminal.
   Use `crewdeck-cli run` when the CLI is on `PATH`.
   Otherwise add `run` after the platform-specific program shown above, for example `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli run` on macOS.
3. Run the setting command in a second terminal with the same platform-specific program.
4. Stop the CLI core with Ctrl-C and reopen crewdeck.

If you use a custom data folder, pass the same `--data-dir <data>` to `run` and to the setting command.
See [the CLI guide](cli.md) for the full process model.

### What the reviewer can see

The reviewer receives the task brief, commit log, changed file list, and diff for the exact commit range.
crewdeck also creates a detached checkout of the builder's commit.

The reviewer can read files in that checkout and read the diff file.
It cannot edit files, commit, push, use shell commands, or use web search or fetch.
Other reads outside the checkout and diff are refused.
It reports one verdict with findings through crewdeck's review tool.

## Landing locally and GitHub

### Land

`Land` is for finishing work in the local repository checkout.
It fast-forwards the branch the task started from to the task branch head.
It then removes the task worktree and task branch.

Landing only works as a fast-forward.
If the target branch moved after the task started, the merge card offers only `Discard` until the crewmate rebases the task branch and the first mate posts a fresh card.
Landing also refuses when the target checkout has uncommitted changes to tracked files, or when landing would overwrite or remove an untracked or ignored file there.

After a successful Land, the work is in the target branch on this machine.
The task worktree and task branch are gone.
The landed commits are also kept at `refs/crewdeck/kept/<task-id>`.

### Discard

`Discard` removes the task worktree and task branch without merging them.
The task is then done as discarded.

The work is not lost.
crewdeck keeps it at `refs/crewdeck/kept/<task-id>`.
For Discard, tracked changes and new non-ignored files are saved there as a snapshot commit.
Ignored files are never saved in the kept ref.
They are deleted with the worktree.

### Recovering a discarded task with git

Open a terminal in the project repository.
First inspect the kept ref:

```sh
git log --stat refs/crewdeck/kept/<task-id>
```

Replace `<task-id>` with the task id shown in the receipt card.
The full ref is also shown in that card.

To recover the work onto a normal branch:

```sh
git switch -c crewdeck-recovered-<task-id> refs/crewdeck/kept/<task-id>
```

The files are now checked out on the recovery branch.
You can inspect them, merge that branch, cherry-pick its commits, or copy what you need.
Use a branch name you like; the example above is only a suggestion.

### GitHub pull requests

crewdeck v0.1 does not wire its GitHub pull request merge automation into the running app or CLI.
The running product does not create or answer its own GitHub merge cards.

A crewmate can still use `git` or the `gh` command as ordinary work when you ask for that and approve the permission cards.
That kind of pull request is then managed outside crewdeck's built-in merge flow.

## What workers can read

The first mate does not read or edit project files itself.
It plans, delegates, posts cards, and reads crewdeck state.

A builder crewmate works in its own task worktree.
Devin builders are configured to ask before running a command or writing or editing a file.
Those requests become permission cards.
Read each permission card before allowing it.
Project agent configuration, including `.devin` files, can approve some tools before crewdeck is asked.
Project or user agent hooks and skills can run or approve actions outside the crewdeck card flow.
A permission card is a checkpoint, not a complete safety boundary.

Ordinary reads, searches, and web access do not produce permission cards in v0.1.
crewdeck also does not enforce a general worktree-only read boundary for builders.
Secret files are not specially blocked by crewdeck for builders in v0.1.
Do not rely on crewdeck to keep credentials, keys, browser data, or other secrets away from a builder.
Do not allow a permission request that would expose credentials, keys, browser data, or other secrets.
Shell commands are not path-checked by crewdeck, even when the command is shown on the card.

Review crewmates are stricter.
They can read only the review checkout and its diff, and they cannot use shell commands or web access.
Read and search actions outside those paths are refused without a user card.
Other file and system actions are refused as well, except for crewdeck's review reporting tool.

## What happens after a crash

If crewdeck or the computer stops, reopen crewdeck on the same data folder.
Tasks, cards, stored answers, and queued messages are kept in the database.
Every committed write is synced to disk before crewdeck moves on.

The first mate resumes its stored session when possible.
If it cannot, it starts fresh with a summary of the open tasks and cards.

Builder crewmates are resumed when possible.
If a builder cannot be resumed, crewdeck starts a replacement only when it is safe to repeat the work.
Otherwise the builder is marked stopped with the reason, and the first mate is told.

Review crewmates are never resumed.
An interrupted review is marked stopped, and a fresh review is needed.

A message that was being handled when crewdeck stopped is delivered once more.
The agent is told that an earlier attempt did not finish, so it can check what already happened before repeating work.

A stored merge answer is carried out once, even if the stop happened in the middle of the merge.
Open permission requests are expired because the waiting agent process is gone.
The card says the crewmate will ask again if it still needs the permission.

If the database is damaged, crewdeck reports that when it opens and leaves the file untouched.

Only one running app or CLI core can own a data folder at a time.
A second app shows a notice with a retry button.
A second `crewdeck-cli run` exits with an already-running error.

## Known limits

- There are no numbered releases yet, so packages come from Bundles workflow artifacts.
- The packages are not signed with a developer certificate yet.
- The macOS app is ad-hoc signed but not Developer-ID signed or notarized.
- The Windows installer is unsigned, so SmartScreen can warn.
- In v0.1, the first mate and every crewmate use Devin.
- Claude and Codex can be checked in Settings, but they do not run crewdeck work in v0.1.
- Agent model choices in Settings are saved, but v0.1 still uses Devin's default first mate model and `swe-2` for builder crewmates.
- Automatic GitHub pull request merge cards are not wired into the running app or CLI in v0.1.
- The input pill has no project picker and does not show which project will receive the task.
- Care and reviewer model settings are command-line only.
- Only the Debian package puts `crewdeck-cli` on `PATH`; the other packages carry it inside the application package.
- Finishing locally does not support task worktrees with git submodules or a non-ignored embedded git repository.
- Land only fast-forwards the target branch.
- Land refuses when the target checkout has uncommitted changes to tracked files.
- Land refuses when it would overwrite or remove an untracked or ignored file in the target checkout.
- Ignored files are never copied to kept refs and are removed with the task worktree.
- Reviews stop without a verdict after thirty minutes.
- If no different reviewer model is available, Default care cannot start the review and the task stays open.
- If reviewer startup is interrupted after the cloud review session is created and both close attempts fail, v0.1 can leave the cloud session untracked.
- Quitting crewdeck while a reviewer is still starting can leave its review checkout, diff file, and temporary reviewer state folder behind.
- Builder file reads and searches are not confined to the task worktree by crewdeck in v0.1.
- Ordinary builder reads, searches, and web access do not produce permission cards in v0.1.
- Shell commands are not path-checked by crewdeck, so command permission cards need careful review.
- Land and Discard are carried out by the first mate.
  If it is down, the stored answer waits until it is back.
- Rare partial cleanup of a task worktree can leave files behind.
  The kept ref still preserves the work, but the leftover files can need manual git cleanup.
- If crewdeck stops at the exact moment a merge is refused, the refusal note card can be missing.
  The first mate is still told.
- A message cut off after it started work can produce a `The first mate could not handle this` card instead of a `The first mate hit an error during this work` card.
- Project agent configuration, hooks, or skills can approve or run some builder tools without a crewdeck permission card.
- In Claude API-key mode, the sign-in check cannot prove that the key is valid; a bad key is found only on first real use.
- Only one app or CLI core can own a data folder at a time.

## CLI

crewdeck has a headless command line interface.
It can run the same core without a window and can send messages, answer cards, list tasks and cards, set care, and pin the reviewer model.
The `.deb` package installs `crewdeck-cli` on `PATH`.
On macOS, use `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli`.
On Windows PowerShell, use `& "$env:LOCALAPPDATA\crewdeck\crewdeck-cli.exe"`.
On Linux with the AppImage, extract it and use `./squashfs-root/usr/bin/crewdeck-cli` from the folder that contains `squashfs-root`.
[The install guide](install.md#headless-cli) gives the exact setup steps.

The full reference is [the CLI reference](cli.md).
The most important process rule is that `crewdeck-cli run` owns the data folder and must stay running while control commands are used.
`tasks`, `task`, and `cards` are read-only and also work while the desktop app owns the folder.
`say`, `answer`, `care`, and `reviewer-model` need the running CLI control API, so they do not work while the desktop app owns the folder.
