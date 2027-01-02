# crewdeck-cli

`crewdeck-cli` is the headless command line interface to the crewdeck core.
It starts and controls the same store, inbox, MCP tool server, crew supervisor, and assistant seat as the desktop app, without Tauri, WebKit, or a display.

## Installed packages

When you use a desktop package, use the matching installed or extracted CLI rather than building it.
The `.deb` package puts `crewdeck-cli` on `PATH`.
For the AppImage, macOS, and Windows locations, use the exact invocation in [the install guide](install.md#headless-cli).
The examples below write `crewdeck-cli`; replace it with that invocation when it is not on `PATH`.

## Build and run

Build or run it through Cargo:

```sh
cargo run -p crewdeck-cli -- --help
cargo build -p crewdeck-cli
```

The binary is named `crewdeck-cli` and lands in `target/debug/crewdeck-cli` or `target/release/crewdeck-cli`.

## Global flags

`--project <DIR>` selects the project repository.
`--data-dir <DIR>` selects the crewdeck data folder.
When `--data-dir` is not given, the desktop app's data folder is used.
The assistant is Devin or Claude, the same as in the desktop app; see [`assistant-agent`](#assistant-agent-devinclaude).
Each project chooses the agent for its builder crewmates; see [`crew-agent`](#crew-agent-devinclaudecodex).
Review crewmates use the project's pinned or automatic reviewer model; see [`reviewer-model`](#reviewer-model-modelauto).
The global flags may be placed before or after the subcommand.

The assistant and crewmates are only allowed to use the reading commands: `tasks`, `task`, `cards`, `schedule list`, `check list`, `second-target show`, `tickets show`, `copies list`, and `builder-model`, `crew-agent`, `assistant-agent`, `reviewer-agent`, and `let-computers-in` without a value.
Every other command acts as the user, so it exits with status 1 and changes nothing when an agent session of crewdeck starts it.
This is a rule of the CLI, not a wall: a command that you allowed or remembered, and that also removes crewdeck's marker for crewmates, is not refused; see [Permission cards](guide.md#permission-cards).

## Commands

### `run`

```sh
crewdeck-cli --data-dir ./data run
```

`run` starts the core and serves it until Ctrl-C.
The control interface becomes available before the assistant finishes starting.
It prints one ready line after the assistant seat has started or reported why it is down:

```text
crewdeck core running with data folder ./data; press Ctrl-C to stop
```

Before the ready line it prints one line for each builder crewmate recovery outcome: `resumed crewmate <session-id> for task <task-id>` when recovery leaves that crewmate running again, or `crewmate <session-id> for task <task-id> was stopped: <reason>` when it could not be recovered.
It also prints `assistant resumed its session` or `assistant started a fresh session` for the assistant itself.
It then prints one line for each assistant session open, turn start, turn end, turn failure, restart, or stop.
Ctrl-C also works before the ready line: `run` gives up the sign-in check or the assistant start, ends the agent processes it had started, and stops without printing the ready line.
When [another computer took over](live-copy.md#when-the-old-computer-comes-back) the work of this one, `run` prints one line, stops the assistant and the crewmates, and keeps running until you stop it.
When this computer had taken over work itself, a second line says that this work can no longer be finished in crewdeck there, and that its files stay in the folder `taken-over` of the data folder.
On Ctrl-C it removes the control file, stops the control server, which gives a request that is still running up to five seconds, shuts down the assistant and crew, closes the store, prints `crewdeck core stopped`, and exits with status 0.
On Linux and macOS, closing the terminal and the signal `SIGTERM` do the same as Ctrl-C, before and after the ready line.
To keep the core running after the terminal is closed, and to start it after a restart, use [`service`](#service).
To keep it running only this time, start it with `nohup`.

### `service`

```sh
crewdeck-cli service on
crewdeck-cli service off
crewdeck-cli service status
```

`service` runs the core without a terminal on Linux and macOS, as described in [A computer with no screen](no-screen.md).
`on` writes a systemd service of your user on Linux, or a start item of your desktop login on macOS, starts it, and waits up to 60 seconds for the core to answer.
The service runs this `crewdeck-cli` with the full path of the data folder.
When the service is already running with the same program and data folder, `on` leaves it alone.
When another core or the desktop app holds the data folder, `on` fails with one line and changes nothing.
When the service cannot be started, or the core ends early or does not answer within those 60 seconds, `on` fails with one line and puts back the service that was there before.
A service that was stopped before stays stopped.
When the core ended early or did not answer, that line also has the command that shows its log.
If there was no service before, a core that ended early or did not answer stays installed but stopped, so that you can read its log.
It is still on, so it starts again after a restart; `off` removes it.

`on` prints where the core runs, and on Linux the line for an administrator while the service cannot start without a login:

```text
the service is on: crewdeck runs now with data folder <data> and starts again after a restart
without a login it does not start, and it stops when you sign out, until an administrator runs this line once:
  sudo loginctl enable-linger <user>
```

`status` prints whether the service is on and running, its file, and the same hint.
`off` stops the core in the normal way and removes the service.
On Windows, `service` fails with one line.

### `say <TEXT>`

```sh
crewdeck-cli --data-dir ./data say --project ~/src/example "add hello.txt"
```

`say` sends one user message to the assistant through the same core path as the desktop UI input.
The project is `--project` or the current directory.
The CLI resolves its git root, and the core registers the project when needed.
A running [core](#process-model) is required.
The success output is:

```text
sent message <message-id> to the assistant for project <name>
```

### `tasks [--json]`

```sh
crewdeck-cli --data-dir ./data tasks --project ~/src/example
crewdeck-cli --data-dir ./data tasks --json
```

`tasks` prints the task board.
Without `--project`, it includes every registered project.
With `--project`, the CLI resolves the repository root and keeps only that project.
Plain output is one line per task:

```text
<task-id>  <state>  <project-name>  <title>
```

Project names and task titles show newlines, carriage returns, and tabs as the visible escapes `\n`, `\r`, and `\t`, so each task stays on one line.
An empty board prints `No tasks.`.
`--json` prints a JSON array of `Task` values.

### `task <TASK_ID> [--json]`

```sh
crewdeck-cli --data-dir ./data task 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012
crewdeck-cli --data-dir ./data task 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012 --json
```

`task` prints one task with its latest independent review state.
Plain output starts with the same task line as `tasks`, then a `review:` line for a pending review request or the latest review, or `none`.
A pending request newer than a completed review wins, and the completed review follows as `previous review:`.
A request counts as pending only while its reviewer is active; after that reviewer stops, the output falls back to the latest completed review.
A completed review also prints its summary and one finding per line.
The review of several tasks joined into one commit never shows here, because it is not the review of this task alone; see [Landing several tasks together](guide.md#landing-several-tasks-together) and [Merging several pull requests together](pull-request-batches.md).
`--json` prints an object with `task`, `review`, and `reviewRequest` fields.

### `care <quick|default>`

```sh
crewdeck-cli --data-dir ./data care --project ~/src/example quick
```

`care` sets how much independent review the project asks for before work is offered.
New projects use `default`.
Under `default` care, a verified independent review of the exact head is required before a merge card is offered and again before the merge is carried out.
A verified review is recorded at that head by a reviewer whose resolved model differs from the builder's resolved model.
The builder model of a cloud worker can be unknown; [the user guide](guide.md#review) says what happens then.
Under `quick` care, that review is skipped.
The desktop app has the same setting in Settings > Projects.
The project is `--project` or the current directory.
A running [core](#process-model) is required.
The success output is `project <name> care is now <quick|default>`.

### `worker-location <local|cloud>`

```sh
crewdeck-cli --data-dir ./data worker-location --project ~/src/example cloud
```

`worker-location` chooses where the project's Devin builder crewmates run.
`local` runs them on this computer, which is the default.
`cloud` needs Devin as the project's crew agent, and `crew-agent claude` or `crew-agent codex` sets the location back to `local`.
`cloud` runs them in Devin's cloud; see [Devin cloud workers](guide.md#devin-cloud-workers) for the requirements and what comes back.
The project is `--project` or the current directory.
A running [core](#process-model) is required.
The success output is `project <name> worker location is now <local|cloud>`.

### `finish-mode <land|pull-request>`

```sh
crewdeck-cli --data-dir ./data finish-mode --project ~/src/example pull-request
```

`finish-mode` chooses how the project's finished tasks leave their task branch.
`land` merges on this computer and pushes nothing; it is the default.
`pull-request` lets crewdeck push each finished and reviewed task branch to `origin` and open a pull request for it on GitHub or Azure DevOps, or a merge request on GitLab, without asking first.
The pull request is merged only after `merge` is answered on its card; see [Pull request](guide.md#pull-request).
A task that already has a merge card or a pull request keeps the way it started with.
The project is `--project` or the current directory.
A running [core](#process-model) is required.
The success output starts with `project <name> finish mode is now <land|pull-request>;` and then says what is pushed.

### `second-target`

```sh
crewdeck-cli --data-dir ./data second-target --project ~/src/example set test/integration --draft --label bug --assignee @me
crewdeck-cli --data-dir ./data second-target --project ~/src/example show
crewdeck-cli --data-dir ./data second-target --project ~/src/example show --json
crewdeck-cli --data-dir ./data second-target --project ~/src/example remove
```

`second-target` manages the setting described in [Two pull requests for one fix](two-pull-requests.md).
It counts only while the project's `finish-mode` is `pull-request`.
`set` names the tester's branch, which must be on `origin`, and replaces the earlier setting as a whole.
`--draft`, `--label` and `--assignee` are for the first pull request; without `--draft` it is opened ready.
`set` and `show` print one line, or `No second target.`:

```text
also opens a pull request to <branch>; the first one is <a draft|ready>, label <label>, assignee <name>
```

`--json` prints the `SecondTarget` value, or `null`.
The project is `--project` or the current directory, and it must already be registered.
`show` reads the database directly; the others require a running [core](#process-model).

### `tickets`

```sh
crewdeck-cli --data-dir ./data tickets --project ~/src/example set dev.azure.com/example/Shop --comments
crewdeck-cli --data-dir ./data tickets --project ~/src/example show
crewdeck-cli --data-dir ./data tickets --project ~/src/example show --json
crewdeck-cli --data-dir ./data tickets --project ~/src/example remove
```

`tickets` manages the setting described in [Azure DevOps tickets](tickets.md).
Add the organization with `code-host add` first.
With `--comments`, a comment on a task's own ticket goes without a card; without it, every comment asks.
`set` replaces the whole setting, so leave out `--comments` to turn that off again.
`set` and `remove` need the running core, and `set` asks Azure DevOps once whether the saved token can read the project's work items.
It does not ask when the project stays the same and `--comments` is left out, so you can always turn that off.

### `reviewer-model <MODEL|auto>`

```sh
crewdeck-cli --data-dir ./data reviewer-model --project ~/src/example opus
crewdeck-cli --data-dir ./data reviewer-model --project ~/src/example auto
```

`reviewer-model` pins the model used by review crewmates, or `auto` restores automatic selection.
The pin names a model of the agent that runs the review; see [`reviewer-agent`](#reviewer-agent-autodevinclaude).
If Claude runs the review, the pin can be a full Claude model name that Claude does not list, such as `claude-opus-5-6`; a name that is not a Claude model makes crewdeck use automatic selection and post a note to the task.
If the reviewer's agent refuses the pinned model, the review does not run, the task stays open, and `auto` goes back to automatic selection.
The pin is checked against the task's own builder when a review starts because a task keeps the agent of its first builder.
If the pin resolves to the model of any builder of that task, crewdeck uses automatic selection for that review and posts a note to the task.
Automatic selection compares the resolved model identity reported for a model option, such as a `behavesAs` target; a custom gateway row without a reported resolved identity is compared by its option name.
If automatic selection cannot find a model different from the builder model, the review does not run and the task stays open.
To continue, change the pin or set `quick` care, then tell the assistant to continue.
The desktop app has the same setting in Settings > Projects.
The project is `--project` or the current directory.
A running [core](#process-model) is required.
The success output is `project <name> reviewer model is now <model|automatic>`.

### `builder-model [MODEL|auto]`

```sh
crewdeck-cli --data-dir ./data builder-model --project ~/src/example claude-opus-5-6
crewdeck-cli --data-dir ./data builder-model --project ~/src/example auto
crewdeck-cli --data-dir ./data builder-model --project ~/src/example
```

`builder-model` sets or shows the model of the project's Claude builder crewmates, and `auto` goes back to the default.
The model is a name that Claude offers, such as `sonnet`, or a full model name; see [the user guide](guide.md#choosing-a-claude-model).
It is used only when the project's crew agent is Claude.
A change applies to the next crewmate that starts; a running one keeps its model.
The desktop app has the same setting in Settings > Projects.
The project is `--project` or the current directory.
With a value, a running [core](#process-model) is required.
The success output is `project <name> Claude builder model is now <model|automatic>`, and without a value `project <name> Claude builder model is <model|automatic>`; when the crew agent is not Claude, the line also says so.

### `crew-agent [devin|claude|codex]`

```sh
crewdeck-cli --data-dir ./data crew-agent --project ~/src/example claude
crewdeck-cli --data-dir ./data crew-agent --project ~/src/example
```

`crew-agent` sets or shows the agent used by new builder crewmates for the project.
It does not change the assistant.
A task keeps the agent of its first builder for every later builder, even if the project setting changes later.
Before choosing Codex, read [what its builders can access](guide.md#what-workers-can-read): they are not sandboxed on Windows by default, and your own Codex rules can bypass crewdeck on every platform.
The user guide lists [the model each agent uses](guide.md#claude-and-codex) and [which agent reviews the work](guide.md#review).
With an agent value, a running [core](#process-model) is required.
Without an agent value, the CLI reads the store and does not need the core to run.
The project is `--project` or the current directory, and an unregistered project is an error.
The success outputs are `project <name> crew agent is now <agent>` and `project <name> crew agent is <agent>`.

### `assistant-agent [devin|claude]`

```sh
crewdeck-cli --data-dir ./data assistant-agent claude
crewdeck-cli --data-dir ./data assistant-agent
```

`assistant-agent` sets or shows the agent the assistant uses, for the whole app.
A change while the core runs finishes the current turn first, for up to one minute, and then starts the other agent; waiting messages are kept.
`run` prints `the assistant now runs on <agent>` when the change is done.
With an agent value, a running [core](#process-model) is required.
Without one, the CLI reads the store and does not need the core to run.
The user guide explains [the first choice and the limits on Claude](guide.md#choosing-the-assistant-and-the-reviewer).

### `reviewer-agent [auto|devin|claude]`

```sh
crewdeck-cli --data-dir ./data reviewer-agent claude
crewdeck-cli --data-dir ./data reviewer-agent
```

`reviewer-agent` sets or shows the agent that runs reviews, for the whole app.
`auto` is the default and uses the same agent as the assistant.
With a value, a running [core](#process-model) is required.
Without one, the CLI reads the store and does not need the core to run.

### `cards [--json]`

```sh
crewdeck-cli --data-dir ./data cards
crewdeck-cli --data-dir ./data cards --json
```

`cards` prints the open cards.
Plain output is one line per card, followed by an indented options line for a decision card and an indented body line:

```text
<card-id>  <decision|note>  <task title>  <card title>
  options: ship (Ship it) recommended, hold (Hold)
  body: <card body as raw text>
```

Card titles, option labels, and bodies are untrusted agent-provided text.
When the assistant or a crewmate runs this command, a card about an Azure DevOps ticket shows a short sentence in place of its body; see [Azure DevOps tickets](tickets.md#the-text-of-a-ticket-is-only-material).
The plain output never parses or renders the HTML and visibly escapes control characters.
Task titles, card titles, and option ids and labels show newlines, carriage returns, and tabs as `\n`, `\r`, and `\t`, so each card head and options line stays one line.
Only the body line keeps real newlines, each continued with the same indent; other control characters in the body are escaped.
With no open cards, plain output prints `No open cards.`.
`--json` prints a JSON array of open `Card` values with the raw, unescaped text.

### `answer <CARD_ID> <CHOICE>`

```sh
crewdeck-cli --data-dir ./data answer 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012 ship
crewdeck-cli --data-dir ./data answer 018f3f0a-84a0-7a32-a0a0-8a4c7868b322 ack
```

`answer` answers an open card through the same core path as the desktop UI.
For a decision card, including a permission card, `<CHOICE>` is the option id.
The CLI cannot remember a command for a project; see [Remembered commands](guide.md#remembered-commands) in the user guide.
For a note card, `<CHOICE>` must be `ack`.
When finished work is ready to leave its task branch, the assistant posts a local merge card with `discard` and, when a fast-forward is possible, `land`.
When a [required check](checks.md#when-a-check-fails) failed, the card offers `check-again` and `discard` instead, and there is no `land` until the checks pass.
See [Merge cards](guide.md#merge-cards) in the user guide for what the card shows.
The finding details, changed file list and diff described there are shown only in the desktop app, not by `crewdeck-cli cards`.
With a [second target](two-pull-requests.md), the tester's card offers `tester-confirmed` and `tester-problem`; `answer` cannot add a note, so the assistant then asks what the tester saw.
The card about [work that no tester has](two-pull-requests.md#when-there-is-nothing-to-add-for-the-tester) offers `open-for-tester` and `without-tester`.
The review requirement described under `care` is checked again before `land` is carried out; `discard` does not require a review.
`land` fast-forwards the project's target branch and then removes the task worktree and branch, and `discard` removes the task worktree and branch without merging.
`crewdeck-cli` does not ask to confirm `discard`, so scripts keep working: the command already needs the card id and the whole word `discard`.
To pick up discarded work again, use `Start again` in the desktop app; see [Starting a discarded task again](guide.md#starting-a-discarded-task-again).
Leaving the card unanswered keeps the task waiting with its worktree and branch intact.
Both `land` and `discard` keep the task's committed work at `refs/crewdeck/kept/<task-id>`.
For what `discard` saves of the work that is not committed, see [Discard](guide.md#discard).
Ignored files are not recoverable from the kept ref and are deleted with the worktree on either choice.
Finishing a task locally does not support worktrees that use git submodules or contain a non-ignored embedded git repository yet.
Settling such a task refuses before posting a merge card; if the submodule or embedded repository appears after the card is posted, `land` and `discard` refuse before changing anything.
Finish those tasks with git by hand.
`land` only fast-forwards, and it refuses when the target checkout has uncommitted changes to tracked files or when landing would overwrite or remove an untracked or ignored file there.
When landing would not be a fast-forward because the target branch moved, the merge card offers only `discard` until the crewmate rebases the task branch onto the current target and the assistant posts a fresh card.
When one task's `land` moves the target branch, crewdeck replaces the open merge cards of other tasks on that branch that can no longer fast-forward with `discard`-only cards, and tells the assistant to have those task branches rebased.
If such a card cannot be replaced, for example while a rebase is in progress or because a branch that can still fast-forward needs a new review, crewdeck withdraws it and tells the assistant what that task needs before a fresh card.
When two or more finished tasks can land on the same branch now, crewdeck also posts one card that offers only `land` and lands all of them; `cards --json` lists their ids in `together`.
When the required checks fail on the combined work, that card offers only `check-again`.
For tasks that finish with a pull request, the card offers only `merge` and merges the pull requests one after another.
See [Landing several tasks together](guide.md#landing-several-tasks-together) and [Merging several pull requests together](pull-request-batches.md).
When `land` or `discard` is refused, the task stays waiting and the assistant is told why so it can recover or explain what blocks finishing.
If the worktree was already removed and the branch has moved, the refusal names the kept ref and the assistant tells the user instead of retrying.
When `land` or `discard` fails partway, for example when leftover files block the cleanup after the merge, the assistant is told the error so it can fix the cause and finish the task.
In a project whose finish mode is `pull-request`, the card is about the pull request, or on GitLab the merge request, instead.
While the pull request is open, it offers `discard` with either `merge`, when the pull request can be merged, or `check-again`, when it cannot.
If the pull request was closed on its code host, or merged there without all of the task's current work, the card offers `finish`, which keeps the commits on this computer; for a closed pull request it also offers `check-again`.
See [Pull request](guide.md#pull-request) for what each choice does.
Ignored files are deleted with the worktree after `merge`, `discard` or `finish`; if the pull request was merged on its code host without a press that caused it, a worktree with ignored files is kept.
An answer to either kind of merge card is carried out by the assistant rather than by the answering command itself.
If the assistant is down, the answer stays stored and is carried out when the assistant is back.
A running [core](#process-model) is required.
The success output is:

```text
answered card <card-id> with <choice>
```

### `move <TASK_ID> [--confirm <VERSION>]`

```sh
crewdeck-cli --data-dir ./data move 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012
crewdeck-cli --data-dir ./data move 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012 --confirm 4b825dc642cb6eb9a060e54bf8d69288fbee4904
```

`move` sends a task to your other computer through the project's GitHub repository; see [Moving a task to another computer](guide.md#moving-a-task-to-another-computer).
Only the desktop app can send a task [straight to a computer](move-to-a-computer.md).
Without `--confirm` it prints everything that would be sent, with the full commit messages, and sends nothing; the crewmate goes on.
Files that are only in earlier commits, because a later commit removed them or changed them back, are listed separately; they are sent too.
The last line of that output is the command that sends exactly this content.
With `--confirm`, crewdeck first stops the task's crewmate and then checks the work again.
If the work changed since the preview, the command sends nothing, prints the updated preview with its new `--confirm` command, and exits with status 1.
The crewmate stays stopped then; run the new command, or ask the assistant to go on with the task here.
If the crewmate cannot be stopped, for example because it is just starting again, the command sends nothing and exits with status 1; run it again in a moment.
If an earlier move had reached GitHub but crewdeck was stopped before it closed the task, `move` without `--confirm` finishes that move.
The success output is:

```text
moved task <task-id> (<title>); on the other computer, run crewdeck-cli moved
```

### `moved [--json]`

```sh
crewdeck-cli --data-dir ./data moved
```

`moved` asks GitHub for the moved tasks that wait in the registered projects.
Plain output is one line per task:

```text
<task-id>  <owner/repo>  <key on the other computer>  <title>
```

A project that could not be asked, or a moved task that could not be read, adds a line `project <project-id>: <reason>`.
Without waiting tasks it prints `No moved tasks are waiting.`.
`--json` prints an object with the `tasks` and `problems` arrays.

### `open-moved <TASK_ID>`

```sh
crewdeck-cli --data-dir ./data open-moved 018f3f0a-7d48-7b31-bdf0-cbc6f80f0012
```

`open-moved` opens a moved task on this computer; the id is the one that `moved` prints.
Running it twice does not open two tasks.
The success output is `opened task <new-task-id> (<title>)`, or `already opened here as task <task-id> (<title>)` when this computer already opened the version that is on GitHub.

`move`, `moved` and `open-moved` require a running [core](#process-model); see [Process model](#process-model) for how long they wait.
When the command is stopped before the answer arrives, the core still finishes the work.

### `schedule`

```sh
crewdeck-cli --data-dir ./data schedule create --project ~/src/example --name Dependencies --days weekdays --at 09:00 --timezone Europe/Berlin "update dependencies and open a PR"
crewdeck-cli --data-dir ./data schedule list
crewdeck-cli --data-dir ./data schedule list --json
crewdeck-cli --data-dir ./data schedule pause <SCHEDULE_ID>
crewdeck-cli --data-dir ./data schedule resume <SCHEDULE_ID>
crewdeck-cli --data-dir ./data schedule delete <SCHEDULE_ID>
```

A schedule sends its text to the assistant at the times in its rule, through the same core path as `say`, so each run becomes an ordinary task.
A rule is a set of days, a local time of day, and an IANA time zone.
`--days` takes `daily`, `weekdays`, `weekends`, or a comma-separated list of day names such as `mon,wed,fri` or `monday,thursday`; each day is its full name or its first three letters.
`--at` takes a 24-hour time such as `09:00` or `7:30`.
`--timezone` takes an IANA time zone name such as `Europe/Berlin`; without it, the computer's time zone is used, and `create` fails asking for `--timezone` when that zone has no IANA name.
The CLI checks the rule before it contacts the core, so a bad rule fails even without a running core.
The project is `--project` or the current directory, and the core registers it when needed.
The success output of `create` is:

```text
created schedule <schedule-id> for project <name>: <rule in words>; next run <time>
```

The rule in words looks like `Every weekday at 09:00 (Europe/Berlin)`, and times print in the schedule's time zone, for example `Mon 2026-12-21 09:00 CET`.
`list` prints one line per schedule and an indented line with its text:

```text
<schedule-id>  <active|paused>  <project-name>  <name>  <rule in words>  next run <time|none>
  text: <text>
```

With `--project`, `list` keeps only that project's schedules.
An empty list prints `No schedules.`.
`--json` prints a JSON array of `Schedule` values.
`pause` prints `paused schedule <schedule-id> (<name>)`, `resume` prints `resumed schedule <schedule-id> (<name>); next run <time>`, and `delete` prints `deleted schedule <schedule-id>`.
`resume` plans the next run from now and does not make up runs that fell while the schedule was paused.
`delete` removes the schedule and its future runs and leaves tasks from earlier runs alone.
`list` never takes the lock and never writes, like `tasks`.
`create`, `pause`, `resume`, and `delete` require a running [core](#process-model).

Schedules fire only while a core, either the desktop app or `crewdeck-cli run`, owns the data folder.
When a core starts after a schedule missed one or more runs, that schedule runs once right away and then continues on its rule.

### `check`

```sh
crewdeck-cli --data-dir ./data check --project ~/src/example add "npm test"
crewdeck-cli --data-dir ./data check --project ~/src/example add "cargo test --locked" --minutes 60
crewdeck-cli --data-dir ./data check --project ~/src/example list
crewdeck-cli --data-dir ./data check --project ~/src/example list --json
crewdeck-cli --data-dir ./data check time <CHECK_ID> 45
crewdeck-cli --data-dir ./data check delete <CHECK_ID>
crewdeck-cli --data-dir ./data check --project ~/src/example clean
```

`check` manages the commands described in [Required checks](checks.md).
Give the whole command as one quoted argument.
`add` uses a limit of 30 minutes unless `--minutes` gives another one, and `time` changes the limit.
`list` prints one line per check, or `No required checks.`:

```text
<check-id>  <command>  up to <minutes> min
```

`--json` prints a JSON array of `ProjectCheck` values.
`add`, `time` and `delete` print `added`, `changed` or `deleted` and the same text as `list`.
`clean` removes the project's check folder, and says so when there is none.
The project is `--project` or the current directory, and it must already be registered.
`list` reads the database directly; the others require a running [core](#process-model).

### `code-host`

```sh
crewdeck-cli --data-dir ./data code-host add --kind gitlab --address gitlab.com < token.txt
crewdeck-cli --data-dir ./data code-host add --kind azure-devops --address dev.azure.com/example < token.txt
crewdeck-cli --data-dir ./data code-host list
crewdeck-cli --data-dir ./data code-host list --json
crewdeck-cli --data-dir ./data code-host delete <HOST_ID>
```

`code-host` manages the GitLab servers and Azure DevOps organizations described in [Code hosts](code-hosts.md).
`add` reads the access token from standard input, like `service-key add`, and asks the server whether it works before anything is saved.
Running `add` again for the same address replaces its token.
`list` prints one line per server, and never the token:

```text
<host-id>  GitLab  <address>  token saved <date>
<host-id>  Azure DevOps  dev.azure.com/<organization>  token saved <date>
```

The end of the line says so when the token is missing or is only in memory.
An empty list prints `No code hosts.`.
`--json` prints a JSON array of `CodeHostView` values.
`add` prints `saved` and then the whole list, and `delete` prints `deleted code host <host-id> and its access token`.
All three require a running [core](#process-model).

### `let-computers-in [on|off]`

```sh
crewdeck-cli --data-dir ./data let-computers-in on
```

`let-computers-in on` lets your other computers use this crewdeck over SSH, and `off` stops that; see [Your other computers](computers.md#let-your-other-computers-in).
The desktop app has the same setting in Settings > Computers.
Without a value it prints `other computers that can sign in here over SSH as you are let in` or `other computers are not let in`.
When an administrator [turned remote access off](remote-access.md), `on` is refused, and a setting that is still on is reported as an error with the reason.

### `copies`

```sh
crewdeck-cli --data-dir ./data copies list
crewdeck-cli --data-dir ./data copies list --json
crewdeck-cli --data-dir ./data copies forget <COPY_ID>
```

`copies list` shows which of your other computers keep a [live copy](live-copy.md) of this crewdeck, and whether crewdeck has heard from each one since it started.
It also says why nothing leaves this computer, and what never reached the computer that took over.
When this computer had taken over work itself, it says what happens to that work: with the desktop app, finish it before crewdeck is started again; with `run`, it can no longer be finished in crewdeck there.
`copies forget` forgets a computer that is gone for good, so that work can leave this one again; see [Before it has heard from this computer](live-copy.md#before-it-has-heard-from-this-computer).
Both require a running [core](#process-model).

### `service-key`

```sh
crewdeck-cli --data-dir ./data service-key add --service "Example" --name work < token.txt
crewdeck-cli --data-dir ./data service-key list
crewdeck-cli --data-dir ./data service-key list --json
crewdeck-cli --data-dir ./data service-key delete <KEY_ID>
```

`service-key` manages the keys described in [Service keys](service-keys.md).
`add` reads the key from standard input, and spaces and line breaks around it, and a byte order mark at the start of the file, are dropped.
It refuses to read from a terminal, because the key would show on the screen.
`list` prints one line per key, and never the key itself:

```text
<key-id>  <service>  <name>  saved <date>
```

A key that is only in memory has a second, indented line with the reason; see [When the key store does not work](service-keys.md#when-the-key-store-does-not-work).
An empty list prints `No service keys.`.
`--json` prints a JSON array of `ServiceKey` values.
`add` prints `added` and the same text as `list`, and `delete` prints `deleted service key <key-id>`.
All three require a running [core](#process-model), because only the core knows the keys that are only in memory.

### `hook`

```sh
crewdeck-cli --data-dir ./data hook add --kind teams --name "Team channel" --event card.waiting < address.txt
crewdeck-cli --data-dir ./data --project ./repo hook add --kind script --name tell --event task.finished -- /opt/hooks/tell.sh --short
crewdeck-cli --data-dir ./data hook add --kind before-start --name ticket -- /opt/hooks/ticket.sh
crewdeck-cli --data-dir ./data hook list
crewdeck-cli --data-dir ./data hook list --json
crewdeck-cli --data-dir ./data hook off <HOOK_ID>
crewdeck-cli --data-dir ./data hook on <HOOK_ID>
crewdeck-cli --data-dir ./data hook delete <HOOK_ID>
```

`hook` manages the hooks described in [Hooks](hooks.md).
`--kind` is `webhook`, `slack`, `teams`, `script` or `before-start`.
Repeat `--event` for more than one event; a `before-start` hook takes none.
Without `--project`, the hook is for all projects.

For `webhook`, `slack` and `teams`, `add` reads the address from standard input, in the same way as `service-key add` reads a key.
For `script` and `before-start`, the program and its arguments follow after `--`.
`add` prints `added hook <hook-id>`, and for `webhook` a second line with the signing key, which is never shown again.
`on` prints `turned on hook <hook-id>`, `off` prints `turned off hook <hook-id>`, and `delete` prints `deleted hook <hook-id>`.

`list` prints one line per hook, with indented lines for its events, its program, a problem with its address and its last run:

```text
<hook-id>  <kind>  <name>  <project>  <on, off or paused: reason>
```

An empty list prints `No hooks.`.
`--json` prints a JSON array of `Hook` values.
All of them require a running [core](#process-model).

### `connect`

You do not run this command yourself.
Another computer's crewdeck starts it here through SSH; see [Your other computers](computers.md).
It reads one JSON request per line from standard input, passes each one to the running [core](#process-model), and prints one JSON answer per line.
It can work on several requests at once, so answers can come in another order; each one carries the number of its request.
While [`let-computers-in`](#let-computers-in-onoff) is off, or [remote access is turned off](remote-access.md), every answer is a refusal.
When no core is running, the answer says so and the command does not fail.
Before the first answer it prints one line with its own connection version and that of the running core; see [Versions and updates](computers.md#versions-and-updates).
When these two differ, it answers only the question about an update; any other request ends it with an error.
Otherwise it ends when standard input ends.

## Process model

One core owns one data folder at a time, and only that core writes to the database.
Ownership is held through `<data>/core.lock`.
Both `crewdeck-cli run` and the desktop app take this lock before they open the store.
The core that [`service`](#service) starts is a `crewdeck-cli run` core too, so everything here about `run` also holds for it.
A second `run` on a locked data folder exits with the one-line error `crewdeck is already running on this data folder (<data>)`.
A second app on that folder opens its window with a notice and a retry button instead.
Both retry the lock for up to two seconds so a short `say` or `answer` probe cannot make startup fail.
While `run` owns the lock, it removes any stale control files, starts a private loopback control API (the door), and writes `<data>/cli-control.json` with its URL, bearer token, and connection version.
The control API is available while the assistant is still starting, so messages and answers queue durably in the inbox.
The control file is written atomically and is private to the user on Unix.
`run` removes the control file on every exit path it controls, including startup errors after the file is written.
The token is never printed in command output or errors.

`say`, `answer`, `care`, `worker-location`, `finish-mode`, `reviewer-model`, setting `builder-model`, `crew-agent`, `assistant-agent`, or `reviewer-agent`, `move`, `moved`, `open-moved`, `code-host`, `service-key`, `hook`, `copies`, `second-target set` and `remove`, `tickets set` and `remove`, `check add`, `time`, `delete`, and `clean`, setting `let-computers-in`, and `schedule create`, `pause`, `resume`, and `delete` require a running core and call its control API.
Each of them sends typed requests with their own numbers to the core, the same requests that the desktop app's window makes, and the core carries out each number once.
Those control commands never write to the database themselves; some read it, for example to find the project of a folder.
They trust the control file only after the control API answers an authorized check on it, so a control file left by a killed core is never used.
The desktop app has a control API only while `Let my other computers in` is on; see [Your other computers](computers.md#let-your-other-computers-in).
It has none while [remote access is turned off](remote-access.md), also when that switch is on.
When the app holds the data folder without a control API, they fail with a one-line error that says why.
The control API refuses a program that the assistant or a crewmate started, as far as crewdeck can see.
`move`, `moved` and `open-moved` wait up to 15 minutes for the answer, because they talk to GitHub.
`service-key` and `hook` wait up to 60 seconds, because a key store can be slow, and `code-host` and `tickets` up to 2 minutes, because they can also ask the server.
`second-target`, `check add`, `time`, and `delete` also wait up to 60 seconds.
`check clean` waits up to 10 minutes, because a check folder can be large.
The others wait up to 30 seconds, because the core may run Git first, and Git can be slow the first time it runs on a computer.
When they get no usable answer, the one-line error says whether the time ran out, the connection failed, or the answer could not be read.
After the time ran out or the connection failed, the core may still have carried out the request, so check before you repeat it.
When the answer could not be read, the core has already carried out the request.

`tasks`, `task`, `cards`, `schedule list`, `check list`, `second-target show`, `tickets show`, and `builder-model`, `crew-agent`, `assistant-agent`, `reviewer-agent`, and `let-computers-in` without a value never take the lock and never write.
They read the database through a read-only SQLite connection, so they work while either the app or a CLI core is running.
They do not run migrations, and they fail with a one-line error when the database schema is older or newer than this build reads.
When the database does not exist, `tasks`, `cards`, and `schedule list` print an empty list, `task` reports that the task was not found, `check list`, `second-target show`, `tickets show`, and `builder-model` and `crew-agent` without a value, report that no project is registered, `assistant-agent` without a value reports that no agent is chosen yet, `reviewer-agent` without a value reports `auto`, and `let-computers-in` without a value reports that other computers are not let in; none of them creates the data folder or the database.

## Exit codes

Exit code 0 means success.
Exit code 1 is a runtime error and prints exactly one line of the form `crewdeck-cli: <error>` on stderr.
Exit code 2 is a command line usage error and prints the first line of the clap error on stderr.
Help and version output print normally and exit with status 0.

## Test hooks

`CREWDECK_ASSISTANT_COMMAND` replaces the assistant launch command, and `CREWDECK_CREW_COMMAND` replaces the launch command for every crew agent profile.
The desktop app honors the same two variables.
Each value is a JSON array of strings, with the program first and its arguments after it:

```sh
CREWDECK_ASSISTANT_COMMAND='["/path/to/crewdeck-fake-acp-agent","--script","/tmp/assistant.json","--log","/tmp/assistant.jsonl"]'
```

These hooks exist for tests and development.
Invalid JSON is a one-line startup error.

`CREWDECK_CRASH_POINT` and `CREWDECK_CRASH_MARKER` are test-only crash hooks.
They exist only in test builds of the CLI: when `CREWDECK_CRASH_POINT` names a compiled-in crash point and execution reaches it, the process writes its id to the `CREWDECK_CRASH_MARKER` file and freezes, so a test can kill it at exactly that moment and restart the core on the same data folder.
The named points are `git.worktree.before-marker`, `git.discard.before-remove`, `crew.spawn.before-record`, `crew.spawn.after-record`, `crew.turn.before-ack`, `assistant.interrupt.before-confirm`, `assistant.settle.after-card`, `assistant.land.after-merge`, `assistant.turn.before-ack`, `assistant.answer.before-act`, `assistant.pull-request.after-cleanup`, `forge.open.after-push`, `forge.open.after-create`, `forge.merge.after-intent`, `forge.merge.after-send`, `forge.merge.after-record`, `forge.move.after-lock`, `forge.move.after-push`, and `forge.open-moved.after-claim`.
Release builds do not contain the hook.

`CREWDECK_TEST_KEYS_IN_MEMORY` is for tests and trials too, but every build of the CLI and the desktop app honors it.
When it is set, to any value, service keys, code host tokens and hook secrets stay in the memory of that process and are gone when it stops; the key store of the computer is never used.
`crewdeck-cli run` and the app say so once on stderr when they start.
Set it on the process that runs the core: the other commands only talk to that core.
See [the rule for trials](development.md#trials-that-add-a-key).

`CREWDECK_TEST_POLICY_FILE` names one more policy file for [remote access](remote-access.md), for tests and trials.
crewdeck reads it in addition to the real policy, so it can turn remote access off but never on.

## Restart recovery

A core that is restarted on the same data folder picks up where it stopped.
Builder crewmates that were live are resumed through ACP session loading when the agent supports it.
Session loading is retried a few times for transient failures.
When session loading still fails with an RPC error and a local crewmate had not acknowledged any inbox message, crewdeck starts a replacement agent session for that crewmate and redelivers the unfinished message; `run` reports this recovery as `resumed crewmate`.
Otherwise a builder crewmate that cannot be resumed is marked stopped with the reason, the assistant is told, and `run` prints the `was stopped` line.
A builder crewmate that had acknowledged a message is never restarted fresh.
A cloud builder crewmate is never restarted fresh either; when its session cannot be loaded, crewdeck also posts a card that asks what to do, see [Devin cloud workers](guide.md#devin-cloud-workers).
A builder crewmate of a task that was being moved to another computer is not resumed; press `Move to a computer` again, or run `move` for a move through GitHub, to finish or stop the move.
Review crewmates are not resumed.
An active review at startup is closed where possible, marked stopped with the reason, and the assistant is told to settle the task as done again for a fresh review.
The assistant loads its stored session when the agent supports it, retrying transient load failures; if loading still fails, it starts fresh with a summary of the open tasks and cards in its first prompt, and the fresh start is recorded in the activity history.
Inbox messages that were being handled at the stop are delivered once more with a note that an earlier attempt did not finish.
If a stop interrupts worktree creation before any crewmate starts, crewdeck recreates the worktree only when the partial copy is provably untouched; otherwise it leaves everything in place and tells the assistant.
An assistant interrupt or recovery request is recorded before it runs.
When the stop came before its confirmation, the redelivered prompt says that it may have happened and tells the assistant to inspect the current session state and complete the request if it did not happen.
For the assistant, a message that never finishes after several attempts is reported as unhandled instead of looping.
For a crewmate, the session is marked stopped after three unfinished attempts and the assistant is told instead of looping.
Normal quits alone never reach that limit, and once crewdeck starts shutting down the assistant and crew, no crewmate message is delivered.
A quit does not wait for an assistant that is still starting, also when crewdeck is starting it again by itself or after an agent check in Settings: crewdeck gives up that start, ends its agent process together with the programs it started, and then stops the crew as in any other quit.
An agent check that is still running, such as the model check before a review, is ended the same way, together with the programs it started.
A quit does not wait for a Git command that hangs while it removes a finished reviewer's checkout: crewdeck ends that command after about one second and removes the checkout at the next start.
A review turn that ends because the quit closes the reviewer does not count as finished either; the review itself counts only when the reviewer reported its verdict.
A crewmate turn that ends because the quit took away its open permission request does not count as finished: its message is delivered again with the note.
A crewmate answer that crewdeck had already received when it stopped that crewmate counts as finished and is not delivered again.
When a crewmate finishes by itself during the quit and its answer arrives too late, crewdeck cannot tell the two apart and delivers the message again with the note.
Open permission requests are expired because the agent process that was waiting for their answer is gone; their cards say that the request ended when crewdeck stopped and that the crewmate will ask again if it still needs it.
Stored merge answers are carried out once even when the stop came in the middle of the merge.
If crewdeck stops at the exact moment a merge is refused, the refusal note card can be missing, but the assistant is still told.
A message cut off after it started work can produce a `The assistant could not handle this` card instead of a `The assistant hit an error during this work` card.
Every write is synced to disk, so an abrupt stop, including power loss, cannot lose a committed task, card, answer, or message.
A database that fails SQLite's integrity check is reported as damaged at startup and left untouched.
If reviewer startup is interrupted after the review session is created and both close attempts fail, crewdeck can leave that session untracked.
Quitting crewdeck while a reviewer is still starting can leave its review checkout, diff file, and temporary reviewer state folder behind.

## Live Devin smoke run

Use a scratch git repository and a scratch data folder, never a project clone with a remote and never the default application data folder.
Build `crewdeck-cli` before starting the run, then do not build while the run is live.

1. Create the scratch repository with `git init -b main`, add one initial commit, and do not configure a remote.
2. Start the core with `env -u DISPLAY -u WAYLAND_DISPLAY crewdeck-cli --data-dir <scratch-data> --project <scratch-repo> run` in the background.
3. Wait for the ready line and check stderr for an assistant startup failure.
4. Send one small task with `crewdeck-cli --data-dir <scratch-data> --project <scratch-repo> say "<task>"`.
5. Poll `tasks`, `cards`, and `git -C <scratch-repo> branch --list 'crewdeck/*'` about every twenty seconds.
6. Inspect permission cards before answering them, and answer only commands that are safe for the scratch repository.
7. When the final local merge card is open, save the plain and JSON card output, inspect the task branch and commit, and answer `land` or `discard`.
8. After `land` or `discard`, wait for the task to reach `done` or `failed`, save final JSON output, and acknowledge any receipt note with `answer <card-id> ack`.
9. Stop the core with SIGINT, check its output and child processes, and scan the saved artifacts before writing the record.
