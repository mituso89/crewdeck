# crewdeck user guide

This guide is for a first-time user.
It follows the app as it works in v0.5.

## Install

Install crewdeck with [the install guide](install.md).
It covers Linux, macOS, and Windows packages.
It also explains the unsigned-package warnings on each platform.

crewdeck needs the system `git` command for project work.
Install Git and make sure `git --version` works in a terminal, as described in [the install guide](install.md#other-software-needed).

crewdeck needs one agent for the assistant: Devin or Claude.
Either one alone is enough for the whole path, from the first message to review and Land.
For Devin, install the CLI from the [Devin CLI quickstart](https://docs.devin.ai/cli).
For Claude, install Claude Code and the software listed in [the install guide](install.md#other-software-needed).
A project can also use Codex for its builder crewmates; before choosing it, sign in to Codex.

## First start

Open crewdeck.
The first screen says what crewdeck is and lists three steps.
Each step says in words whether it is done.

1. `Sign in to Devin`, or `Sign in to Claude` when the assistant uses Claude: crewdeck checks whether that agent is installed and signed in on this computer, because the assistant and new projects use it.
   If it is not, the step shows the command to run in a terminal, with a copy button.
   Run it, then choose `Check again`.
   `Agent settings` opens Settings at the Agents section, where you can choose the other agent.
2. `Add a project`: the button opens Settings at the Projects section.
   After you [add a project](#adding-a-project), crewdeck returns to the first screen.
3. `Give the first task`: `Write a task` puts the cursor in the message box.

You can do steps 1 and 2 in any order.
If crewdeck cannot tell whether the agent is signed in, step 1 says so and you can go on.
Settings stays open to you at any time through the gear button.

The steps go away when you send the first task and do not come back.
They show only while no project has ever been added to crewdeck's data folder, and then until the first task in that same run.
If you add a project and close crewdeck before the first task, it opens on the normal screen next time, with the message box ready.

### Signing in the assistant's agent

Sign in on the same computer to the agent the assistant will use:

```sh
devin auth login
claude auth login
```

You need only one of these commands.
Each one opens a browser sign-in flow or prints what to do next.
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
A check that gets no answer ends by itself after about 90 seconds, also when you have closed Settings.
Quitting crewdeck does not wait for a check: it ends every check that is still running, together with the agent it started.

On the first start of a new data folder, crewdeck chooses the assistant's agent once.
It takes Devin when the `devin` program is found and does not say that it is signed out, and otherwise Claude when it is found.
If it finds neither, it looks again at the next start, agent check, or added project.
New projects use the same agent for their builder crewmates.
You can change the choice at any time; see [Choosing the assistant and the reviewer](#choosing-the-assistant-and-the-reviewer).
If you used crewdeck before this choice existed, the assistant stays on Devin until you change it.

If the assistant's agent is not signed in, it cannot answer.
Your message comes back as a note card with a sign-in reason, such as `devin sign-in required`.
Run the sign-in command in a terminal, finish the browser sign-in, and send the task again.

If the assistant still cannot start, the note card gives the reason.
After fixing that cause, send the task again or restart crewdeck.

### How crewdeck finds agent programs

crewdeck first looks for each agent program on the `PATH` it inherited when the app started.
On Linux and macOS, it then starts the user's shell as an interactive login shell and reads its `PATH` when a program is still missing.
A shell that has not answered after two seconds is ended together with the programs its startup files started, and a quit in that time does the same.
The shell runs in a session of its own, so its startup files cannot use the terminal crewdeck was started from.
A startup program that detaches itself can keep running; so can one from a startup file that turns on job control itself, for example with `set -m` in `.bash_profile`.
When the desktop app was started from a terminal, a hanging startup program can also keep running if that terminal is closed, or Ctrl-C is pressed in it, during those two seconds.
A successful answer is cached while crewdeck stays open.
If a program is still missing, crewdeck checks the usual install folders.
On Linux and macOS these include `~/.local/bin`, `/opt/homebrew/bin`, and `/usr/local/bin`.
On Windows these are the usual user and system install folders for Devin and Node.js.
The same lookup covers `devin`, the `npx` and `node` programs used by the Claude and Codex adapters, and the `gh` program used by projects that finish with a [pull request](#pull-request) on GitHub, for [sharing a card](#sharing-a-card-as-a-link), and for [moving a task through GitHub](#moving-a-task-to-another-computer).

This means crewdeck can be opened from Finder, the Dock, or a Linux desktop launcher even when that app receives a short system `PATH`.
When a program is found, the Agents section shows its resolved path, so you can see exactly which binary crewdeck will start.

### Choosing the assistant and the reviewer

Settings > Agents starts with two choices for the whole app.

`Assistant` is Devin or Claude.
You can change it while crewdeck runs.
The assistant finishes the turn it is working on, for up to one minute, and then the other agent takes over.
Messages that are still waiting are kept and handled by the new assistant.
The new assistant starts with a summary of the open tasks and cards, not with the earlier conversation.

`Reviewer` is `Automatic`, Devin, or Claude.
`Automatic` uses the same agent as the assistant, so it works when only one of them is installed.

Codex cannot be the assistant or the reviewer, because its own tools cannot be turned off.

On Claude, crewdeck starts the assistant with every built-in Claude tool off: no file, shell, search, web, notebook, or sub-agent tool.
It has only crewdeck's own tools.
Your Claude settings, hooks, plugins, skills, tool servers, and instruction files, in your home folder or in a project, are not loaded for the assistant or the reviewer.
This also means that a custom gateway set in your Claude settings file does not apply to them.
Settings that an administrator manages for the whole computer can still apply.
crewdeck asks Claude which tools it has before the first message and does not start the assistant if anything else is there.
It also refuses any other tool request, and stops the session if another tool still runs.

### Claude and Codex

Each project chooses the agent for its builder crewmates in Settings > Projects.
[Review](#review) explains which agent reviews the work.
New projects use the assistant's agent, or Devin until one is chosen.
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

Claude Code saves its sessions in the `projects` folder of its config folder, which is `~/.claude` unless `CLAUDE_CONFIG_DIR` names another one.
The assistant and Claude builders need their saved sessions to continue after a restart, so crewdeck leaves those alone.
A review and a check of Claude or its models are never continued, so crewdeck asks Claude not to save them.
Claude can still save a very large tool result during a review.
crewdeck removes that review's folder when the review is over, or at the next start after a crash.
It does so only when the folder did not exist before the review and is empty or holds nothing but saved tool results, and it never follows a link.
Otherwise it leaves the folder in place.
A folder can also stay when the computer restarts right after a crash.

Earlier versions left a small folder for each review and model check, and crewdeck does not delete those.
On Linux their names start with `-tmp-crewdeck-review-` or `-tmp-crewdeck-model-check-`; on macOS and Windows the first part of the name differs.
The check in Settings > Agents left names that end with `-agent-check-claude-cwd` or `-agent-check-claude-pictures-cwd`.
They are not needed any more.
To remove them on Linux, quit crewdeck, look at the list, and then delete the folders you recognize:

```sh
ls -d ~/.claude/projects/-tmp-crewdeck-*
rm -r ~/.claude/projects/-tmp-crewdeck-review-<id>
```

Codex builders run in a sandbox on Linux and macOS, but not on Windows by default; its limits are described in [What workers can read](#what-workers-can-read).

To choose the model of Claude builders or of reviewers, use the project's row in Settings > Projects; see [Choosing a Claude model](#choosing-a-claude-model).
On Devin, the assistant uses Devin's default model.
On Claude, it uses `sonnet`.
Local Devin builders use `swe-2`, Claude builders use `opus` unless the project has another model, and Codex builders use `gpt-6-luna` when the account offers it and the Codex default model otherwise.

### Choosing a Claude model

Each project can set the model of its Claude builders and of its reviewer.
Both start as `Automatic`, which is what crewdeck did before these choices existed: `opus` for a Claude builder, and a model different from the builder's for the reviewer.

1. Open Settings > Projects and find the project.
2. Set **Crew agent** to Claude to see **Claude builder model**.
   **Reviewer model** is there for every crew agent.
3. Pick a model from the list, or choose `Type a model name…`, type the full name, such as `claude-opus-5-6`, and choose `Save`.

The list shows what the installed Claude offers.
A short name such as `opus` means the version that the installed Claude Code gives to that name, so it can move to a newer version when Claude Code is updated.
The Claude Code that crewdeck starts, 2.1.341, runs Opus 5.5 for `opus` and Sonnet 5.5 for `sonnet`, and does not list Opus 5.6.
Type `claude-opus-5-6` to ask for Opus 5.6.
Anthropic recommends Claude Code 2.1.354 or later for Opus 5.6 and Sonnet 5.6; until crewdeck starts such a version, a typed Opus 5.6 works with the general settings Claude Code uses for a model it does not know, such as a lower output limit.
`fable` runs only when you pick or type it.

A change applies to the next crewmate or review that starts.
A running crewmate keeps its model, also after crewdeck restarts.
The task record and the short task summary show the model that Claude reports it is using.

When Claude does not accept the model, for example because your account cannot use it, crewdeck names the model and says how to go back to `Automatic`:

- If Claude refuses it at the start, no crewmate is started and the task waits.
- If Claude refuses it later, the crewmate stops and crewdeck keeps its message, however often that happens.
  Change the model, then tell the assistant to continue: the same crewmate gets the kept message on the new model.

The rules for reviewers are in [Review](#review).

## Adding a project

A project is a folder that is a git repository, on this computer or on [one of your other computers](runs-on.md).

1. Open Settings.
2. Open the Projects section.
   When crewdeck has no project, the `Add a project` button of the first start, or `Add a project to start` at the bottom of the window later, does steps 1 and 2 at once and returns to the main screen after the project is added.
3. Type the repository path, or choose `Choose folder` and pick it.
   To clone a repository instead, or to add a project on another computer, see [The computer a project runs on](runs-on.md#add-a-project).
4. Choose `Add`.

If the folder is inside a repository rather than at its root, crewdeck uses the repository root.
The project then appears in the Projects list.

Each project row has a `Crew agent` choice: Devin, Claude, or Codex.
This choice applies to new builder crewmates for that project.
It does not change the assistant.
The model each agent's builders use is listed in [Claude and Codex](#claude-and-codex).
When Codex is chosen, its builders run in a sandbox on Linux and macOS, but not on Windows by default; see [What workers can read](#what-workers-can-read).
Rules in your Codex configuration (`~/.codex/rules`) can still run commands without asking crewdeck.
The row also shows the sign-in or install status for the chosen agent.
A task keeps the agent of its first builder for every later builder, even if the project setting changes later.

The `Finish` choice on the row is `Land here` or `Pull request`.
`Land here` is the default and pushes nothing.
With `Pull request`, crewdeck pushes each finished task branch to GitHub, GitLab or Azure DevOps and opens a pull request; read [Pull request](#pull-request) before you choose it.

`Share cards` is off for every project until you turn it on; see [Sharing a card as a link](#sharing-a-card-as-a-link).

Removing a project only removes it from crewdeck.
It never deletes your project folder or any files in it.
crewdeck refuses to remove a project that still has open tasks.
Its [standing directions](#standing-directions) stop applying, and come back if you add the same repository again.

The input pill names the project that gets your message; see [Choosing the project](#choosing-the-project).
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

The task prompt sent to the cloud includes the [standing directions](#standing-directions) that apply to the project, so never put secrets in a direction.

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

### Pictures, text files and long pastes

You can send pictures and text files with a message.

- Paste a picture, such as a screenshot, with Ctrl+V, or Cmd+V on macOS, while the cursor is in the pill.
- Drop picture or text files from your file manager anywhere on the main screen; the pill lights up and takes them.
- Paste a long text: more than 2,000 characters or more than 40 lines becomes a text file by itself.
  `Put back as text` turns it into ordinary message text again.

Each attachment appears in the pill with its name and size before you send.
Choose it to see the picture larger or to read the text, and choose the cross to remove it.
Tab reaches all of these, and Escape closes the larger view.
You can send attachments without any text.

crewdeck looks at the content of a file, not at its name.
It accepts PNG, JPEG, GIF and WebP pictures and plain text files in UTF-8, such as logs, code and Markdown.
SVG and HTML files count as text; crewdeck never draws them.
A damaged picture, for example one whose download stopped partway, is refused, because an agent could reject the whole message for it.
crewdeck does not follow symbolic links: when you drop one, it is refused, so drop the file itself.
The limits are:

| What | Limit |
| --- | --- |
| One picture | 3.5 MB |
| One text file | 200 KB |
| Files in one message | 8 |
| All files in one message | 10 MB, of which at most 400 KB text |
| All files kept for one task | 50 MB |

When a file is refused, the pill says why, and the other files stay.
The limit for one task counts the files of all your messages that the assistant gave to that task, as long as their content is stored.
When a file would pass it, crewdeck gives the task none of the new files and tells the assistant, which can leave files out or create a new task for them.
crewdeck never sends your message without a file you attached to it: if one cannot go, nothing is sent and your text and files stay in the pill.
Like unsent text, unsent attachments are gone when you close crewdeck.

#### What the crew gets

crewdeck itself passes the files on to the crewmate that does the work, whole and unchanged.
The assistant sees the list of files, the first 1,000 characters of each text, and the pictures if its agent accepts them; it can read more of a text when it needs to.
When one message leads to several tasks, the assistant can choose which files go to which task, and otherwise each task gets all of them.
Files chosen for one task do not go to the crewmate of another task by themselves.
When you attach files to a later message, crewdeck does not guess whether the crewmate of a task that already exists needs them: it sends that crewmate nothing until the assistant has said which of the files to send, or none.
A file of the task that was left out at the start comes with the assistant's next message to its crewmate, unless it leaves it out again, for example because you agreed to do without it.
A message you send yourself from the `Worker` tab of the task record is text only.
The task record shows under `Attached` which files the crewmate got, and under `Not sent` which files of the task it did not get; you can open both there.
A review crewmate gets the files that the crewmate got.
If its agent does not accept pictures, crewdeck tells it which ones it did not see.

A crewmate gets a picture only when its agent says that it accepts pictures.
crewdeck checks this for the project's crew agent when you attach a picture, and tells you in the pill if it does not.
[Devin cloud workers](#devin-cloud-workers) do not get pictures: crewdeck refuses the picture in the pill and says so.
Text files reach every crewmate, also in the cloud, so do not attach secrets.

#### How long files are kept

Files you sent are kept in crewdeck's data folder and last across restarts.
crewdeck puts them in your project's Git data only for [moving the task](#moving-a-task-to-another-computer), already when it shows the preview, and never among your project's files.
crewdeck removes the content 30 days after you sent it, once the assistant has handled the message and every task that uses the file is finished.
If that clean-up fails, crewdeck still starts and still takes your messages, and tries again with your next message or the next start.
The name and size stay in the conversation and in the task record, and opening the file then says that its content is no longer stored.
When you start such a task again, crewdeck does not quietly start a crewmate without the file: the assistant tells you and asks you to attach it again.
Removed does not mean erased: crewdeck no longer uses the content, but parts of it can stay readable in the database file on your disk until crewdeck writes over that space.

The `crewdeck-cli` command sends text only.

### Choosing the project

The name beside the send button is the project your message goes to.
With one project it is plain text.
With two or more it is a picker: click it, or press Tab from the text and then an arrow key to open the list.
The arrow keys move through the list, Enter picks a project and returns to the text, and Escape closes the list without a change.

The picker starts on the project you last sent a message to, also after a restart, and otherwise on the first project.
It never changes by itself while there is text or an attachment in the pill, unless that project is removed.
Then crewdeck picks another one, says so above the pill, and keeps your text and attachments.
When you [change the computer](runs-on.md#change-the-computer-of-a-project) of that project, your text and attachments stay with it.
While the pill is empty, the picker goes to a project that you just added or moved.

A long name is shortened; rest the pointer on it to read it in full.
Projects with the same name also show the part of their folder path that differs, such as `api (work)`.

After you send, the line above the pill says which project the message went to.
For a project on another computer, it can say that the message [waits](runs-on.md#when-that-computer-is-out-of-reach) instead.
Requests you make on a task, such as `Mark done`, always go to that task's project, whatever the picker says.

### What happens next

The assistant reads the request, plans the work, and starts one or more crewmates.
Each crewmate works in its own git worktree on its own branch.
You do not need to create or clean up those worktrees yourself.

The assistant does not edit files or run shell commands itself.
It delegates that work to crewmates.

The latest exchange with the assistant appears above the input pill.
This is not a full chat history.
After a reply is handled, the line disappears after thirty minutes.

You can send more direction as another message while work is running.
Write plainly, and check the project in the pill before you send.
Cards are still the place for decisions.

## Standing directions

A standing direction is a lasting rule for how the crew works.
Tell the assistant once, for example:

```text
From now on, write the tests first, for all projects.
```

The assistant keeps the rule in your own words and says back what it kept and for which scope: one project or all projects.
If you did not say which, it asks before keeping anything.
Only messages you type can become a direction.
crewdeck checks that the kept words are in one of your recent messages, so text from a crewmate, a card, a repository file, or tool output cannot be kept as one.

Settings > Directions lists every direction.
There you can add one, edit its text, change its scope, or delete it.
A direction can have up to 500 characters, and crewdeck keeps up to 20 for all projects plus up to 20 for each project.

Every new builder and review crewmate is given the directions for all projects and those for its own project.
A change applies to the next crewmate started; one that is already working keeps the directions it started with, also after a restart.
The assistant gets the list whenever it starts a fresh conversation, so your rules last longer than one conversation.

Directions are guidance only.
A direction never lands or merges work, never answers or skips a permission card, and never skips a review, whatever it says.
The parts of crewdeck that decide those things do not read directions.
A crewmate is told that its task and crewdeck's safety rules come first, and like any guidance to an agent, a direction can be missed.

Do not put passwords, keys, or other secrets in a direction.
Directions are sent to the agents with the prompt, and for [cloud workers](#devin-cloud-workers) they go to Devin's cloud with the task.

Removing a project hides its directions and stops applying them.
They stay in crewdeck's data folder and come back if you add the same repository again; to remove them for good, delete them before you remove the project.

## Service keys

Settings > Service keys holds keys for services that crewdeck will connect to for you, for example a personal access token for GitLab or Azure DevOps.
crewdeck uses a saved key itself and never gives one to the assistant or a crewmate.
The access tokens of your [code hosts](code-hosts.md) are kept here too.
The addresses and signing keys of your [hooks](hooks.md) are kept here too.

[Service keys](service-keys.md) explains how to add a key, also on a computer without a desktop, where the keys are kept, and what happens when the key store does not work.

## Your other computers

Settings > Computers connects crewdeck to your other computers that run crewdeck, with the SSH sign-in you already have.
It shows whether each one can be reached, its crewdeck version, its agents, its free disk space and what is missing there.

Their tasks and cards then appear in this window, with the name of the computer, and you can answer and steer them from here.
[One window for all your computers](one-window.md) explains what you see, and what happens when a computer is out of reach.
A started task can [move from one of them to another](move-to-a-computer.md).

The switch `Let my other computers in` in the same place is for the other direction, and it is off until you turn it on.
It lets anyone who can sign in to this computer over SSH as you use this crewdeck from another computer.

[Your other computers](computers.md) explains how to add one, what the switch allows, how crewdeck protects it, and what to do when a computer does not connect.

A project can run on one of them.
[The computer a project runs on](runs-on.md) explains how to add a project there, what happens to messages while that computer is out of reach, how to change the computer of a project, and how to sign in there.
[Live copy and take over](live-copy.md) explains how this computer keeps a copy of another one and goes on with its work when that one breaks.
An administrator can turn all of this off for a computer, and moving tasks too; see [Turning remote access off for an organization](remote-access.md).

## Required checks

You can give each project up to five commands of its own, such as `npm test`, that crewdeck runs by itself on finished work.
Work cannot land until they pass.
[Required checks](checks.md) explains how to set them up, when they run and what happens when one fails.

## Hooks

A hook tells your own tools what happens in crewdeck, for example in a Teams channel when a card needs you.
It can also run a script of yours, or fetch the text of a ticket for the crewmate when a task starts.
Add one in Settings > Hooks.

[Hooks](hooks.md) explains the kinds of hook, what a message holds, how it is signed, and when a hook is paused.

## Azure DevOps tickets

crewdeck can read a ticket on Azure DevOps, comment on it, change its state and create a new one.
[Azure DevOps tickets](tickets.md) says how to set it up, and what goes by itself and what asks you first.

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
They run only while the app or a `crewdeck-cli` core is open and the computer is awake; see [Keeping the computer awake](#keeping-the-computer-awake).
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
All of this also works without the window, with [some limits on Linux](no-screen.md#keeping-the-computer-awake); the switch is only in the desktop app.
Inside WSL, crewdeck cannot keep Windows awake: Windows can go to sleep while a crewmate works, and Settings says so under the switch.

## A computer with no screen

`crewdeck-cli service on` runs crewdeck without a window on Linux and macOS, now and after each restart.
[A computer with no screen](no-screen.md) explains what each system needs for it.
To use that crewdeck from another computer, read [Using crewdeck over a private network](private-network.md).

## Updating crewdeck

Open Settings > General.
The `Version and updates` row shows the installed version.
crewdeck looks for a newer version only when you press `Check for updates`; it never checks, downloads or installs by itself.

When there is a newer version, the row names it and shows `Update and restart`.
Nothing is downloaded before you press that button.
crewdeck then:

1. downloads the update over HTTPS,
2. checks that the file is signed with crewdeck's update key for exactly that version,
3. puts the new version in place, quits in the normal way and opens again.

Running agents stop with the quit and go on after the restart, as after any other quit; see [What happens after a crash](#what-happens-after-a-crash) for what is kept.
A review that is running has to start again, and an open permission card expires until the crewmate asks again.
Finish or answer those first if you do not want to repeat them.

If there is no connection, the download is cut off, the signature is wrong or the disk is full, the row says so and the installed version stays.
crewdeck accepts an update only over HTTPS and only with crewdeck's signature, and neither check can be turned off.
It never updates to an older version.

From another computer, you can start the same update with `Update there`; see [Versions and updates](computers.md#versions-and-updates).

### Which installs can update themselves

| Install | In-app update |
| --- | --- |
| Linux AppImage | Yes. The `.AppImage` file is replaced where it is, under the same file name, so its folder must be writable for you. |
| Windows installer | Yes. crewdeck closes, the installer runs with a progress bar, and crewdeck opens again. |
| macOS app | Yes, when crewdeck is in a folder that can be changed, such as Applications. Opened straight from the `.dmg`, it cannot update. |
| Debian package | No. The row says so and shows no button. Download the new `.deb` and install it with `apt`. |
| Unpacked AppImage, or a program that does not come from one of these packages, such as a plain `cargo build` | No. The row says so and shows no button. |

crewdeck v0.2.0 has no updater, so the step from v0.2.0 to a newer version is a normal download and install.

On macOS, crewdeck is not signed with an Apple developer certificate.
The update does not need one: it is checked with crewdeck's own update key.
But macOS cannot tell that the new version is the same app as the old one, so it can ask again for permissions you already gave, such as access to a folder or the keychain.
It can also ask whether crewdeck may change apps on this Mac.
If macOS refuses the update or does not open the new version, install the new `.dmg` by hand as described in [the install guide](install.md#macos).

On Windows, stop any running `crewdeck-cli` first, because the installer cannot replace a program that is in use.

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

In a project where you turned it on, a Share button on decision and note cards makes a link for someone else; see [Sharing a card as a link](#sharing-a-card-as-a-link).

Three small buttons beside the pager switch how the deck is shown:

- The list shows one row per waiting card with its kind, task key, title, task, and time. Click a row to open that card.
- The stack, the default, shows one card at a time.
- The conversation shows your messages, the assistant's replies, the cards, and your answers as one thread with day and time dividers. Click a card that is still waiting to open it.

Cards grow with the window height, so most of them can be read without scrolling.
The expand button, or Ctrl+I, maximizes the card to fill the window while its text keeps a readable width.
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
There is no choice that allows everything.

When a shell command is a known test, lint, format check, type check or build, the card also has a quieter `Allow and remember for this project` choice below the two buttons, next to the exact command.
It has no number key and is never highlighted.
See [Remembered commands](#remembered-commands).

Be especially careful with shell commands.
crewdeck shows the command on the card, but it does not check every path inside a shell command.
See [What workers can read](#what-workers-can-read) before approving access outside the project.

A crewmate is not allowed to answer your cards or change your settings with `crewdeck-cli`.
`crewdeck-cli` refuses every command that acts as you when it was started by the assistant or a crewmate, on Devin, Claude or Codex.
That is every command except the reading commands listed in [the CLI reference](cli.md#global-flags).
A crewmate can still ask to run such a command, and you see a card for it like for any other command.
Choose Reject: a crewmate has no reason to run it.

**A command that you allow, now or by remembering it, still runs as you.**
It can use everything your account can use on this computer: your files, the programs you are signed in to, and crewdeck's own data.
`crewdeck-cli` refuses the crew, but it is not a wall.
It knows a crewmate by a marker that crewdeck gives to everything a crewmate starts.
If you allow a command, or have remembered one, and that command also removes the marker, `crewdeck-cli` does not refuse it, and it can answer a card or change your settings.
So read a card that names `crewdeck-cli` with special care.
Read every command before you allow it, and remember only commands whose scripts you trust.

### Remembered commands

A remembered command runs without a card, for one project, every time a crewmate asks for exactly that command.
Use it for commands you would always allow, such as the project's test, lint and build.

**A remembered command also runs code the crewmate has just written.**
`npm test` runs whatever the tests and scripts contain at that moment, so a remembered command is as powerful as that code.
Do not remember a command you would not run on the crewmate's unreviewed work.

Only you can add one:

- On a permission card, choose `Allow and remember for this project`.
- In Settings > Projects, type the exact command under `Remembered commands` and press `Add`.

Agents, repository files and command output cannot add, suggest or change one.
The same list in Settings > Projects shows every remembered command and deletes it.
Deleting works at once, also for a crewmate that is already running: its next request gets a card.

The match is exact, character by character, including spaces.
One more argument, other quoting or a trailing character is a different command and gets a card.

Only these commands can be remembered.
Every other command gets a card with `Allow once` and `Reject` only.

| Program | Accepted forms |
| --- | --- |
| `cargo` | `test`, `clippy`, `check`, `build`, `fmt --check`, `fmt --all --check` |
| `make`, `just`, `rake` | a target name, such as `make test` |
| `npm`, `pnpm` | `test`, `run <script>` |
| `yarn` | `test`, `run <script>` without arguments, because `yarn run` can also start an installed program |
| `bun` | `test` |
| `go` | `test`, `vet`, `build`, with packages written as `.` or `./...` |
| `deno` | `test`, `lint`, `check`, `fmt --check`, with files written as `./<path>` |
| `node` | `--test` |
| `pytest`, `mypy`, `flake8` | with files or folders, also as `python -m <name>` |
| `ruff`, `black` | `ruff check`, `ruff format --check`, `black --check`, also as `python -m <name>` |
| `python` | `-m unittest` |
| `eslint`, `prettier`, `tsc`, `jest`, `vitest` | `eslint`, `prettier --check`, `tsc`, `jest`, `vitest run` |
| `rspec`, `rubocop` | with files or folders |
| `gradle`, `gradlew` | the tasks `test`, `check`, `lint`, `build`, `assemble` and `classes`, also as `:app:test` |
| `mvn`, `mvnw` | `test`, `verify`, `compile`, `package` |
| `dotnet` | `test`, `build` |
| A script in the project | a relative path with a `/`, such as `./scripts/test.sh`. A path through `node_modules`, `venv`, `env`, `vendor` or a folder that starts with a dot is not a project script |

`bundle exec`, `uv run`, `poetry run`, `pipenv run`, `pdm run`, `hatch run` and `rye run` are accepted directly before one of these forms.

An installed tool named by its path, such as `node_modules/.bin/eslint src`, is accepted only in the form listed for that tool.

The form is read strictly:

- The program and its subcommand come first. `npm --silent test` and `make -C ui test` get a plain card.
- Only a few common flags are known, such as `--locked` for `cargo` and `-x` for `pytest`. Any other flag gets a plain card, for example one that changes the folder or configuration, such as `--prefix`, `--config` or `--manifest-path`. A script in the project can have any flag.
- Short aliases, such as `npm t`, are not accepted.

These always get a card, also inside an accepted form:

- Anything other than plain letters, digits, spaces and `_-./:=@+,`. This leaves out quotes, variables, pipes, redirection, `;`, `&`, several lines and wildcards.
- A variable set before the program, such as `CI=1 npm test`.
- A network address.
- A path outside the project, an absolute path or one with `..`, and a credential file such as `.npmrc`. This also holds for the value in `--flag=value` and for a link that leads out of the project.
- Subcommands, targets, package scripts and project scripts named with a word that publishes, installs or fetches, such as `npm ci`, `make deploy-prod`, `npm run release-all` and `./scripts/deploy.sh`. The arguments of package scripts and project scripts are checked too. Test filters and the values of known flags are not, so `cargo test login` and `dotnet build -c Release` are accepted.
- A target, package script or project script named after a shell, an interpreter, `git`, or a program that starts other commands or uses the network, such as `cross-env`.
- A request that reports a folder other than the task worktree, a changed environment, or a command crewdeck cannot read clearly.
- A Claude command when crewdeck does not know that it runs in the top folder of the task worktree.

The same check runs each time, so a saved command that no longer passes also gets a card.
It reads the command text and the paths in it, not what the command does.
A script with a harmless name can still do any of these things.

The secret-file rules come first: a command that plainly names a secret path is refused even when it is remembered.
Every command allowed this way is recorded in the task's activity as `Allowed without a card`, with the command.
crewdeck passes a one-time allow to the agent each time and never changes the agent's own settings.

Remembered commands work for local Devin and Claude crewmates.
Codex crewmates still ask every time, because Codex asks when it wants to run a command outside its own sandbox.
Reviewers and Devin cloud workers never use them.

A remembered command belongs to the top folder of the task worktree.
Claude's shell stays in a folder after `cd ui`, and its request does not name the folder.
So Claude also reports the folder of each shell command to crewdeck, through a hook that crewdeck adds to the session.
crewdeck skips the card only when the report for that same command names the top folder.
A command in another folder, such as `ui`, or in a separate worktree of a Claude subagent gets a card, and so does a command without a clear report.
After `cd ui` the cards come back until Claude returns to the top folder.

Your own Claude hooks and those of the project keep working.
When Claude settings turn hooks off or limit the addresses they may call, no report arrives and every remembered command gets a card with Claude.
The report names the folder in which Claude starts the command.
It does not show a `cd` inside your own shell aliases or functions, or in a script that your Claude hooks load before each command.

Removing a project deletes its remembered commands, also when you add the same folder again later.
A project belongs to its folder path: if you rename or move the folder and add it again, it is a new project with no remembered commands.

### Merge cards

A merge card appears when finished work is ready to leave its task branch.
It summarizes the commits, files, branch, and head commit.
When independent review ran, the review summary comes before those facts.
When the project has [required checks](checks.md), the card lists them with their results.
What landing and discarding do is explained at the end of the card.
When the work cannot land until its branch is rebased, the card starts with that reason.

Below its text, the card shows two lines:

- The review findings: how many there are, and the first one with its place. `No findings` means the reviewer reported none, and `No review of this commit` means that nobody reviewed the exact commit on the card. Findings of an older commit are never shown.
- The change: how many files it touches, with the lines added and removed. A file whose name suggests secrets, such as `.env`, `.npmrc` or `id_ed25519`, is named here, so you notice it before landing.

Press `See the change`, or Ctrl+I, to make the card large.
The large card lists every finding in the reviewer's words, and every changed file with the kind of change and its line counts.
Renamed, deleted and binary files are marked as such.
Click a file, or move to it with Tab and press Enter, to open its diff beside the list.
Escape or `Close diff` closes the diff, and Escape again returns the card to its usual size.
`Land`, `Discard` and their keys work the same at both sizes.

The files and the diff are read from the commits on the card, not from the files on disk, so they show what `Land` or `Merge` would add to the target branch.
They compare the start and the end of the work: a file that one commit adds and a later commit removes again is not listed, although both commits land.
crewdeck ignores settings in the repository that would hide a file from a diff or run a program to show it.
Control characters and characters that reverse the reading direction are shown by name, such as `U+202E`, so text cannot pretend to be something else.
Large changes are cut: the list shows up to 300 files, with possible secret files first, and a diff shows up to 3,000 lines, 512 KB of text and 2,000 bytes of each line.
The card says when something is cut and how much.
For the rest, use git in the project repository with the branch name shown on the card:

```sh
git log --stat <target-branch>..<task-branch>
git diff <target-branch>...<task-branch>
```

A card that [lands](#landing-several-tasks-together) or [merges](pull-request-batches.md) several tasks together names no task branch; use the combined commit shown on it instead.

The usual choices are `Land` and `Discard`.
In a project that finishes through pull requests, they are `Merge` and `Discard`; see [Pull request](#pull-request).
When a required check failed, the card offers `Check again` instead of `Land`; see [When a check fails](checks.md#when-a-check-fails).
`Discard` always asks you to confirm, whether you click it, press its number, or run it from command search.
Press `Discard work` to go on, or `Go back` or Escape to return to the card with nothing changed.
The question starts on `Go back`, and number keys do nothing while it is open, so pressing or holding a key by accident does not discard.
`Land` has the bright button because the assistant offers the card only when it considers the work finished.
The assistant carries out the choice after you answer.
If the assistant is down, your stored answer waits and is carried out when it is back.
See [Landing locally and GitHub](#landing-locally-and-github) before choosing.
When several finished tasks fit together, one more merge card can land them in one press; see [Landing several tasks together](#landing-several-tasks-together) and [Merging several pull requests together](pull-request-batches.md).

### Sharing a card as a link

You can give a decision or note card to someone else as a link.
They read the question and its options in a browser.
They cannot answer it, and comments they write on the page do not come back to crewdeck.

Sharing is off for every project.
To allow it, open Settings, open the Projects section, and turn on `Share cards` for that project.
Do this only if the project's cards may leave this computer: a card can hold work content, and the link lives in your own GitHub account.

It needs the [GitHub CLI](https://cli.github.com) `gh`, signed in with `gh auth login`.
The project itself does not have to be on GitHub.

1. Press the Share button, the arrow pointing up, at the top right of the card.
2. Check the text. It is exactly what will be sent, with the name of the GitHub account it goes to.
3. Press `Create link`. Nothing is sent before that.
4. Press `Copy link` and send the link to the reader.

**What is sent.**
crewdeck puts one text file in a secret GitHub gist: the title, the text and the options of the card, and a last line that says it is a copy.
The description of the gist names crewdeck and the card's internal id.
Your answer, your note, and later changes are not sent.
Permission and merge cards have no Share button, because they can show commands and code details.
Scripts, styles and pictures are removed, and the real address of each web link is written out.
Your home folder path, passwords inside web addresses, and tokens in well-known formats are replaced with `[removed]`.
crewdeck cannot recognize other secrets, names or company details, so read the text before you create the link.

**Who can read it.**
"Secret" means that the gist is not listed or found by search.
Anyone who has the link can open it without signing in, and GitHub can read it too.

**Removing a link.**
Press Share on the card again, or find the card under `Shared cards` at the end of Settings > Projects, and press `Remove link`.
This deletes the gist.
The page can stay visible for a short time after that.
It cannot undo what someone already read or copied.
Turning `Share cards` off, or removing the project from crewdeck, keeps the links that exist, and you can still remove them in that list.
If you add a removed project again, `Share cards` starts off.

`gh` can be signed in to several accounts and uses one at a time; `gh auth switch` changes it.
A link can only be removed with the account that made it, so crewdeck tells you when `gh` uses another one.
While a link is being created, you can close the Share dialog and come back; the dialog and the list then show `Creating link...`.
If GitHub does not confirm a new link, for example because the network failed, the card stays in the list without an address.
Remove it there, then share the card again.

Crewmates and the assistant cannot share a card.

### Card notifications

When a card needs your answer and the crewdeck window is not in front, crewdeck shows one quiet system notification.
Not in front means that another window has the focus, or that the crewdeck window is minimized or hidden.
Decision, permission, and merge cards notify; note cards do not, because nothing waits for them.

The notification shows the kind of card, the task key, and the card's title cut to one short line.
It never shows the command, file contents, or the text of the card, because it can appear on a lock screen.
The title of a decision card is written by an agent.

A pull request card notifies when it starts to need you, for example when Merge is offered, a check failed or there is a conflict; it stays quiet while it only waits for checks or for the code host.
Each card notifies at most once, also after a restart and after you put it aside and bring it back.
A card that arrives while the window is in front, or while notifications are off, is not notified later.
Cards that are already waiting when crewdeck starts are not notified either: the window that opens shows them.
Cards on [your other computers](#your-other-computers) notify here too, with some rules of their own; see [Notifications](one-window.md#notifications).

To turn notifications off, open Settings > General and switch off `Card notifications`.
They are on by default.
If crewdeck cannot reach a notification service on the computer, that row says so and cards show only in the window.
On Linux, crewdeck checks for the service when you open Settings; inside WSL it checks Windows first, see below.
On macOS and Windows, crewdeck only knows after a notification has failed to send, and macOS may not report every failure.
The message goes away after a notification is sent, or on Linux after a check that succeeds.
Your system's own settings, such as Do Not Disturb, can still hide a notification, and crewdeck cannot see that.

#### Inside WSL

WSL usually has no notification service of its own, so crewdeck shows its notifications in Windows when it runs inside WSL.
It uses the Windows PowerShell that comes with Windows 10 and 11, so there is nothing to install and crewdeck changes no Windows setting.
Windows therefore names Windows PowerShell as the sender, and the notification carries the word crewdeck.
crewdeck gives a click on the notification no action of its own: go back to the crewdeck window to answer the card.

If crewdeck is certain that Windows did not show a notification, it uses the notification service of the WSL system instead, when there is one.
If it cannot tell, because Windows did not answer in time or gave an unexpected answer, it does not send the notification a second time.

If neither can be used, or crewdeck cannot tell, the `Card notifications` row in Settings says why notifications cannot reach Windows:

- This WSL system is set not to start Windows programs (WSL calls this interop).
- No Windows drive with Windows PowerShell is mounted in this WSL system.
- This WSL system was not started from the Windows desktop, for example by a service, a scheduled task or a remote login. Start crewdeck from a WSL terminal that you opened on the desktop.
- Notifications are turned off in Windows, for all apps or for Windows PowerShell.
- Windows PowerShell could not run, did not answer within 20 seconds or reported an error.

Cards still show in the crewdeck window in each of these cases.

### Keyboard shortcuts

Rest the pointer on a button, or move keyboard focus to it, to see its name and its key.
Hold Ctrl to see the keys of everything on the screen at once; while you type in a text field, only the keys that work there appear.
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
| Ctrl+I | Maximize or restore the shown card; on a merge card this shows the change |
| Ctrl+D | Put the shown card aside |
| Alt+1 | View cards as a list |
| Alt+2 | View cards one at a time |
| Alt+3 | View the conversation |
| Ctrl+B | Open or close the task board |
| Ctrl+, | Open Settings |
| Escape | Go back from the Discard question, close a diff, close an overlay or Settings, or remove focus from an input |

Folding the docks, opening schedules and closing Settings have no key by default; run them from command search.

While you type in a text field, only Ctrl+K, Ctrl+L, Ctrl+E and the answer keys Ctrl+1 to Ctrl+9 act as shortcuts, so you can answer a card with the note you just wrote.
If you change the key of one of these commands, the new key works there instead.
Other keys reach the field as usual.

The first time you click something with the mouse that has a key, a small tip at the bottom names the key.
It appears only once per command, even after crewdeck restarts, and never for a command whose key you have already used.

### Changing keys

Open Settings, then Keyboard, to see every command with its key and which of your keys work while you type in a text field.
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

- `Info`: the brief, the task's [attached files](#what-the-crew-gets), the worker's latest report, the worker's agent and model, its worktree, the project, the card count, and when the task was opened and last changed. For a discarded task or one started from its saved work, it also shows the saved work and links the two tasks. For a task that moved here or away, it says so.
- `Timeline`: one bar per lane (working, waiting on you, in line, in review) with the total time on the right, built from the recorded state changes. A `Combined review` bar appears when the review of several tasks that [land](#landing-several-tasks-together) or [merge](pull-request-batches.md) together is recorded on this task. Time after the last recorded change is shown as not recorded when the stored history does not reach the task's current state.
- `Cards`: every card the task sent, with its state; a card still waiting for you can be opened in the deck.
- `Activity`: the activity feed for this task only.
- `Worker`: the worker's transcript (the brief it got, its replies and status reports, the cards it sent, and every steer it got after the brief, whether from you or the assistant), a status line, and a field to steer the worker. Press Enter to send.

`Cancel task` and `Mark done` send that request to the assistant, which settles the task the usual way, including review and merge questions.
`Move to a computer` appears on an open task that a crewmate has started on, and sends it to your other computer; see [Moving a task to another computer](#moving-a-task-to-another-computer).
`Start again` appears on a discarded task; see [Starting a discarded task again](#starting-a-discarded-task-again).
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
The reviewer runs on Devin or Claude, as chosen under `Reviewer` in Settings > Agents, no matter which agent built the work.
`Automatic` uses the assistant's agent; see [Choosing the assistant and the reviewer](#choosing-the-assistant-and-the-reviewer).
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
On Claude, crewdeck compares the exact model Claude reports when it runs, not a short name such as `opus`.
Two effort levels of one model, such as `swe-2-high` and `swe-2-medium`, count as the same model.
Automatic selection on Claude tries `sonnet`, then `opus`, then `haiku`; on Devin it follows the order Devin lists.
It skips the builder's model.
On either agent it never chooses `fable` by itself, also when another model was refused, but you can pick it.
If only `fable` is left, the review does not run and the task stays open.
When other models were refused, the reason names them.
A model that built any part of the task cannot review it, also when a later builder used another model.
When tasks [land](#landing-several-tasks-together) or [merge](pull-request-batches.md) together, the combined work gets a review of its own, and a model that built any of those tasks cannot do it.
If the reviewer model you picked is the builder's model in any spelling, crewdeck uses automatic selection for that review instead and posts a note to the task.
It does the same for a picked name that is not a Claude model when Claude runs the review.
If Claude answers a review with the builder's model instead of the one that was asked, crewdeck stops that review, does not count it, and the next one uses automatic selection.
If automatic selection meets a model your account cannot use, the next review tries another one.
If your account cannot use the model you picked, the task waits until you change the model or tell the assistant to continue.
If the model you picked cannot start on the reviewer's agent, for example a Claude model after the reviewer moved to Devin, crewdeck keeps your choice and the review does not run until you change it.
When the review cannot run, the assistant tells you with a card, and you can fix it in the app:

1. Open Settings > Projects and find the project.
2. Pick a model different from the builder's under **Reviewer model**.
   If the list offers no such model, set **Care** to `Quick` to skip the review.
3. Tell the assistant to continue.

The assistant then asks for the review again or, under `Quick` care, offers the work.
`Automatic` lets crewdeck choose the reviewer model.
The list shows the models offered by the agent that runs the review.
It leaves out the model the project's local builders use: `swe-2` for Devin projects, and `opus` or the chosen **Claude builder model** for Claude projects.
It recognizes that model under another name only when the agent reports the full name behind a short one such as `opus`; otherwise crewdeck decides when the review starts.
When Claude runs the review you can also type a full model name; see [Choosing a Claude model](#choosing-a-claude-model).
For a `Devin cloud` project, `Automatic` can still choose `swe-2` when the cloud builder's model is unknown.
If crewdeck refuses a change, the reason appears under the project and the saved setting stays as it was.

You can also change both settings from the command line.
The crew agent and the Claude builder model can also be changed with `crewdeck-cli`.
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
crewdeck-cli builder-model --project /path/to/repo claude-opus-5-6
crewdeck-cli builder-model --project /path/to/repo auto
crewdeck-cli crew-agent --project /path/to/repo claude
crewdeck-cli crew-agent --project /path/to/repo
```

Without `--data-dir`, these commands use the normal desktop data folder.
`crewdeck-cli assistant-agent claude` and `crewdeck-cli reviewer-agent auto` change the two app-wide choices.
The setting commands need a running core on that same data folder, either `crewdeck-cli run` or the desktop app while `Let my other computers in` is on.
While the switch is off and the desktop app owns that folder, they do not work; use Settings > Projects there, or Settings > Agents for the two app-wide choices.
`builder-model`, `crew-agent`, `assistant-agent`, and `reviewer-agent` without a value read the store directly and do not need the core.

If you use a custom data folder, pass the same `--data-dir <data>` to `run` and to the setting command.
See [the CLI guide](cli.md) for the full process model.

### What the reviewer can see

The reviewer receives the task brief, commit log, changed file list, and diff for the exact commit range.
It also gets the [files you attached](#what-the-crew-gets) that the crewmate got.
crewdeck also creates a detached checkout of the builder's commit.
When tasks [land](#landing-several-tasks-together) or [merge](pull-request-batches.md) together, the reviewer gets the brief of every joined task, and the commit range and the checkout are those of the combined commit.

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

### Landing several tasks together

Each Land moves the target branch, so the other finished tasks then need a rebase, and under `Default` care a new review.
To save you that, crewdeck offers one extra card when two or more finished tasks of a `Land here` project can land on the same branch now: `Land these 3 tasks together?`.
You do not ask for this card, and the assistant does not write it; crewdeck makes it.

The card lists:

- every task that lands, with every one of its commits;
- the tasks that were left out, with the reason, for example the files where their changes conflict with the tasks above;
- the combined commit, and the commit of the target branch it was made for.

`See the change` shows the files and the diff of all the tasks together.
Each task also keeps its own merge card.
Use that card to land or discard one task alone, and press nothing on the shared card if you do not want it.

**How the tasks are joined.**
crewdeck adds each task to the target branch with one merge commit, named after the task, such as `Merge CR-4: Add search`.
The commits of the task stay exactly as they were reviewed.
crewdeck prepares this in Git's own storage, so no folder changes until you press Land.
The merge commits carry the name and email from your Git settings and are not signed.
crewdeck starts with the oldest task and adds each later task that fits.
If no other task fits with the oldest one, crewdeck leaves the oldest one out and tries again with the rest.
Your own merge programs (`merge.<name>.driver`) do not run; files that need them are joined as text.
If the `.gitattributes` file of the target branch says that a file must not be merged as text, for example with `-merge`, two tasks that both change that file conflict.

**The review.**
Under `Default` care, an independent reviewer first reads the combined work, and the card appears after its report.
The reviewer's model differs from the model of every builder of these tasks, as far as crewdeck knows those models; see [Review](#review) for cloud builders.
If the reviewer finds problems, the card still appears and shows them, but Land is not the bright button.
crewdeck keeps this review in the record of the first task on the card, where it is called `Combined review`.
The review of that task alone stays in the record as it was, and `crewdeck-cli task` shows only that one.
If no such model is available, there is no shared card, and each task keeps its own.
Under `Quick` care, the card appears without a review.
A reviewer cannot run tests.
crewdeck runs only the [required checks](checks.md) of the project on the combined commit, before the review; without any, run your tests after you land tasks together.

**What one press does.**
`Land 3 tasks` lands exactly the commits on the card, all of them or none.
crewdeck checks the target branch, each task's commit, the required checks and the review again first.
If something moved, or the target checkout has uncommitted changes to tracked files, nothing lands and a note says why.
The same happens when you chose `Discard` for one of these tasks first: the Discard counts, and nothing lands.
A Discard that you choose after the shared Land changes nothing, because the work already landed.
Every task then finishes on its own: it gets its own receipt and record, its worktree and branch are removed, and its commits are kept at `refs/crewdeck/kept/<task-id>`.

**When the card changes.**
crewdeck replaces the card when another task becomes ready, or when a task on it gets a new commit and is offered again.
It takes the card away when the target branch moves through another Land, or when fewer than two of its tasks can still land together.
After you press Land, crewdeck leaves the card as it is until it has carried out your answer, unless a task on it finished in the meantime.
A task that was left out, or that was not ready, needs a rebase after the others land, as after any Land.

This needs Git 2.41 or newer.
With an older Git, there is no shared card and everything else works as before.
Tasks that finish through a pull request get a card of their own kind; see [Merging several pull requests together](pull-request-batches.md).
While a task on the card [moves to another computer](#moving-a-task-to-another-computer), you cannot land the card; once the task has moved, crewdeck takes the card away and offers a new one for the others when another task is ready.

### Discard

`Discard` removes the task worktree and task branch without merging them.
The task is then done as discarded.
crewdeck asks you to confirm first; see [Merge cards](#merge-cards).

The work is not lost.
crewdeck keeps it at `refs/crewdeck/kept/<task-id>`.
For Discard, tracked changes and new non-ignored files are saved there as a snapshot commit, with two exceptions:

- In a project with a sparse checkout, Discard does not save a changed file outside the checked-out folders.
- An edit that Git was told not to show, for example with `assume-unchanged`, is not saved.

Ignored files are never saved in the kept ref.
They are deleted with the worktree.

### Pull request

Choose this per project: open Settings, open the Projects section, and set `Finish` to `Pull request`, or run `crewdeck-cli finish-mode --project <dir> pull-request`.

It needs three things:

- an `origin` remote on github.com, on gitlab.com, on your own GitLab server or on dev.azure.com; GitHub Enterprise servers and Azure DevOps Server are not supported
- the target branch, with every commit your task started from, already on `origin`
- for GitHub, the [GitHub CLI](https://cli.github.com) `gh`, signed in with `gh auth login`; for GitLab and Azure DevOps, an access token in Settings > Code hosts

On GitLab a pull request is called a merge request, and the cards say so.
The rest of this section says GitHub, but it holds for GitLab and Azure DevOps as well; [Code hosts](code-hosts.md) explains the setup and what is different there.

**What is sent to GitHub, and when.**
When a task is finished, has passed the project's [required checks](checks.md), and is reviewed when the project's care asks for a review, crewdeck pushes that task's branch, `crewdeck/task/<id>`, and opens a pull request into the target branch.
In the project on your computer, the same branch is called `crewdeck/work/<id>/task`; see [Task branches](#task-branches).
It does this without asking again, because you chose it in Settings.
The pull request shows the task title and how many commits and files changed, and GitHub shows the commits with their messages and changes.
If the title contains your home folder path or a token in a well-known format, such as a GitHub token, that part is replaced with `[removed]`; commit messages and file contents are not checked.
crewdeck pushes no other branch, except the one that a [second target](two-pull-requests.md#when-the-work-conflicts-with-the-testers-branch) may need, never force pushes the task branch, and never changes the repository's settings.
The push runs in your project folder, so a push hook of the project runs as you have it there, never as a crewmate changed it in the task worktree.
A push hook that runs tests on the checked-out files therefore checks your project folder, not the task's files.

**The card.**
It shows the pull request's address, the target branch, each check on GitHub, the project's own [required checks](checks.md), and the exact commit.
The address is plain text: copy it into a browser to open the pull request.
Below that it shows the review findings and the changed files of exactly that commit, as on every [merge card](#merge-cards), and `See the change` opens them.
The change is compared with the point where it left the target branch on GitHub, so later work of other people there is not listed.
If that commit is not on this computer, for example because someone else pushed to the branch, the card says so: look at it on GitHub.
A card for a pull request that is already closed or merged does not show the change, because it offers no merge.
A cancelled run is left out when a newer run of the same check has started; every other failed or unfinished run is shown and blocks the merge.
For about one minute after a push, an empty list of checks counts as not ready, because checks need a moment to start.
After that, `Merge` is offered and the card says that this repository reported no checks.

- `Merge` squashes exactly that commit into the target branch on GitHub.
- `Check again` appears instead of `Merge` when the pull request cannot be merged, with the reason first: checks that failed or are still running, on GitHub or your own, a review that GitHub requires, conflicts, a draft, a merge queue, missing permission, or work on this computer that is not in the pull request.
  It also appears when crewdeck cannot read the pull request while it makes the card, for example because GitHub is out of reach or `gh` is signed out.
  It also appears when crewdeck does not use Git for the task, for the reasons in [Git in task folders](#git-in-task-folders); the card shows the message.
  A card that already offers `Merge` stays as it is when a later read fails; if you press `Merge` while the pull request still cannot be read, crewdeck refuses, sends nothing, and shows a new card with the reason.
- `Discard` removes the task worktree and branch on this computer, keeps the work at `refs/crewdeck/kept/<task-id>`, and leaves the pull request and its branch on GitHub. Close or delete them there if you do not want them.

`Merge`, `Discard` and `Finish` remove the task worktree, and any ignored files in it, such as local settings or build output, are deleted with it.
They are never copied to the kept ref.

crewdeck reads the pull request about once a minute while its card is open.
If the commit, the target branch, or a check changes, the card is replaced.
If someone merges the task's current reviewed commit on GitHub, crewdeck finishes the task.
Nobody pressed anything in that case, so if the worktree holds ignored files, crewdeck keeps the worktree and its branch, and the receipt says why and how to remove them.
The same holds when you press `Merge` or `Discard` but the pull request had already been merged on GitHub, and when the answer to a merge was lost and crewdeck sees the merge later.

When two or more pull requests of a project are ready for the same target branch, one more card can merge them with one press, but not on Azure DevOps yet; see [Merging several pull requests together](pull-request-batches.md).

A tester may have to try the work in another branch first.
For that, a project can open a second pull request for each task and merge it before this one; see [Two pull requests for one fix](two-pull-requests.md).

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
After `Discard` you can [start the task again](#starting-a-discarded-task-again); a task whose pull request was merged or closed cannot be started again.
crewdeck opens one pull request for a task, and more only in a project with a [second target](two-pull-requests.md).
If you reopen a closed pull request on GitHub, crewdeck offers to merge it again.

**When you press Merge.**
crewdeck reads the pull request once more and merges only if the commit, target branch and checks are still what the card showed.
GitHub is also told the exact commit and refuses if the branch moved.
GitHub has no such check for the target branch, so a change of target in the moment between that last read and the merge is not caught.
New commits need a new review, when the project's care asks for one, and a new card.

**If the answer from GitHub is lost.**
crewdeck stores that it is about to merge before it sends anything.
After a timeout, a lost connection or a crash it reads the pull request first, and it does not send that merge again unless GitHub clearly refused it.
An error that is not a known refusal counts as a lost answer, so crewdeck then does not offer `Merge` for that commit again.
If the result stays unknown, the card says so and shows the address to copy into a browser.
If the pull request is still open there, you can merge it on GitHub, and crewdeck then finishes the task.

Quitting crewdeck is safe at any moment.
A push or a pull request that was cut off is taken up again when the task is finished the next time, and crewdeck never opens the same pull request twice.
A merge that was already sent is finished before crewdeck closes, or read from GitHub at the next start.

**After the merge.**
After a press on `Merge`, the task worktree and branch on this computer are removed, and the commits are kept at `refs/crewdeck/kept/<task-id>`.
Your own checkout is not changed, so pull to get the merged work.
The branch on GitHub is not deleted by crewdeck.

**Changing the setting.**
A task that already has a merge card, or a pull request, finishes the way it started.
Every other task follows the setting at the moment its finished work is offered.

If the pull request conflicts with the task's own target branch, the crewmate merges that branch into the task branch instead of rebasing, because a rebase would need a force push.

### Starting a discarded task again

Open the discarded task's record and press `Start again`.
crewdeck opens a new task with its own key, the same title, brief and attached files, and a new worktree that starts from the saved work.
The new task still lands on the branch the old task was meant for, with the same checks and the same review of everything that branch does not have yet.
The old task and its saved work stay as they are, and each record links to the other task.
In a project that finishes with a pull request, the new task gets its own branch and its own pull request.
The old pull request stays open on GitHub: close it there if you do not want both, and look first if somebody has merged it since.

If the old task had edits that were never committed, they are part of the saved work.
The records of both tasks say so, and the new crewmate is told that nobody reviewed them.
If the target branch moved since then, the crewmate is asked to rebase before it reports that it is done.

Pressing `Start again` twice does not open two tasks: while the new task is open, the old record links to it instead.
Once that task is finished, landed or not, you can start the old one again from the same saved work.
If crewdeck stops in the middle, the new task carries on when it is back.
If the assistant cannot start the new task at all, the task is cancelled with a card, and you can press `Start again` once more.

A task that starts from saved work always runs on this computer, also when the project uses Devin's cloud, because the saved work exists only here.

`Start again` explains why and changes nothing when:

- the project was removed from crewdeck or its folder is gone
- the target branch no longer exists
- the saved work at `refs/crewdeck/kept/<task-id>` is missing or is no longer what Discard kept

### Moving a task to another computer

You can start a task on one computer and go on with it on another one, with Devin, Claude and Codex crewmates alike.
The computer that sends the task needs Git 2.31 or newer.
There are two ways:

- **Straight to a computer.** When both computers are on and one is in Settings > Computers of the other, crewdeck sends the task through that connection, and it goes on there at once.
  This works with every code host and stores nothing on it; see [Move a task to a computer](move-to-a-computer.md).
- **Through GitHub.** When the other computer is off or not in that list, the task waits in the project's GitHub repository until you open it there.
  The rest of this section is about this way.

For the GitHub way, both computers need:

- crewdeck, with this project added
- an `origin` remote on github.com that this computer may push to
- the target branch, with every commit the task started from, on `origin`

**On the first computer.**

1. Open the task's record and press `Move to a computer`.
   If you have added other computers, crewdeck asks where to; choose `Through GitHub`.
2. crewdeck shows everything it would send, and who can read the repository. Nothing has been sent yet.
3. Read it, then press `Move to GitHub`, or press `Not now` to go back.

Looking at the preview stops nothing: the crewmate goes on until you press `Move to GitHub`.
After that press, crewdeck stops the task's crewmate, checks that the work is still what you read, sends the task, and closes it here as done.
The task folder is removed, and the work is also kept here at `refs/crewdeck/kept/<task-id>`.
If the work changed after you looked at it, nothing is sent, and crewdeck shows what it would send now.
The crewmate is stopped by then, so the work no longer changes under you: read it and press `Move to GitHub` again.
If you press `Not now` at that point, the task stays here with its crewmate stopped; ask the assistant to go on with it.

**On the other computer.**

1. Open the task board and press `Moved tasks`. crewdeck asks GitHub when you open this list; press `Check again` to ask once more.
2. Read what is waiting, then press `Open here`.

crewdeck opens a new task there with its own key, starting from the same commits, and a new crewmate goes on with it.
The crewmate gets the brief, the last report, your answers and the attached files.
It runs on that computer, with the agent that the project uses there.

Only one computer can open a moved task, so two crewmates never work on it at the same time.
To take the task back, open it from `Moved tasks` on the first computer.

**What is sent.**

- the task's commits that `origin` does not have yet, with their full messages, and edits that are not committed, as one extra commit
- every file in those commits, also one that a later commit removed or changed back; the preview lists such files separately
- the title and the brief
- the last status report of a crewmate, or the report that came from an earlier computer when there is none here, and the last message of a crewmate when it came later; when both are sent and are too long, the end of the report and the start of the message are cut
- your answers on decision cards, with your notes
- the task's attached files

**What is not sent.**

- the agent's conversation
- files that Git ignores, such as `.env`; they are deleted with the task folder
- remembered commands, standing directions, settings and keys
- the crewdeck data folder

**Who can read it.**
Everything that is sent can be read by everyone who can read the repository.
In a public repository, that is everyone on the internet, and the preview says so.
crewdeck asks the [GitHub CLI](https://cli.github.com) `gh` whether the repository is public; without `gh`, or when it is signed out, you can still move the task, but the preview says that crewdeck could not find out.
crewdeck stores the task at `refs/crewdeck/moved/<task-id>`, which is not a branch: it does not appear in GitHub's list of branches and never touches your own branches.
When the other computer opens the task, crewdeck replaces what is stored there with a small marker without your texts; a fingerprint in it lets the first computer see which version was opened.
GitHub can keep the replaced content for a while for someone who knows its exact commit id, so do not count on it being gone.

**Secrets.**
crewdeck refuses to move a task when one of its commits or unfinished edits adds a file with a well-known secret name, such as `.env`, `id_ed25519`, `server.pem` or `server.key`, or adds a private key or a token in a well-known format, and it names the files.
It also refuses when the message of one of those commits holds such a key or token, and it names the commits without showing it.
A file or message that only looks like a secret is refused too; finish such a task on this computer.
In the title, brief, report and answers, tokens in a well-known format and your home folder path are replaced with `[removed]`, and the preview shows the result.
An attached file with a well-known secret name, such as `.env`, is left out, and so is an attached text file that holds a private key or a token, or a file that crewdeck no longer keeps; the preview names each one with the reason.
These checks know common names and formats only, so read the preview yourself.

crewdeck explains why and sends nothing when:

- no crewmate has started on the task yet, or the task is finished
- the task already has a pull request
- you answered its merge card, or a card that lands it together with other tasks, and crewdeck is still carrying out the answer
- the crewmate runs in Devin's cloud, which does not depend on this computer
- the target branch is not on `origin`, or `origin` misses commits that the task started from
- your GitHub account may not push to the repository
- the project uses git submodules, or a file of the task uses [a Git filter that crewdeck will not run](#projects-with-other-git-filters)
- the crewmate cannot be stopped, for example because it is just starting again; press `Move to GitHub` again in a moment
- `origin` pushes to another repository than the one it fetches from, for example through a separate push URL; `Moved tasks` and `Open here` say so too

`Open here` explains why and changes nothing when the target branch on that computer does not exist or is older than the one the task started from; pull it and press `Open here` again.

If crewdeck stops in the middle of a move, no crewmate goes on with the task.
Open its record and press `Move to a computer` again: crewdeck asks GitHub whether the task arrived and either finishes the move or shows a new preview.
If you want to keep the task here instead, press `Move to a computer`, then `Not now` when the preview appears, and ask the assistant to go on.
If crewdeck stops while it opens a task, open it again on the same computer.

An upload may take ten minutes; then crewdeck stops it, together with the programs that Git started for it.
On Windows, or when crewdeck itself is ended during the upload, such a program can keep running and still finish the upload later.
GitHub then holds an earlier version of the task, and crewdeck refuses to send a newer one: it says so and keeps the task open here.
Look first whether another computer opened the earlier version.
To send the newer version instead, delete the earlier one with the command below and move the task again.
A computer that opened the earlier version then lists the newer one under `Moved tasks` too, and `Open here` starts a separate task from it.

The markers stay on GitHub and are a few bytes each.
To delete the one of a task that was opened, run this in the project folder:

```sh
git push origin --delete refs/crewdeck/moved/<task-id>
```

Do not delete one for a task that is still waiting, unless you want to replace that version: it removes the sent task from GitHub.
The first computer still has the work at `refs/crewdeck/kept/<task-id>`.

### Reaching saved work with git

You need git only when `Start again` cannot help: the target branch is gone, the project was removed, someone changed the kept ref, or you want the work outside crewdeck.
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

### Pull requests and sign-in

A project can finish its tasks with a pull request on GitHub, GitLab or Azure DevOps instead of Land; see [Pull request](#pull-request).

A crewmate can also use `git` or the `gh` command as ordinary work when you ask for that and approve the permission cards.
A pull request made that way is managed outside crewdeck's own merge cards.

In a project set to `Pull request`, crewdeck does not pass GitHub, GitLab or Azure DevOps tokens from its environment, such as `GH_TOKEN`, `GITLAB_TOKEN` or `AZURE_DEVOPS_EXT_PAT`, to the crewmates and reviewers it starts.
It also refuses a builder command that plainly prints the sign-in of `gh` or `glab`, or a token for Azure DevOps, such as `gh auth token`, and tells the crewmate why.
This is best effort: it recognizes a few common commands, and a crewmate can still use the stored sign-in in a command you approve.
A project set to `Land here` has neither limit; such a command shows the ordinary permission card.
A crewmate that is already running when you change the setting keeps what it started with until it is started again.
The assistant belongs to no single project, so it still gets the environment as it is; its built-in tools are off, so it cannot run commands.

## Git in task folders

crewdeck uses Git in the task folders for you, for example to look at the changes, to take over cloud work, to keep the card of a pull request up to date, and to discard.
Programs that a crewmate puts into a task folder do not run because of that, apart from three limits named at the end of this section: the filling of a new task folder, a program of a crewmate that is still running, and a setting of your project that points into a task folder in a way that crewdeck does not recognize:

- No Git hooks run when crewdeck uses Git in a review checkout, or in a task folder once it is made.
- Your project's own hooks still run when crewdeck prepares a new task folder, when it lands work in your checkout, and when it pushes a task's branch for a [pull request](#pull-request) or a [task that moves through GitHub](#moving-a-task-to-another-computer).
  A new task folder is prepared from the branch that the task starts from, with the hooks of your project folder; for `Start again`, the saved work is put in after that, without hooks.
  A task that starts from another task's branch gets no hooks.
- Git LFS keeps working in its standard form, as `git lfs install` sets it up.
  A Git LFS extension that your project sets with a relative path is not found in a task folder, nor when a task lands into another checkout; crewdeck then stops with Git's message and removes no work.
  With a full path it works.
  crewdeck runs another Git filter only when it fills a new task folder; see [Projects with other Git filters](#projects-with-other-git-filters).
- From the task folder's own Git settings (`git config --worktree`), crewdeck accepts only harmless ones, such as a name, an email address or a sparse checkout, and those that your project folder has in the same way.
  Hooks, file monitors, sign-in helpers, password programs and SSH commands from there are never started.
  For any other setting, such as a remote, crewdeck stops, names the setting and changes nothing.
  The message also says how to remove the setting.
  If the setting has a name with unusual characters, the message shows only a part of that name and the file to open in a text editor.
- Git uses exactly the settings that crewdeck checked just before, also in another folder that has your target branch checked out.
  It gets a private copy of them, so a setting that is added after the check is not used.
  crewdeck keeps this copy in its data folder and removes it when Git is done, or at the next start after a crash.
  On Windows, the copy may not work when your project is on a network drive; this has not been tried.
  crewdeck then stops with a message that contains `could not copy the Git settings`; move the project to a drive of the computer itself to use it with crewdeck.
- File monitors, automatic Git maintenance and signature checks are off for these calls.
- Git in a task folder never contacts a remote or asks for a password by itself.
  In a partial clone, crewdeck first fetches the missing files from the project folder, with your project's settings.
  It waits up to 30 minutes for them, and a quit ends the fetch at once.
  In a partial clone with a sparse checkout, a review needs the network when files outside the checked-out folders are missing.
  If the project also has a Git filter of its own, the same holds for Start again and for starting from another task's branch.
  On Windows, programs that Git started for the fetch can keep running after a quit.
  If crewdeck does not quit but is ended by the system or crashes, or on Windows loses the terminal that `crewdeck-cli run` was started in, the fetch can go on until it is done.
  If your target branch itself has missing files, Git fetches them while it makes a new task folder; that fetch has no time limit.
  An SSH key that asks for a passphrase in the terminal gets a message instead of the question, as with crewdeck's other fetches.
  In a partial clone, a quit ends the making of a new task folder at once and removes the folder; a hook of your project that runs at that moment ends too.
  After a crash, or if crewdeck closed before it could remove the folder, the folder stays.
  If crewdeck then says that an earlier worktree creation stopped partway, wait until any fetch has ended, run `git worktree remove --force --force "<task folder>"` in the project folder, and start the task again.
  The task had not started yet, so no work is lost.
  If Git data is still missing in the task folder, crewdeck stops and says so; see [If Git data is missing](#if-git-data-is-missing).
- Git LFS is the exception: it can download its own files in a task folder, from the server that the project or the files of the task name, and your sign-in helper may be asked for it.
- A Git setting of the project that names something inside a task folder is not used.
  Hooks and file monitors from there are ignored; for any other setting that could start a program or reach a remote, crewdeck stops and names the setting to correct.

Only the project folder that you added to crewdeck counts as your own checkout here.
If your target branch is checked out in another folder, crewdeck still lands there, but with stricter rules:

- No hooks and no file monitor run there, not even those of your project folder.
- Git does not fetch missing files there; crewdeck fetches them in the project folder first.
- crewdeck stops when that folder has its own Git setting that is not harmless, or when a setting of the project that could start a program names something in that folder.
  The message names the setting.
- crewdeck does not land when that folder or its `.git` was replaced, or when another branch is checked out there by then.
  Your branches are not changed, and the message says how to repair the checkout.

If you use `merge.autoStash`, crewdeck's merges in a task folder or in another checkout ignore it.
Cloud work that changes a file with an unsaved edit then does not come back: Git refuses, and the edit stays.

There is one known limit: crewdeck cannot land when your project folder is a linked checkout (`git worktree add`) of a Git submodule and the target branch is checked out in the submodule itself.
crewdeck then says that the checkout was replaced, and the steps in that message do not help.
Nothing is lost.
To land, commit or put aside your own changes in the submodule folder, run `git switch --detach` there, and land the task again in crewdeck.
Then run `git switch <target branch>` in the submodule folder to get the landed files.

If the `.git` file of a task folder no longer points to the Git data that belongs to it, crewdeck stops, says so, and changes nothing.
Your work stays in the folder; if an earlier removal of the folder stopped partway, some files in it are already gone.
To repair it, move the `.git` in the task folder somewhere else, run `git worktree repair` in the project folder, and try again.

A new task folder is filled with your project's own filters and hooks.
If a crewmate changed the branch that the task starts from, these can start files from that branch, as before.
This does not hold for a task that starts from another task's branch: crewdeck runs no hooks then, and refuses the start if a file uses a filter other than Git LFS.

When a Git setting of your project names a program in a task folder, crewdeck does not let Git start it.
It looks for the folder in the text of the setting, so it does not recognize every form: a shell command can build the path itself, and a path can be spelled unusually, for example when a folder name has a space directly before a `~`.
Git then starts that program.
A crewmate cannot bring this about alone: the setting must be in your project's own Git settings, written by you or by a command that you allowed or remembered.
Ordinary settings do not point into a task folder.

These limits remain for a program of a crewmate that is still running at that moment:

- In your project folder, Git reads your project's settings and your own directly.
  Such a program, if it can write these settings, could add a filter, a hook, or a submodule with a filter at the moment when crewdeck uses Git there, for example while it makes a new task folder, lands in your project folder or pushes a task's branch, and Git would then start it.
  It could also change these settings for good, and they are then used as your own.
  For the other folders, a program that can change files in crewdeck's data folder could still change the private copy there.
- When crewdeck removes a task folder, a program left running from the task can still write in the moment of removal, and what it writes then is lost, as with Git's own removal.
  What is committed on the task's branch when you choose Discard is always kept.
- On macOS and Windows, a folder that is replaced by another one just after crewdeck checked it can still be the one that Git changes files in.
  Git uses only the checked Git data also then, so no hooks or settings of the other folder are used.

These rules are for the Git commands that crewdeck starts.
They do not limit what a crewmate's own commands do after you allow or remember them, and your project's own hooks can start any program they name.
A hook that a task changed becomes part of your project when you land that task, and is used from then on, also for that landing itself.

### Projects with other Git filters

This is a known limit.
Some projects use a Git filter other than Git LFS, for example to clean notebooks or to encrypt files.
Once a task has its folder, crewdeck does not run such a filter for it, because a task can change what the filter does.

If at least one file of the task uses such a filter, crewdeck refuses to settle, land, discard, move or start the task again, and to take over its cloud work.
After a [take over](live-copy.md#when-commits-do-not-fit), it does not bring the commits of such a task into the folder you choose.
It also does not push such a task or open a pull request for it, and does not offer `Merge` if the pull request is already open.
Landing is also refused while the branch you land into still has such a file.
crewdeck says "this project uses a Git filter crewdeck will not run; finish this task by hand" and changes nothing.
The message also names the filter, the task, and the place where the work is.
A filter that is only set up on your computer, but that no file of the task uses, does not matter.
A new task folder is still filled the way Git does it, with your filter, unless the task starts from another task's branch.
If a crewmate changed the branch that the task starts from, the filter can start files from that branch, as before.

#### Finish such a task by hand

You need a terminal for this.
Use the commands as they are written here, and stay in the project folder until step 4.
Before that, do not enter the task folder in a terminal, and do not open it in a Git tool or in an editor with Git support.
Even looking at a folder with Git can start programs that belong to the project, and a task can change those programs; many terminals use Git as soon as you enter a folder.
The commands in steps 1 to 3 start no program that the task changed.

Replace `<task id>`, `<task folder>` and `<filter>` with what the message names, and `<target branch>` with the branch the task was meant for.
A crewmate can choose the name of a filter, and a name with special characters can start a program when you type it.
If the name of a filter contains anything other than letters, digits, dots, dashes and underscores, do not type it, and stop there: do not go on with these steps, and copy the files you want to keep to another place.

If Git reports an error in one of the steps, stop there and do not go on to the next step.
Above all, do not do step 6 then, because it deletes the task folder.
If the error says that Git cannot read an object, see [If Git data is missing](#if-git-data-is-missing).

**1. Stop the crewmate.**
Skip this step if the message names saved work, because no crewmate is running then.
Ask the assistant to stop the crewmate of this task.
If the task runs in Devin's cloud, stop its Devin session too.
Then ask the assistant to settle the task once more, so that crewdeck checks the task folder again.
Go on only if the same message comes back; if you get another message, follow that one instead.
Now close crewdeck until step 7.

**2. Look at the committed work.**
Do this in the project folder.
`<work>` is the name of the work, and it depends on what the message says:

- The work is in the task folder: `<work>` is `crewdeck/work/<task id>/task`.
- The new work is only on origin: get it first with the next command, then `<work>` is `by-hand-<task id>`.
  Do not skip this, because the task folder does not have that work.

  ```sh
  git fetch origin crewdeck/task/<task id>:by-hand-<task id>
  ```

- The message names saved work, `refs/crewdeck/kept/<task id>`: that is `<work>`.
  There is no task folder, so do only steps 2 and 5.

```sh
git diff --no-ext-diff --no-textconv <target branch>...<work>
```

Look closely at files that a filter or a Git hook uses.

**3. Look at the work that is not committed.**
Stay in the project folder; the commands look into the task folder from there.
The option `--no-lazy-fetch` keeps Git from contacting a remote and needs Git 2.45 or newer; if Git does not know it, update Git first.
First list the filters:

```sh
git -C "<task folder>" --no-pager config --get-regexp "^filter[.]"
```

Every line starts with `filter.` and the name of a filter.
If a name contains anything other than letters, digits, dots, dashes and underscores, do not type it, and stop here.
The next two commands switch off one filter.
If the list has more names, repeat the three `-c filter.<filter>...` parts for each of them.

```sh
git -C "<task folder>" --no-pager --no-lazy-fetch --no-optional-locks -c core.hooksPath=/dev/null -c core.fsmonitor=false -c diff.autoRefreshIndex=false -c filter.<filter>.clean= -c filter.<filter>.process= -c filter.<filter>.required=false -c status.submoduleSummary=false status --ignore-submodules=dirty
```

```sh
git -C "<task folder>" --no-pager --no-lazy-fetch --no-optional-locks -c core.hooksPath=/dev/null -c core.fsmonitor=false -c diff.autoRefreshIndex=false -c filter.<filter>.clean= -c filter.<filter>.process= -c filter.<filter>.required=false diff --no-ext-diff --no-textconv --submodule=short --ignore-submodules=dirty
```

New files appear only in the first list, so open them in a plain text editor.
If a folder in the task is its own Git repository, copy it to another place first, because its content is not merged and step 6 deletes it.
Because the filter is off, a file that uses it can look changed even if nobody changed it.

**4. Commit what you want to keep.**
Skip this step if there is nothing to commit.
**This step runs the project's filters and Git hooks, and other programs that the settings of the project or of the task folder name, with the files as they are in the task folder now, including changes by the crewmate.**
Go on only if you trust what you saw in steps 2 and 3.
Otherwise, copy the files you want to keep to another place instead, and do not enter the task folder.
In the task folder, which you enter now for the first time:

```sh
git add --all
git commit -m "Finish the task by hand"
```

If Git reports an error, do not go on to step 6: the work is not committed.

**5. Merge the work.**
Skip this step if you do not want the work.
From here on, your project uses the filters and hooks that are part of that work.
Do this in the project folder, which must be on the target branch:

```sh
git switch <target branch>
git merge <work>
```

If the work came from origin and you also committed something in step 4, merge `crewdeck/work/<task id>/task` in the same way.

If Git reports an error or a conflict, do not go on to step 6 before you solved it: the work is not merged.

**6. Remove the task folder and its branch.**
This deletes everything in the task folder that you did not commit and merge, and crewdeck keeps no copy of it.
Stay in the project folder.

If you merged the work, check first that all of it arrived:

```sh
git --no-pager log --oneline <target branch>..crewdeck/work/<task id>/task
```

This command must print nothing.
If it prints a commit or an error, stop here, because that work is not in your target branch.
If you made the branch `by-hand-<task id>`, check it in the same way.

Then remove the folder and the branch:

```sh
git worktree remove --force "<task folder>"
git branch -d crewdeck/work/<task id>/task
```

With `-d`, Git deletes only a branch that is merged.
Delete the branch `by-hand-<task id>` in the same way, if you made it.
If you do not want the work, skip the check and use `-D` instead of `-d`.

**7. Tell the assistant.**
Start crewdeck again and tell the assistant that the task is done, or that it is cancelled if you did not merge the work.

### If Git data is missing

crewdeck says "some Git data of this task is missing on this computer" when Git cannot read a part of the history or of the files that it saved.
This is rare; it can happen after a disk error, or in a partial clone.
crewdeck then changes nothing, and the files in the task folder are still there.
If the message comes when a discarded task starts again, there is no task folder to copy: leave the saved work alone, do not remove its `refs/crewdeck/kept/<task id>`, and go on in a complete clone of the project.
Do not use the steps for filters here: with missing data, a commit or a merge can fail, and removing the folder would then delete the only copy of the work.

1. Ask the assistant to stop the crewmate of this task, and close crewdeck.
2. Copy the whole task folder to another place with your file manager, and do not use Git in it.
   Then delete the file `.git` in the copy, so that Git does not treat the copy as part of your project.
3. Look at the files in the copy with a plain text editor.
   Look closely at files that a filter or a Git hook uses.
4. Copy the files you want to keep into your project folder, and commit them there.
5. Check that everything you need is in your project.
   Only then remove the task folder and its branch in the project folder:

   ```sh
   git worktree remove --force "<task folder>"
   git branch -D crewdeck/work/<task id>/task
   ```

6. Start crewdeck again and tell the assistant that the task is cancelled, because you finished it by hand.

If Git reports missing data in your project folder too, the project itself is damaged.
Then keep the copy, and make a new clone of the project.

## Task branches

In the project on your computer, the branch of a task is `crewdeck/work/<task id>/task`, so every task branch has its own ref folder.
On GitHub, GitLab or Azure DevOps, on cards and in messages to you, the same branch is called `crewdeck/task/<task id>`.
Use the first name for Git commands in the project folder or a task folder, and the second name for the branch on `origin`.

Version 0.5.0 and older used `crewdeck/task/<task id>` in both places.
crewdeck moves the local branch of such a task when it next opens the task; the commits, the files in the task folder and an open pull request stay as they are.
If crewdeck stops in the middle, it finishes the move the next time.
If the branch does not clearly belong to the task, or both names exist with different work, crewdeck changes nothing and says that the task folder is not recognized as its own.

Version 0.5.0 and older do not start on a data folder that this version has used.
Tasks still [move through GitHub](#moving-a-task-to-another-computer) between computers that run different versions, because the task branch is not part of a move.

## What workers can read

The assistant does not read or edit project files itself.
It plans, delegates, posts cards, and reads crewdeck state.

The builder rules in this section are for builders on this computer; for cloud builders, see [Devin cloud workers](#devin-cloud-workers).

crewdeck can only mediate reads that the agent asks it about.
A builder crewmate can read, grep, glob, and open a `file://` URL inside its own task worktree without asking.
A file name search does not show file contents and can run inside the worktree.
Reads outside the worktree ask you with a card that shows the exact resolved path, unless they are always refused under the rules below.

Secret stores are always refused without a card: SSH, AWS, GitHub CLI, GitLab CLI, Google Cloud, Azure and Docker credentials, the agent credential stores `~/.codex/auth.json`, `~/.claude/.credentials.json` and the Devin `credentials.toml`, Git's `git/credentials` file in the user config folder, the home-folder copies of `.netrc`, `_netrc`, `.git-credentials`, `.npmrc` and `.pypirc`, OS keychain stores, and crewdeck's own data folder outside the task worktree.
This holds even when an environment variable such as `AWS_SHARED_CREDENTIALS_FILE`, `AWS_CONFIG_FILE`, `GH_CONFIG_DIR`, `GLAB_CONFIG_DIR`, `CLOUDSDK_CONFIG`, `AZURE_CONFIG_DIR`, `DOCKER_CONFIG`, `NETRC`, `XDG_CONFIG_HOME`, `CODEX_HOME`, `CLAUDE_CONFIG_DIR`, `XDG_DATA_HOME`, `APPDATA` or `LOCALAPPDATA` points such a store inside the task worktree.
A content search over a folder that contains one is refused too.
An environment variable that is set but empty is ignored, as if it were not set.
A relative path in one of these variables, or in `HOME`, is read as relative to the task worktree, because that is the builder's working folder.
A secret store is still matched when it, or a folder above it, becomes a symlink to another place after the builder starts.
Any file named `.env` or matching `.env.*` is always refused without a card, even inside the worktree.
The templates `.env.example`, `.env.sample` and `.env.template` are the only exceptions: crewdeck treats them as normal files, so do not put real secrets in them.
A content search over a folder that contains such an env file is refused too, because the search would show its contents.
A file named `.npmrc`, `.yarnrc.yml`, `.pypirc`, `.netrc` or `.git-credentials` outside those secret stores, including inside the worktree, asks you with a card that shows the exact resolved path.
The file that `NPM_CONFIG_USERCONFIG` points to also asks you, even when it is inside the worktree.
A content search over a folder that contains one of these package-manager credential files asks you with a card instead.
A content search can also produce a card when crewdeck cannot fully check the folder for secret files.
For a content search outside the worktree, crewdeck checks the folder after you allow the card and still refuses the search when that check finds protected files.

Shell commands, edits, and web access still produce permission cards, except for [remembered commands](#remembered-commands).
A shell command that plainly names a secret path is refused without a card.
So is one that plainly reads the key store of this computer, for example with `security find-generic-password`, `secret-tool lookup` or `Get-StoredCredential`; the crewmate is told why once.
A command that uses SSH gets a card with a warning, or is refused when it plainly runs crewdeck on the other computer; see [When a crewmate uses SSH](computers.md#when-a-crewmate-uses-ssh).
These checks are best effort, and nested or expanded forms they cannot see still produce a permission card.
Read each permission card before allowing it.
A permission card is a checkpoint, not a complete safety boundary.

Devin builders always start in normal permission mode, even when your Devin configuration or environment chooses another mode.
Every Claude session is put in Claude's default permission mode before its first message, even when Claude would start in auto mode; if Claude refuses that mode or stays in auto or bypass mode, crewdeck does not start the session.
An agent's own user or project configuration can approve tools without asking crewdeck.
Permission allow rules, skills with `allowed-tools` or permission `allow` rules, and `PermissionRequest` hooks can bypass crewdeck.
When a task worktree contains project Devin hooks or permission allow rules, a project skill that approves tools, or project Claude settings with allow rules, crewdeck adds one warning to the task activity.
Run `devin skills list` to check your skills; the `/hooks` command in a Devin session shows the loaded hooks.
When the Codex profile is used, crewdeck starts Codex with its own permission profile.
On Linux and macOS, Codex's sandbox enforces that profile for every shell command and file edit.
On Windows, Codex builders are not sandboxed by default: permission cards are the only check, and an allowed command runs with your full user access.
The sandbox limits below therefore apply only on Linux and macOS.
Commands can read and write inside the task worktree, and read the system paths that common tools need, the project's Git folder, and the Git configuration files described next.
The builder can always read `~/.gitconfig`, and `git/config`, `git/ignore` and `git/attributes` in your user config folder.
When a builder session starts, crewdeck also asks Git which configuration files it takes settings from for the task worktree, including files pulled in by `include` and `includeIf`, and lets the builder read those files and the files that `core.excludesFile` and `core.attributesFile` name.
Git does not report a file that has no settings in it, such as an included file with only comments, so the builder cannot read that file; on macOS this can make the builder's Git commands fail until you add a setting to the file or remove the include.
The builder cannot change any of these files, and a file that is also a secret store stays unreadable.
If Git loads a configuration file from inside the task worktree, or cannot list its configuration, crewdeck allows only the files that are always readable.
In that case, and for configuration you change while a builder is running, the builder's commits can use another author or include files you ignore globally.
On macOS, commands cannot delete or rename folders inside the task worktree without a permission card, because of how Codex protects `.env` and credential files there.
This affects commands such as `rm -rf dist`, `cargo clean`, or `npm ci` when `node_modules` already exists.
In the project's Git folder, commands can also write Git objects, the task's own branch, and most of the worktree's own Git records.
Each task branch has its own ref folder, and commands cannot write the ref folder of another task; see [Task branches](#task-branches).
The worktree files that tell Git which repository and settings to use stay read-only.
Each task worktree has a private temp folder for Codex commands inside its own Git records, and it is removed with the worktree.
Commands cannot read anything else: the secret stores listed above, crewdeck's data folder outside the task worktree, `.env` files, and the package-manager credential files named above stay unreadable, even inside the worktree.
This does not cover Git history: a builder can read any version of such a file that was committed, or that Discard saved in a kept ref, from the project's Git folder.
In a project that tracks one of those files, such as `.npmrc`, `.yarnrc.yml` or `.env.test`, a Codex builder cannot read it, and `git add -A` or `git commit -a` fail on it.
The builder must use `git add <files>` with the names of the files it changed instead.
Commands have no network access.
When the sandbox blocks a command and the command fails, Codex does not report it to crewdeck, so the attempt is missing from the task's activity.
When a command needs more, Codex asks crewdeck, and crewdeck shows you a permission card; an allowed command runs outside the sandbox, so read the card before allowing it.
On Linux, when the folder of a secret store, such as `~/.config`, does not exist when a builder session starts, even an allowed command cannot create or use that folder until the builder is started again.
crewdeck ignores the project's own Codex configuration in the task worktree, turns off Codex hooks, and sends every Codex approval to you instead of Codex's automatic review.
Rules in your user Codex configuration, such as `~/.codex/rules`, can still let a command run outside the sandbox without asking crewdeck.
When the Claude profile is used, builders ask crewdeck before reads, searches and shell commands.
For builders, the Claude profile loads the user's and the project's Claude settings, and those settings can allow reads or sandboxed shell commands without asking crewdeck.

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

When another computer keeps a live copy of this one, pushes, pull request merges, writes to Azure DevOps tickets, hooks and cloud builders wait after each start until crewdeck has heard from that computer; see [Before it has heard from this computer](live-copy.md#before-it-has-heard-from-this-computer).

Review crewmates are never resumed.
An interrupted review is marked stopped, and a fresh review is needed.
A review counts only when the reviewer reported its verdict, so a review that a quit cuts off before that does not count.
A verdict that was already reported is kept.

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
- The Debian package cannot update itself from the app; see [Updating crewdeck](#updating-crewdeck).
- Updating from the app has been tried from start to end on Linux only, with the AppImage and a test release; macOS and Windows have not been tried yet.
- After an update on macOS, the system can ask again for permissions you already gave, because the app has no Apple developer signature.
- The assistant and the reviewer can use Devin or Claude, not Codex; projects can choose Devin, Claude, or Codex for builder crewmates.
- Codex builders are not sandboxed on Windows by default; permission cards are the only check there.
- After an update from version 0.5.0 or older, you cannot go back to the older version on the same data folder: it does not start there. See [Task branches](#task-branches).
- On macOS, a Codex builder needs a permission card to delete or rename folders inside its task worktree.
- Rules in your user Codex configuration, such as `~/.codex/rules`, can run commands outside the Codex builder sandbox without asking crewdeck.
- The model of the assistant and of Devin and Codex builders cannot be chosen.
- If crewdeck does not know the model of an earlier builder of a task, for example a Devin cloud builder that never reported one, it cannot compare a reviewer with that builder and does not say so.
- Pull request cards work with github.com, GitLab and Azure DevOps only, merge only by squash, and do not add pull requests to a merge queue.
- What was tested with GitLab and Azure DevOps is listed under Limits of [GitLab](code-hosts.md#limits) and [Azure DevOps](code-hosts.md#limits-1) in Code hosts.
- Pull request cards have been tested on github.com by hand once, on Linux, with HTTPS and Claude for the assistant, the crew and the reviewer: merge, a moved commit, a conflict, a failed check, a signed-out `gh`, squash merging switched off, a lost answer, Discard, and starting again.
  Not tested on GitHub: a protected branch, a repository with auto-merge or a merge queue, SSH, an account without permission, GitHub's rate limit, a branch from a Devin cloud worker, and the app on macOS or Windows.
- If squash merging is switched off on GitHub just before you press `Merge`, the card can say that the answer was lost, although GitHub refused the merge.
  Nothing is merged, but crewdeck does not offer `Merge` for that commit again, even after squash merging is on again; merge it on GitHub instead.
- A task can move through the code host only on github.com; [straight to a computer](move-to-a-computer.md) it moves with every code host.
- Moving a task through GitHub has been tested with scripted agents and a local Git server, not on github.com itself, and not by hand on macOS or Windows.
- Moving a task finds a token in a picture or another binary file of the commits only when it is stored there as plain text; crewdeck does not look inside compressed or encoded content.
- Shared cards go to gists on github.com only, and sharing works in the desktop app, not in `crewdeck-cli`.
- Sharing a card was tried by hand once, on Linux against GitHub itself, before the last changes to it; the finished version was tested only with a stand-in for GitHub, and on macOS and Windows only the automated tests ran.
- Of the [service keys](#service-keys) you can save, crewdeck uses only the ones for its [code hosts](code-hosts.md), which also serve [Azure DevOps tickets](tickets.md), and for its [hooks](hooks.md).
- Hooks have their own list of [known limits](hooks.md#known-limits).
- A command that you allow runs as you, so it can ask your key store for a saved service key in a way that crewdeck does not recognise.
- `crewdeck-cli` cannot replace the value of a service key; delete the key and add it again.
- Standing directions are guidance: a crewmate can miss one, and none can grant a permission, merge work, or skip a review.
- The assistant can keep a standing direction but cannot edit or delete one; use Settings > Directions.
- Connecting to [your other computers](computers.md) has its own list of [limits](computers.md#limits), and so do [showing them in one window](one-window.md#limits), [moving a task between them](move-to-a-computer.md#limits) and [keeping a live copy](live-copy.md#limits).
- Projects that [run on another computer](runs-on.md) have their own list of [limits](runs-on.md#limits).
- Schedules run only while the crewdeck app or the headless CLI is running.
- A schedule cannot be edited: delete it and create a new one.
- crewdeck cannot wake a sleeping computer.
- Card notifications work in the desktop app, not in `crewdeck-cli run`.
- Without a screen, a Mac needs a desktop login after a restart, and Windows stops WSL when nothing uses it; see [A computer with no screen](no-screen.md).
- Only the Debian package puts `crewdeck-cli` on `PATH`; the other desktop packages carry it inside the application package.
- Finishing locally and moving a task do not support task worktrees with git submodules or a non-ignored embedded git repository.
- A task with files that use a Git filter other than Git LFS must be finished by hand; see [Projects with other Git filters](#projects-with-other-git-filters).
- Land only fast-forwards the target branch.
- Land refuses when the target checkout has uncommitted changes to tracked files.
- Land refuses when it would overwrite or remove an untracked or ignored file in the target checkout.
- Landing several tasks, merging several pull requests together and a [second target](two-pull-requests.md) need Git 2.41 or newer.
- crewdeck merges several pull requests together only on GitHub and GitLab, and only when the repository does not ask for up-to-date branches; see [When there is no shared card](pull-request-batches.md#when-there-is-no-shared-card).
- The reviewer of tasks that land or merge together gets the files attached to the first task only.
- Ignored files are never copied to kept refs and are removed with the task worktree, unless the task finished without a press; then the worktree is kept.
- Reviews stop without a verdict after thirty minutes.
- If no different reviewer model is available, Default care cannot start the review and the task stays open; see [Review](#review) for the fix.
- If reviewer startup is interrupted after the review session is created and both close attempts fail, crewdeck can leave that session untracked.
- Quitting crewdeck while a reviewer is still starting can leave its review checkout, diff file, and temporary reviewer state folder behind.
- Some credential-file forms are not specially protected inside the task worktree; see [What workers can read](#what-workers-can-read).
- Shell command path checking is best effort, so command permission cards need careful review.
- Land and Discard are carried out by the assistant.
  If it is down, the stored answer waits until it is back.
- If a crewmate finishes its work at the exact moment crewdeck quits, crewdeck can miss the answer and send the message again when it reopens.
  The crewmate is then told that an earlier attempt did not finish.
- Rare partial cleanup of a task worktree can leave files behind.
  The kept ref still preserves the work, but the leftover files can need manual git cleanup.
- If crewdeck stops at the exact moment a merge is refused, the refusal note card can be missing.
  The assistant is still told.
- A message cut off after it started work can produce a `The assistant could not handle this` card instead of a `The assistant hit an error during this work` card.
- A shell command that you allow runs as you and is not confined by crewdeck; see [Permission cards](#permission-cards).
- Project agent configuration, hooks, or skills can approve or run some builder tools without a crewdeck permission card.
- Only one app or CLI core can own a data folder at a time.

## CLI

crewdeck has a headless command line interface.
It can run the same core without a window, also [as a service](no-screen.md), and can send messages, answer cards, list tasks and cards, set care, choose where builders run and how tasks finish, pin the reviewer model, choose the Claude builder model, choose the crew, assistant, and reviewer agents, move tasks between computers, and manage schedules, required checks, service keys and hooks.
The `.deb` package installs `crewdeck-cli` on `PATH`.
On macOS, use `/Applications/crewdeck.app/Contents/MacOS/crewdeck-cli`.
On Windows PowerShell, use `& "$env:LOCALAPPDATA\crewdeck\crewdeck-cli.exe"`.
On Linux with the AppImage, extract it and use `./squashfs-root/usr/bin/crewdeck-cli` from the folder that contains `squashfs-root`.
[The install guide](install.md#headless-cli) gives the exact setup steps.

The full reference is [the CLI reference](cli.md).
The most important process rule is that control commands need a running core that owns the data folder: either `crewdeck-cli run`, or the desktop app while `Let my other computers in` is on.
[The process model](cli.md#process-model) lists which commands need that running core and which only read, so they also work while the desktop app owns the folder.
