# crewdeck user guide

This guide is for a first-time user.
It follows the app as it works in v0.2.

## Install

Install crewdeck with [the install guide](install.md).
It covers Linux, macOS, and Windows packages.
It also explains the unsigned-package warnings on each platform.

crewdeck needs the system `git` command for project work.
Install Git and make sure `git --version` works in a terminal, as described in [the install guide](install.md#other-software-needed).

crewdeck needs the Devin CLI for the assistant, for Devin builder crewmates, and for reviews of Claude and Codex work.
Install it from the [Devin CLI quickstart](https://docs.devin.ai/cli) if it is not already installed.
A project can instead use Claude or Codex for its builder crewmates; before choosing it, sign in to that agent and install the software listed in [the install guide](install.md#other-software-needed).

## First start and signing in Devin

Open crewdeck.
The first screen has one input pill at the bottom.
Until you add a project, the pill says `Add a project to start`.
Click it, or press Tab until it is focused and then Enter, to open Settings at the Projects section.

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

If the assistant still cannot start, the note card gives the reason.
After fixing that cause, send the task again or restart crewdeck.

### How crewdeck finds agent programs

crewdeck first looks for each agent program on the `PATH` it inherited when the app started.
On Linux and macOS, it then starts the user's shell as an interactive login shell and reads its `PATH` when a program is still missing.
A successful answer is cached while crewdeck stays open.
If a program is still missing, crewdeck checks the usual install folders.
On Linux and macOS these include `~/.local/bin`, `/opt/homebrew/bin`, and `/usr/local/bin`.
On Windows these are the usual user and system install folders for Devin and Node.js.
The same lookup covers `devin`, the `npx` and `node` programs used by the Claude and Codex adapters, and the `gh` program used by projects that finish with a [pull request](#pull-request).

This means crewdeck can be opened from Finder, the Dock, or a Linux desktop launcher even when that app receives a short system `PATH`.
When a program is found, the Agents section shows its resolved path, so you can see exactly which binary crewdeck will start.

### Claude and Codex

The assistant always uses Devin.
Each project chooses the agent for its builder crewmates in Settings > Projects.
[Review](#review) explains which agent reviews the work.
New projects use Devin.
A project can use Claude or Codex when that agent is installed and signed in.

The Agents section checks Claude and Codex.
Both checks start an adapter through `npx`, so they need Node.js: version 22 or newer for Claude, and version 20 or newer for Codex.
crewdeck finds `node` as described in [How crewdeck finds agent programs](#how-crewdeck-finds-agent-programs).
When an adapter does not start and that Node.js is too old, the row says which version it found, where it is, and which version the adapter needs.
Install a newer Node.js from [nodejs.org](https://nodejs.org), put it first on your `PATH`, and restart crewdeck.

The Claude and Codex sign-in commands are:

```sh
claude auth login
codex login
```

Claude workers always use your Claude Code account sign-in.
crewdeck does not use a saved Anthropic API key for Claude workers.
If you saved a key in an earlier version, Settings > Agents says that it is no longer used and offers Remove.
Claude builder commands are guarded like Devin builder commands, by permission cards and the secret-file guard described in [What workers can read](#what-workers-can-read).
Claude workers load your own and the project's Claude settings, and those settings can approve tools without asking crewdeck.
One risk remains: a command could read the Claude login token from the running Claude process.
Use Claude crews only on projects you trust.

The Agents section also has model pickers.
In v0.2 these choices are saved, but crewdeck does not use them for the assistant or crewmates.
The assistant uses Devin's default model.
Local Devin builders use `swe-2`, Claude builders use `opus`, and Codex builders use `gpt-6-luna` when the account offers it and the Codex default model otherwise.

## Adding a project

A project is a folder on this computer that is a git repository.

1. Open Settings.
2. Open the Projects section.
   Before the first project, choosing `Add a project to start` in the input pill does steps 1 and 2 at once.
3. Type the repository path, or choose `Choose folder` and pick it.
4. Choose `Add`.

If the folder is inside a repository rather than at its root, crewdeck uses the repository root.
The project then appears in the Projects list.

Each project row has a `Crew agent` choice: Devin, Claude, or Codex.
This choice applies to new builder crewmates for that project.
The assistant still uses Devin.
The model each agent's builders use is listed in [Claude and Codex](#claude-and-codex).
When Codex is chosen, its builder shell commands are not confined by crewdeck.
The row also shows the sign-in or install status for the chosen agent.
A task keeps the agent of its first builder for every later builder, even if the project setting changes later.

The `Finish` choice on the row is `Land here` or `Pull request`.
`Land here` is the default and pushes nothing.
With `Pull request`, crewdeck pushes each finished task branch to GitHub and opens a pull request; read [Pull request](#pull-request) before you choose it.

Removing a project only removes it from crewdeck.
It never deletes the folder or any files.
crewdeck refuses to remove a project that still has open tasks.

The input pill has no project picker and does not show which project will receive the task.
When you have more than one project, name the project in the task text so the assistant does not have to guess.
The task key on cards, on the board, and in the assistant's replies starts with a short form of the project name.
Check that key when work starts.
If the assistant chooses the wrong project, send a correction at once and name the right project.

## Devin cloud workers

By default every crewmate runs on this computer.
A project can instead run its Devin builder crewmates in Devin's cloud.
Only Devin runs in the cloud, so this choice is there only while the project's crew agent is Devin.
Choosing Claude or Codex sets the project back to local builders.
A task that started with a Claude or Codex builder keeps running on this computer, even if its project later moves to Devin's cloud.
To turn it on, open Settings, open the Projects section, and choose `Devin cloud` on the project's row, or run `crewdeck-cli worker-location --project <dir> cloud`.
Choose `Devin local` to run builders on this computer again.

Cloud workers need the project's `origin` remote to be a GitHub repository that is connected to your own Devin organization.
They also need the base branch pushed to `origin`, because the cloud machine starts from what is on the remote.
crewdeck checks both before starting a cloud worker and refuses with a clear message when either is missing.
If Devin is not signed in, crewdeck also refuses and tells you to run `devin auth login`.

A cloud worker gets no crewdeck tools and no crewdeck permission cards; it acts inside its cloud machine on its own.
crewdeck does not choose its model; Devin's cloud does.
crewdeck tells it to commit its work on the task branch `crewdeck/task/<id>` and push that branch to `origin`, and not to open a pull request.
When the worker finishes a turn, crewdeck fetches that branch into the local task worktree and adds one line to the worker's report saying what came back.
From there review, the merge card, and Land work as with a local worker.

When the assistant settles the task as done, crewdeck first fetches the branch again, so work that did not come back earlier is not lost.
If the fetch keeps failing, or the branch on `origin` was rewritten in a way crewdeck did not ask for, the task stays open, its worktree is kept, and the assistant gets the reason.
Land merges exactly the commit shown on the merge card and does not fetch again.
Land, Merge, Discard, and Stop leave the pushed task branch on `origin`; delete it there yourself when you no longer need it.
When the project finishes with a pull request, crewdeck opens it from the branch the cloud worker already pushed.

If the task already has earlier work, a new cloud worker continues it, so those commits must be on `origin` too.
crewdeck fetches the task branch before it starts the new worker, and it also takes over a rebase that it asked the earlier worker for.
The same fetch happens when you switch the project back to `Devin local` and a local worker continues a cloud worker's task.
If the fetch fails, crewdeck does not start the new worker and the assistant gets the reason.

When another task lands first, the target branch moves and the next cloud task needs a rebase.
crewdeck then gives the assistant the exact commit to rebase onto, and the cloud worker rebases its task branch and pushes it again with `--force-with-lease`.
The cloud worker can only rebase onto commits that are on `origin`.
Land only changes the target branch on this computer, so crewdeck checks this first and the assistant asks you to push the target branch when it is needed.
crewdeck accepts a rewritten task branch only after it asked for a rebase and only when the task worktree has no uncommitted changes.
It first keeps the old commits at `refs/crewdeck/kept/<task-id>`.
Any other rewritten task branch is left on `origin`, and the worker's report says so.
crewdeck does not settle the task as done or start a new worker for it until that branch contains the local commits again.

Cloud sessions bill your Devin organization.
Closing crewdeck does not stop a running cloud session; the cloud machine keeps working, and crewdeck tries to load the cloud session again when it reopens.
If crewdeck cannot load it, it never starts another cloud worker by itself, because the first one may still be running.
It posts a card instead, and you choose:

- `Try to reach it again` loads the same cloud session once more.
- `Start a new cloud worker` closes the old session in crewdeck and lets the assistant start a new worker on the same task branch.
- `Stop` closes the session in crewdeck, and the assistant then cancels the task unless your note asks for something else.

None of these choices stops the first cloud machine, so check your Devin sessions and stop the one you do not need.

## Talking to the assistant

Type in the input pill and press Enter or the send button.
Shift+Enter adds a new line, and pasted text keeps its line breaks.
The pill grows up to six lines and then scrolls.
For example:

```text
Add a small command line utility that prints the project name, with tests.
```

The assistant reads the request, plans the work, and starts one or more crewmates.
Each crewmate works in its own git worktree on its own branch.
You do not need to create or clean up those worktrees yourself.

The assistant does not edit files or run shell commands itself.
It delegates that work to crewmates.

The latest exchange with the assistant appears above the input pill.
This is not a full chat history.
After a reply is handled, the line disappears after thirty minutes.

You can send more direction as another message while work is running.
Write plainly and include the project name when it matters.
Cards are still the place for decisions.

## Schedules

A schedule gives the assistant the same message again and again, for example every weekday at 09:00: `update dependencies and open a PR`.
Each run is an ordinary message to the assistant, so it becomes an ordinary task with the usual cards, review, merge question, and task record.

Open the Schedules panel with the clock button at the top right, or run `Open schedules` from command search.
The panel lists every schedule with its name, its rule in plain words, its next run, and whether it is active or paused.

To create a schedule, give it a name and the text for the assistant, choose the days, the time, and the time zone, and press `Create`.
With more than one project, also choose the project.
A rule is a set of days of the week, a time of day in 24-hour form, and an IANA time zone such as `Europe/Berlin` or `America/New_York`.
The time zone starts as your computer's own, and the next run is shown in the schedule's time zone.
The time is local time in that zone, so a 09:00 run stays at 09:00 across daylight saving changes.
On a day when the clocks skip that time, the run comes just after the gap; on a day when the time happens twice, it runs once.

`Pause` stops the runs and `Resume` starts them again from the next time in the rule; runs that fell while the schedule was paused are not made up.
`Delete` asks once more, then removes the schedule and its future runs.
Tasks that earlier runs started stay as they are.
To change a schedule, delete it and create a new one.

Schedules are kept in crewdeck's data folder and last across restarts.
They run only while the app or a `crewdeck-cli run` core is open and the computer is awake; see [Keeping the computer awake](#keeping-the-computer-awake).
When crewdeck opens after one or more runs were missed while it was closed, each such schedule runs once right away, not once per missed time, and then continues on its usual timetable.
A schedule whose project was removed from crewdeck is hidden and does not run; adding the project again brings it back.

## Keeping the computer awake

A long run stops when the computer goes to sleep.
While at least one crewmate is working on this computer and the computer is plugged in, crewdeck stops it from going to sleep by itself.
The display can still turn off and lock as usual.

crewdeck lets the computer sleep again when the work ends, when the crewmates only wait for your answer to permission cards, when you unplug the computer, when you turn the switch off, and when crewdeck quits or crashes.
It checks the power about every ten seconds while a crewmate works.
A computer without a battery counts as plugged in.
If crewdeck cannot read the power state, it does not keep the computer awake.

To turn this off, open Settings > General and switch off `Stay awake while the crew works`.
It is on by default.

crewdeck cannot wake a computer that is already asleep.
A schedule therefore still needs the computer to be on and awake at its time; a run that was missed during sleep starts after the computer wakes.
Cloud workers do not need this computer to be awake for their own work, so they do not keep it awake.
On Linux this needs systemd's login service, and choosing Suspend yourself can be refused while a crewmate works.
Inside WSL it does not stop Windows from going to sleep.

## Cards and how to answer them

Cards are how crewdeck asks for attention.
They appear in the center of the main screen.
A card shows its kind at the top left: `NOTE`, `DECISION`, `PERMISSION`, or `MERGE`.

When several cards are open, the pager under the card shows the position and total.
Use the `<` and `>` buttons to move through them.
Cards that need an answer come before notes, and the oldest comes first in each group.
A card that arrives while you read never replaces the one you are reading.
It takes its place in the deck around it, and when you finish a note, a card that needs an answer comes next.
The number of cards in the deck is the `waiting` count, shown the same way at the top of the window, in the Tasks dock and beside the pager.
Cards you put aside are counted separately.
`N NEW` means N cards in the deck have not been shown yet, and a small dot marks the arrow that leads to them.
The count drops as you reach each new card.

Three small buttons beside the pager switch how the deck is shown:

- The list shows one row per waiting card with its kind, task key, title, task, and time. Click a row to open that card.
- The stack, the default, shows one card at a time.
- The conversation shows your messages, the assistant's replies, the cards, and your answers as one thread with day and time dividers. Click a card that is still waiting to open it.

Cards grow with the window height, so most of them can be read without scrolling.
The expand button maximizes the card to fill the window while its text keeps a readable width.
A long card title is cut to two lines until you maximize the card.
The expand button again, or Escape, returns it to its usual size.

The small down-arrow button puts the current card aside.
The card leaves the deck without an answer, and its task keeps waiting on you.
Cards you put aside are listed under `Put aside` in the list, and the `N put aside` link beside the pager opens that list.
Click a card there to bring it back into the deck, at its usual place.
Put-aside cards return to the deck when crewdeck restarts.

On Linux and Windows, card shortcuts use Ctrl.
On macOS they use Cmd.

### Note cards

A note card tells you something.
Receipts after landing or discarding work are note cards.

Choose `Got it` or press Ctrl+1 to acknowledge it.

### Decision cards

A decision card asks a question with two or more options.
Choose a button or press its shortcut.

An agent can mark one option as recommended.
That option gets the bright button and Ctrl+1.
When no option is marked, all buttons look the same and Ctrl+1 is the first option.
On a merge card, Ctrl+1 is only ever the recommended option, so a card that offers only `Discard` keeps it on Ctrl+2.
The remaining options are numbered in order.
The buttons are laid out with the highest number on the left and Ctrl+1 on the right.

Decision and merge cards have an optional `anything to add?` field.
Text you enter there is sent with your answer.
Permission cards do not have this field.

### Permission cards

A permission card appears when a crewmate asks to do something that needs your approval.
Read the body before answering.
The title says what kind of action it is, such as `Run a shell command`.
The body shows the whole command once; scroll it when it is longer than the card.
If the agent reports two different commands for one request, the body shows both.
If the agent does not report the command, the body says so.
For other actions, the body shows the tool kind.
The body can also show the agent's own title for the action and the file locations it reported.

Choose `Allow once` to allow only that action.
Choose `Reject` to refuse it.
Both buttons always look the same, because crewdeck does not recommend an answer.
There is no always-allow choice in crewdeck.

Be especially careful with shell commands.
crewdeck shows the command on the card, but it does not check every path inside a shell command.
See [What workers can read](#what-workers-can-read) before approving access outside the project.

### Merge cards

A merge card appears when finished work is ready to leave its task branch.
It summarizes the commits, files, branch, and head commit.
When independent review ran, the review summary comes before those facts.
What landing and discarding do is explained at the end of the card.
When the work cannot land until its branch is rebased, the card starts with that reason.

Before choosing, you can inspect the committed work with git in the project repository.
Use the branch name shown on the card:

```sh
git log --stat <target-branch>..<task-branch>
git diff <target-branch>...<task-branch>
```

The usual choices are `Land` and `Discard`.
In a project that finishes through pull requests, they are `Merge` and `Discard`; see [Pull request](#pull-request).
`Land` has the bright button because the assistant offers the card only when it considers the work finished.
The assistant carries out the choice after you answer.
If the assistant is down, your stored answer waits and is carried out when it is back.
See [Landing locally and GitHub](#landing-locally-and-github) before choosing.

### Card notifications

When a card needs your answer and the crewdeck window is not in front, crewdeck shows one quiet system notification.
Not in front means that another window has the focus, or that the crewdeck window is minimized or hidden.
Decision, permission, and merge cards notify; note cards do not, because nothing waits for them.

The notification shows the kind of card, the task key, and the card's title cut to one short line.
It never shows the command, file contents, or the text of the card, because it can appear on a lock screen.
The title of a decision card is written by an agent.

A pull request card notifies when it starts to need you, for example when Merge is offered, a check failed or there is a conflict; it stays quiet while it only waits for checks or for GitHub.
Each card notifies at most once, also after a restart and after you put it aside and bring it back.
A card that arrives while the window is in front, or while notifications are off, is not notified later.
Cards that are already waiting when crewdeck starts are not notified either: the window that opens shows them.

To turn notifications off, open Settings > General and switch off `Card notifications`.
They are on by default.
If crewdeck cannot reach a notification service on the computer, that row says so and cards show only in the window.
On Linux, crewdeck checks for the service when you open Settings; WSL usually has none.
On macOS and Windows, crewdeck only knows after a notification has failed to send, and macOS may not report every failure.
The message goes away after a notification is sent, or on Linux after a check that succeeds.
Your system's own settings, such as Do Not Disturb, can still hide a notification, and crewdeck cannot see that.

### Keyboard shortcuts

Rest the pointer on a button, or move keyboard focus to it, to see its name and its key.
Hold Ctrl to see the keys of everything on the screen at once.
Answer buttons always show their number, so Ctrl and that number answers the card.
On macOS, Cmd takes the place of Ctrl and Opt the place of Alt.
These are the default keys:

| Shortcut | Action |
|---|---|
| Ctrl+K | Open or close command search |
| Ctrl+L | Write to the assistant |
| Ctrl+E | Write a note on the shown card |
| Ctrl+1 to Ctrl+9 | Answer the visible card with that numbered option |
| Ctrl+Shift+] | Show the next card |
| Ctrl+Shift+[ | Show the previous card |
| Ctrl+D | Put the shown card aside |
| Alt+1 | View cards as a list |
| Alt+2 | View cards one at a time |
| Alt+3 | View the conversation |
| Ctrl+B | Open or close the task board |
| Ctrl+, | Open Settings |
| Escape | Close an overlay or Settings, or remove focus from an input |

Folding the docks, maximizing a card, opening schedules and closing Settings have no key by default; run them from command search.

While you type in a text field, only Ctrl+K, Ctrl+L, Ctrl+E and the answer keys Ctrl+1 to Ctrl+9 act as shortcuts, so you can answer a card with the note you just wrote.
Other keys reach the field as usual.

The first time you click something with the mouse that has a key, a small tip at the bottom names the key.
It appears only once per command, even after crewdeck restarts, and never for a command whose key you have already used.

### Changing keys

Open Settings, then Keyboard, to see every command with its key.
Click a key and press the new combination to record it, or press Escape to keep the old one.
A key needs Ctrl, Alt or a function key (on macOS, Cmd, Ctrl or Opt); keys that edit text, such as Ctrl+C, cannot be recorded.
If the key already belongs to another command, crewdeck names that command and moves the key only when you confirm.
`Clear` removes a command's key, `Reset` brings back its default, and `Reset all` brings back every default.
Your keys are kept in crewdeck's data folder and apply right away.

### Command search

Command search lists the app's commands in one box, including the ones without a shortcut.
Open it with Ctrl+K, or Cmd+K on macOS, from the home view or from Settings.
Type part of a command or task name; the words can come in any order and letters can be skipped.
Use the arrow keys to move, Enter to run, and Escape to close it and return to where you were.
Commands that cannot run right now stay listed in grey with the reason below them.
Each command shows its current key on the right.
Each task is listed too, so typing its key, such as `CR-4`, opens its record.

## The task board and activity feed

The task board shows all tasks.
Open it with Ctrl+B or the board button at the top right.

Tasks are grouped as:

- `Waiting on you`: the task needs your attention.
- `Working`: a crewmate is actively working.
- `Queued`: work is accepted but not running yet.
- `Done`: finished, failed, or cancelled work.

Each row shows the task key and title, with the project name and the time since the task last changed state below them.

The right edge has a small Tasks dock.
It shows how many cards wait for you and how many tasks are being worked on.
Click it to expand a compact task list without opening the full board.
Done tasks are counted there but not listed.

The left edge has the Activity dock.
It shows recent events such as task creation, cards, answers, crewmate starts, reviews, merges, and stops.
Click it to expand the feed.
The most recent event stays visible in the collapsed dock.

### The task record

Click a task on the board, a task in the expanded Tasks dock, or a worker dot circling the centre figure to open that task's record.
The record shows the task's status, key, and title above five tabs:

- `Info`: the brief, the worker's latest report, the worker's agent and model, its worktree, the project, the card count, and when the task was opened and last changed.
- `Timeline`: one bar per lane (working, waiting on you, in line, in review) with the total time on the right, built from the recorded state changes. Time after the last recorded change is shown as not recorded when the stored history does not reach the task's current state.
- `Cards`: every card the task sent, with its state; a card still waiting for you can be opened in the deck.
- `Activity`: the activity feed for this task only.
- `Worker`: the worker's transcript (the brief it got, its replies and status reports, the cards it sent, and every steer it got after the brief, whether from you or the assistant), a status line, and a field to steer the worker. Press Enter to send.

`Cancel task` and `Mark done` send that request to the assistant, which settles the task the usual way, including review and merge questions.
`Open card` shows the task's waiting card in the deck.
Escape or the close button closes the record.
Worker dots fade out while a card is shown, so open the record from the board or the Tasks dock then.

To glance at a task without opening it, rest the pointer on a row in the expanded Tasks dock or on a worker dot, or move keyboard focus to it.
After a short pause a small summary opens beside it with the task's key, status, title, project, and what is happening on it now.
A worker dot's summary also names the worker's agent and model, and the dots stop circling while it is open.
Moving away, moving focus away, or pressing Escape closes the summary.

## Review

Each project has a care level.
New projects use `Default` care.

Under `Default` care, finished work needs an independent review before crewdeck offers it for landing or opens a pull request for it.
crewdeck starts a review crewmate using a different model from the builder.
The reviewer uses the builder's agent for Devin work.
Claude and Codex work is reviewed by Devin, because their own settings can approve tools without asking crewdeck.
The review must match the exact commit being offered.
crewdeck checks the same requirement again before carrying out Land or Merge.

Devin's cloud may not report which model a cloud builder uses.
crewdeck then records the builder model as unknown and still runs the review with the local reviewer.
It cannot prove that the two models are different, so the review line says `builder model unknown (cloud), different model not proven`.

Under `Quick` care, this independent review is skipped.

The reviewer only gives an opinion.
The assistant decides what to do with it.
A `needs changes` review does not force changes by itself, but the assistant is told to weigh the findings.

Reviews time out after thirty minutes without a verdict.
If automatic model selection cannot find a reviewer model different from the builder model, the review does not run and the task stays open.
Automatic selection uses the resolved model identity reported by the agent when there is one; a custom gateway row without one is compared by its option name.
If the reviewer model you picked resolves to the builder's model when the review starts, crewdeck uses automatic selection for that review instead and posts a note to the task.
When the review cannot run, the assistant tells you with a card, and you can fix it in the app:

1. Open Settings > Projects and find the project.
2. Pick a model different from the builder's under **Reviewer model**.
   If the list offers no such model, set **Care** to `Quick` to skip the review.
3. Tell the assistant to continue.

The assistant then asks for the review again or, under `Quick` care, offers the work.
`Automatic` lets crewdeck choose the reviewer model.
The list shows the models your Devin login offers.
It leaves out the model the project's local builders use: `swe-2` for Devin projects and `opus` for Claude projects.
For a `Devin cloud` project, `Automatic` can still choose `swe-2` when the cloud builder's model is unknown.
If crewdeck refuses a change, the reason appears under the project and the saved setting stays as it was.

You can also change both settings from the command line.
The crew agent can also be changed with `crewdeck-cli`.
Replace `opus` in the example with a different model offered by the agent that runs the review.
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
crewdeck-cli crew-agent --project /path/to/repo claude
crewdeck-cli crew-agent --project /path/to/repo
```

Without `--data-dir`, these commands use the normal desktop data folder.
The setting commands need a running `crewdeck-cli run` core on that same data folder.
They do not work while the desktop app owns that folder; use Settings > Projects there.
`crewdeck-cli crew-agent` without an agent value reads the store directly and does not need the core.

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
If the target branch moved after the task started, the merge card offers only `Discard` until the crewmate rebases the task branch and the assistant posts a fresh card.
The same happens to a merge card that is already open when another task's Land moves its target branch and the task branch can no longer fast-forward: crewdeck replaces it with a card that offers only `Discard`, and asks the assistant to have the crewmate rebase.
If crewdeck cannot replace the card, for example while a rebase is in progress or because a branch that can still fast-forward needs a new review, it withdraws the card and tells the assistant what the task needs before a fresh one.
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

### Pull request

Choose this per project: open Settings, open the Projects section, and set `Finish` to `Pull request`, or run `crewdeck-cli finish-mode --project <dir> pull-request`.

It needs three things:

- an `origin` remote on github.com; GitHub Enterprise servers are not supported
- the target branch, with every commit your task started from, already on `origin`
- the [GitHub CLI](https://cli.github.com) `gh`, signed in with `gh auth login`

**What is sent to GitHub, and when.**
When a task is finished, and reviewed when the project's care asks for a review, crewdeck pushes that task's branch, `crewdeck/task/<id>`, and opens a pull request into the target branch.
It does this without asking again, because you chose it in Settings.
The pull request shows the task title and how many commits and files changed, and GitHub shows the commits with their messages and changes.
If the title contains your home folder path or a token in a well-known format, such as a GitHub token, that part is replaced with `[removed]`; commit messages and file contents are not checked.
crewdeck never pushes another branch, never force pushes, and never changes the repository's settings.

**The card.**
It shows the pull request's address, the target branch, each check, and the exact commit.
The address is plain text: copy it into a browser to open the pull request.
A cancelled run is left out when a newer run of the same check has started; every other failed or unfinished run is shown and blocks the merge.
For about one minute after a push, an empty list of checks counts as not ready, because checks need a moment to start.
After that, `Merge` is offered and the card says that this repository reported no checks.

- `Merge` squashes exactly that commit into the target branch on GitHub.
- `Check again` appears instead of `Merge` when the pull request cannot be merged, with the reason first: checks that failed or are still running, a review that GitHub requires, conflicts, a draft, a merge queue, missing permission, GitHub being out of reach, or work on this computer that is not in the pull request.
- `Discard` removes the task worktree and branch on this computer, keeps the work at `refs/crewdeck/kept/<task-id>`, and leaves the pull request and its branch on GitHub. Close or delete them there if you do not want them.

`Merge`, `Discard` and `Finish` remove the task worktree, and any ignored files in it, such as local settings or build output, are deleted with it.
They are never copied to the kept ref.

crewdeck reads the pull request about once a minute while its card is open.
If the commit, the target branch, or a check changes, the card is replaced.
If someone merges the task's current reviewed commit on GitHub, crewdeck finishes the task.
Nobody pressed anything in that case, so if the worktree holds ignored files, crewdeck keeps the worktree and its branch, and the receipt says why and how to remove them.
The same holds when you press `Merge` or `Discard` but the pull request had already been merged on GitHub, and when the answer to a merge was lost and crewdeck sees the merge later.

**What the card offers in each case.**
The columns are the pull request on GitHub; the rows compare it with the task's commit on this computer.

| Task on this computer | Open | Closed without merging | Merged |
| --- | --- | --- | --- |
| Same commit | `Merge` or `Discard` | `Check again` or `Finish and keep the commits` | Finishes by itself, or `Finish and keep the commits` if a required review is missing |
| Newer local commits | `Check again` or `Discard` | `Check again` or `Finish and keep the commits` | `Finish and keep the commits` |
| Different commit on GitHub | `Check again` or `Discard` | `Check again` or `Finish and keep the commits` | `Finish and keep the commits` |
| Uncommitted changes | `Check again` or `Discard` | Waits for a commit, then as above | Waits for a commit, then as above |

The card names the task's commit on this computer, and `Discard` or `Finish` applies to exactly that commit; if it moves, crewdeck shows a new card.
`Finish and keep the commits` closes the crewmate, keeps the commits at `refs/crewdeck/kept/<task-id>` without merging them, and removes the task worktree and branch on this computer.
Until you press it nothing is removed, and the crewmate can go on.
Finishing never removes uncommitted changes: the card names them and waits until they are committed or removed.
`Discard` on an open pull request keeps uncommitted changes at the same kept ref.
The receipt says what happened: merged, merged without the newer commits, merged at another commit, merged without a review, or closed without merging.
crewdeck never opens a second pull request for a task.
If you reopen a closed pull request on GitHub, crewdeck offers to merge it again.

**When you press Merge.**
crewdeck reads the pull request once more and merges only if the commit, target branch and checks are still what the card showed.
GitHub is also told the exact commit and refuses if the branch moved.
GitHub has no such check for the target branch, so a change of target in the moment between that last read and the merge is not caught.
New commits need a new review, when the project's care asks for one, and a new card.

**If the answer from GitHub is lost.**
crewdeck stores that it is about to merge before it sends anything.
After a timeout, a lost connection or a crash it reads the pull request first, and it does not send that merge again unless GitHub clearly refused it.
If the result stays unknown, the card says so and shows the address to copy into a browser.
If the pull request is still open there, you can merge it on GitHub, and crewdeck then finishes the task.

**After the merge.**
After a press on `Merge`, the task worktree and branch on this computer are removed, and the commits are kept at `refs/crewdeck/kept/<task-id>`.
Your own checkout is not changed, so pull to get the merged work.
The branch on GitHub is not deleted by crewdeck.

**Changing the setting.**
A task that already has a merge card, or a pull request, finishes the way it started.
Every other task follows the setting at the moment its finished work is offered.

If the pull request conflicts with its target branch, the crewmate merges the target branch into the task branch instead of rebasing, because a rebase would need a force push.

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

A project can finish its tasks with a GitHub pull request instead of Land; see [Pull request](#pull-request).

A crewmate can also use `git` or the `gh` command as ordinary work when you ask for that and approve the permission cards.
A pull request made that way is managed outside crewdeck's own merge cards.

In a project set to `Pull request`, crewdeck does not pass GitHub tokens from its environment, such as `GH_TOKEN`, to the crewmates and reviewers it starts.
It also refuses a builder command that plainly prints the `gh` sign-in, such as `gh auth token`, and tells the crewmate why.
This is best effort: it recognizes a few common commands, and a crewmate can still use the stored `gh` sign-in in a command you approve.
A project set to `Land here` has neither limit; such a command shows the ordinary permission card.
A crewmate that is already running when you change the setting keeps what it started with until it is started again.
The assistant belongs to no single project, so it still gets the environment as it is; its built-in tools are off, so it cannot run commands.

## What workers can read

The assistant does not read or edit project files itself.
It plans, delegates, posts cards, and reads crewdeck state.

The builder rules in this section are for builders on this computer; for cloud builders, see [Devin cloud workers](#devin-cloud-workers).

crewdeck can only mediate reads that the agent asks it about.
A builder crewmate can read, grep, glob, and open a `file://` URL inside its own task worktree without asking.
A file name search does not show file contents and can run inside the worktree.
Reads outside the worktree ask you with a card that shows the exact resolved path, unless they are always refused under the rules below.

Secret stores are always refused without a card: SSH, AWS, GitHub CLI, Google Cloud, Azure and Docker credentials, the agent credential stores `~/.codex/auth.json`, `~/.claude/.credentials.json` and the Devin `credentials.toml`, the home-folder copies of `.netrc`, `_netrc`, `.git-credentials`, `.npmrc` and `.pypirc`, OS keychain stores, and crewdeck's own data folder outside the task worktree.
This holds even when an environment variable such as `AWS_SHARED_CREDENTIALS_FILE`, `AWS_CONFIG_FILE`, `GH_CONFIG_DIR`, `CLOUDSDK_CONFIG`, `AZURE_CONFIG_DIR`, `DOCKER_CONFIG`, `NETRC`, `XDG_CONFIG_HOME`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `XDG_DATA_HOME`, `APPDATA` or `LOCALAPPDATA` points such a store inside the task worktree.
A content search over a folder that contains one is refused too.
An environment variable that is set but empty is ignored, as if it were not set.
A relative path in one of these variables, or in `HOME`, is read as relative to the task worktree, because that is the builder's working folder.
A secret store is still matched when it, or a folder above it, becomes a symlink to another place after the builder starts.
Any file named `.env` or matching `.env.*` is always refused without a card, even inside the worktree.
A content search over a folder that contains such an env file is refused too, because the search would show its contents.
A file named `.npmrc`, `.yarnrc.yml`, `.pypirc`, `.netrc` or `.git-credentials` outside those secret stores, including inside the worktree, asks you with a card that shows the exact resolved path.
The file that `NPM_CONFIG_USERCONFIG` points to also asks you, even when it is inside the worktree.
A content search over a folder that contains one of these package-manager credential files asks you with a card instead.
A content search can also produce a card when crewdeck cannot fully check the folder for secret files.
For a content search outside the worktree, crewdeck checks the folder after you allow the card and still refuses the search when that check finds protected files.

Shell commands, edits, and web access still produce permission cards.
A shell command that plainly names a secret path is refused without a card.
This check is best effort, and nested or expanded forms it cannot see still produce a permission card.
Read each permission card before allowing it.
A permission card is a checkpoint, not a complete safety boundary.

Devin builders always start in normal permission mode, even when your Devin configuration or environment chooses another mode.
An agent's own user or project configuration can approve tools without asking crewdeck.
Permission allow rules, skills with `allowed-tools` or permission `allow` rules, and `PermissionRequest` hooks can bypass crewdeck.
When a task worktree contains project Devin hooks or permission allow rules, a project skill that approves tools, or project Claude settings with allow rules, crewdeck adds one warning to the task activity.
Run `devin skills list` to check your skills; the `/hooks` command in a Devin session shows the loaded hooks.
When the Codex profile is used for a builder, shell commands are not confined by crewdeck.
When the Claude profile is used, builders ask crewdeck before reads, searches and shell commands.
The Claude profile loads the user's and the project's Claude settings, and those settings can allow reads or sandboxed shell commands without asking crewdeck.

Review crewmates keep their own stricter read rule; see [What the reviewer can see](#what-the-reviewer-can-see).

Known read limits:

- Other files that might hold secrets, beyond the listed secret stores, `.env` files and package-manager credential files, are not specially protected inside the worktree.
- Worktree files named `_netrc` or `.yarnrc` are not specially protected.
- npmrc files named through `npm_config_userconfig`, `NPM_CONFIG_GLOBALCONFIG` or `npm_config_globalconfig` are not specially protected.
- `AWS_WEB_IDENTITY_TOKEN_FILE`, `GOOGLE_APPLICATION_CREDENTIALS`, `CLOUDSDK_AUTH_CREDENTIAL_FILE_OVERRIDE`, `AZURE_CLIENT_CERTIFICATE_PATH` and `AZURE_FEDERATED_TOKEN_FILE` targets inside the worktree are not specially protected.
- The project warning does not look at agent plugins, hooks declared inside skill files, symlinked skills, or skill folders inside subfolders of the worktree.
- A Claude `Grep` that only lists file names is still treated as a content search.

## What happens after a crash

If crewdeck or the computer stops, reopen crewdeck on the same data folder.
Tasks, cards, stored answers, and queued messages are kept in the database.
Every committed write is synced to disk before crewdeck moves on.

The assistant resumes its stored session when possible.
If it cannot, it starts fresh with a summary of the open tasks and cards.

Builder crewmates are resumed when possible.
If a local builder cannot be resumed, crewdeck starts a replacement only when it is safe to repeat the work.
Otherwise the builder is marked stopped with the reason, and the assistant is told.
If a cloud builder cannot be loaded again, crewdeck never starts a replacement by itself; see [Devin cloud workers](#devin-cloud-workers).

Review crewmates are never resumed.
An interrupted review is marked stopped, and a fresh review is needed.

A message that was being handled when crewdeck stopped is delivered once more.
The agent is told that an earlier attempt did not finish, so it can check what already happened before repeating work.

A stored merge answer is carried out once, even if the stop happened in the middle of the merge.
Open permission requests are expired because the waiting agent process is gone.
The card says the crewmate will ask again if it still needs the permission.

If the database is damaged, crewdeck reports that when it opens and leaves the file untouched.

The desktop app remembers the window size, and whether it was maximized, in `window.json` in the data folder.
If that file is missing or damaged, the window opens at its default size.

Only one running app or CLI core can own a data folder at a time.
A second app shows a notice with a retry button.
A second `crewdeck-cli run` exits with an already-running error.

## Known limits

- Devin cloud workers have only been tested against a scripted agent, not run end to end against Devin's cloud.
- For cloud workers, the repository must appear in the Devin organization's connected repositories, otherwise crewdeck refuses with "not connected".
- The packages are not signed with a developer certificate yet.
- The macOS app is ad-hoc signed but not Developer-ID signed or notarized.
- The Windows installer is unsigned, so SmartScreen can warn.
- The assistant uses Devin; projects can choose Devin, Claude, or Codex for builder crewmates.
- Codex builder shell commands are not confined by crewdeck.
- Agent model choices in Settings are saved, but v0.2 does not use them for the assistant or crewmates.
- Pull request cards work with github.com only, merge only by squash, and do not add pull requests to a merge queue.
- Pull request cards have been tested against a scripted `gh` and local repositories, not against GitHub itself.
- The input pill has no project picker and does not show which project will receive the task.
- Schedules run only while the crewdeck app or the headless CLI is running.
- A schedule cannot be edited: delete it and create a new one.
- crewdeck cannot wake a sleeping computer.
- Card notifications and keeping the computer awake work in the desktop app, not in `crewdeck-cli run`.
- Only the Debian package puts `crewdeck-cli` on `PATH`; the other packages carry it inside the application package.
- Finishing locally does not support task worktrees with git submodules or a non-ignored embedded git repository.
- Land only fast-forwards the target branch.
- Land refuses when the target checkout has uncommitted changes to tracked files.
- Land refuses when it would overwrite or remove an untracked or ignored file in the target checkout.
- Ignored files are never copied to kept refs and are removed with the task worktree, unless the task finished without a press; then the worktree is kept.
- Reviews stop without a verdict after thirty minutes.
- If no different reviewer model is available, Default care cannot start the review and the task stays open; see [Review](#review) for the fix.
- If reviewer startup is interrupted after the Devin review session is created and both close attempts fail, v0.2 can leave that session untracked.
- Quitting crewdeck while a reviewer is still starting can leave its review checkout, diff file, and temporary reviewer state folder behind.
- Some credential-file forms are not specially protected inside the task worktree; see [What workers can read](#what-workers-can-read).
- Shell command path checking is best effort, so command permission cards need careful review.
- Land and Discard are carried out by the assistant.
  If it is down, the stored answer waits until it is back.
- If an agent ends its turn at the exact moment crewdeck quits, the message it was working on can count as finished, and crewdeck does not send it again.
- Quitting the app while it is starting the assistant again after an agent check in Settings can wait for that start, up to about 2 minutes for each try.
  Pressing Ctrl-C while `crewdeck-cli run` is still starting waits for the assistant in the same way.
  Closing crewdeck by force during that wait counts as a crash.
- Rare partial cleanup of a task worktree can leave files behind.
  The kept ref still preserves the work, but the leftover files can need manual git cleanup.
- If crewdeck stops at the exact moment a merge is refused, the refusal note card can be missing.
  The assistant is still told.
- A message cut off after it started work can produce a `The assistant could not handle this` card instead of a `The assistant hit an error during this work` card.
- Project agent configuration, hooks, or skills can approve or run some builder tools without a crewdeck permission card.
- Only one app or CLI core can own a data folder at a time.

## CLI

crewdeck has a headless command line interface.
It can run the same core without a window and can send messages, answer cards, list tasks and cards, set care, choose where builders run and how tasks finish, pin the reviewer model, choose the crew agent, and manage schedules.
The `.deb` package installs `crewdeck-cli` on `PATH`.
On macOS, use `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli`.
On Windows PowerShell, use `& "$env:LOCALAPPDATA\crewdeck\crewdeck-cli.exe"`.
On Linux with the AppImage, extract it and use `./squashfs-root/usr/bin/crewdeck-cli` from the folder that contains `squashfs-root`.
[The install guide](install.md#headless-cli) gives the exact setup steps.

The full reference is [the CLI reference](cli.md).
The most important process rule is that `crewdeck-cli run` owns the data folder and must stay running while control commands are used.
`tasks`, `task`, `cards`, `schedule list`, and `crew-agent` without an agent value are read-only and also work while the desktop app owns the folder.
`say`, `answer`, `care`, `worker-location`, `reviewer-model`, setting `crew-agent`, and the other `schedule` commands need the running CLI control API, so they do not work while the desktop app owns the folder.
