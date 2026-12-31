# Required checks

A required check is a command of your own, such as `npm test` or `cargo test --locked`, that crewdeck runs by itself on finished work.
Work cannot land, and no branch is pushed for a pull request, until every required check of the project has passed for exactly that commit.
A project has no required checks until you type them.

## Setting up checks

Open Settings > Projects and find `Required checks` under the project.
Type a command, choose its time limit and press `Add`.
A project can have up to five.
The time limit is 30 minutes unless you change it, and can be from 1 minute to 24 hours (1440 minutes).

Without a desktop, use [`crewdeck-cli check`](cli.md#check).

Each check is one program with its arguments, run without a shell, so `&&`, `|`, `>` and variables such as `$HOME` do not work.
Use quotes for an argument with a space in it.
For anything longer, put the steps in a script in the project and name it, for example `./scripts/check.sh`.
The script then comes from the commit that is checked, like the tests themselves.
On Windows, a shell script does not start by itself; name the program that runs it first, for example `node scripts/check.js`.

The command itself only ever comes from you.
crewdeck never reads a check from the repository, and neither the assistant nor a crewmate can add, change or delete one with crewdeck's tools.

**Before you add one:** a check runs on this computer, with your rights, without asking you, and it runs code that a crewmate has just written.
A test can do anything a program of yours can do.
Add checks only to projects where you accept that.

## When the checks run

The checks run when a task is finished, before the [review](guide.md#review), so a reviewer does not spend time on work that does not pass.
They run under `Quick` care too.
All checks run, also when an earlier one failed, so the crewmate gets the whole picture at once.

crewdeck runs one check at a time for all your projects together.
A slow check therefore holds up the checks of other tasks, but not the crewmates themselves.

What is checked is always one commit on its way into one target:

- A result counts only for the same command, the same commit and the same commit of the target branch.
- For `Land here` projects, that is the target branch on this computer.
  If it moved so that the task needs a rebase, the checks do not run; they run on the rebased work.
- For tasks that [land](guide.md#landing-several-tasks-together) or [merge](pull-request-batches.md) together, crewdeck also checks the combined commit, before it offers the shared card.
- For `Pull request` projects, that is the target branch on the code host, and the checks run before the branch is pushed.
  When the target branch there moves, the results no longer count: `Merge` is not offered, and the checks run again for the new target commit.
  They run on the task's own commit, which crewdeck does not merge with the target first.
  Only the shared card for [several pull requests](pull-request-batches.md) checks a combined commit.
  crewdeck notices a move about once a minute while the card is open, and when you press `Merge`.
  A check that still runs for the older target commit is stopped, and the checks start again from the beginning.
  So when the target branch moves more often than the checks take, `Merge` is not offered until the branch stays still long enough.
  Faster checks help here.
- With a [second target](two-pull-requests.md), the checks also run for the commit on its way into that branch, before the second pull request is opened.

crewdeck looks at the results again when you press `Land` or `Merge`.
If the target branch moved, or you added a check after the card was made, that press is refused and a note names the check that has not run.

If crewdeck quits or crashes while a check runs, that check counts as not run and starts again at the next start.

## When a check fails

A check fails when the program ends with an exit code other than 0, when its time is up, or when it cannot start.

You get a card that lists every check with its result and how long it took, and the last lines of output of the failed ones.
The assistant gets the same output and asks the crewmate to fix the work, so you can simply wait.
New work is checked again by itself.
An older card of the task that still offered `Land` is withdrawn as soon as the checks of the finished work start or fail.
If the crewmate makes a new commit while the checks run, crewdeck checks the new commit next.

The card has two buttons:

- `Check again` runs the checks that did not pass once more, for example after you started a database they need.
- `Discard` drops the work, as on every [merge card](guide.md#discard).

When a pull request is already open, its card shows the required checks, and `Check again` there runs them again.
When the pull request was merged or closed on the code host, no new check starts for it.
When tasks pass alone but not together, the shared card says so and offers only `Check again`.
It has no `Discard`, because each task keeps its own card with `Discard`, so you choose for each task what to drop.

There is no button to land work past a failed check.
If a check is wrong for the project, delete it in Settings; crewdeck then looks at the held work again.
If it only needs more time, change its time limit and press `Check again`.

## The check folder

Checks do not run in the task's own folder.
Each project has one check folder in crewdeck's data folder, at `worktrees/checks/<project-id>`.
Before each check crewdeck puts exactly the checked commit there and removes stray files.
Ignored files, such as `node_modules` or `target`, stay from one check to the next, so checks do not start from nothing each time.

`Clean check folder` in Settings, or `crewdeck-cli check clean`, removes the whole folder; the next check makes a new one.
Use it when a check behaves oddly because of old ignored files, or to free disk space.
It is refused while a check uses the folder.
Removing the project from crewdeck removes the folder and the project's required checks too.

A file that is not in the repository is not in the check folder.
Files such as `.env` are never copied, so tests that need one do not work as a required check.

Install steps are part of the check: if the project needs `npm ci` first, add it as a check before the tests, or do it in the script.
Checks run in the order in which you added them.

## What a check gets

- The program is looked up on the `PATH` of your login shell, as for [agent programs](guide.md#how-crewdeck-finds-agent-programs).
- GitHub, GitLab and Azure DevOps tokens in crewdeck's environment are taken out.
  This lowers the risk of an accident; it is not a wall, because a check can still read what you can read.
- `CREWDECK_AGENT_SESSION` is set, so `crewdeck-cli` refuses to act as you from inside a check.
- When the time is up, the program and the programs it started are ended.

## The reviewer

The reviewer is told which commands passed.
It is also asked to look for tests that were removed, skipped or weakened, because a passing check proves little when the tests were changed to pass.
