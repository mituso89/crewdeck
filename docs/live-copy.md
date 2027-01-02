# Live copy and take over

This computer can keep a live copy of the crewdeck on [another computer](computers.md).
When that computer breaks or loses its power, you go on with its work here.

Nothing takes over by itself: you press the button.

## Switch on the copy

1. [Add the computer](computers.md#add-a-computer), if it is not in the list yet.
2. Open Settings > Computers and turn on `Keep a live copy here` on the row of that computer.

It is off for each computer until you turn it on.
The row then says how good the copy is:

| The row says | What it means |
|---|---|
| `No whole copy yet` | The first copy is on its way. You cannot take over yet. |
| `Copy in sync` | The computer is connected, and the copy is at most a few seconds behind. |
| `Copy from 14:05` | The copy shows the work as it was then, because the computer is out of reach, or a newer copy is still on its way or failed. |

The first copy sends the whole database.
After that crewdeck sends only the parts that changed, a few seconds after a change.
The last whole copy stays as it is until the next one has arrived completely and was checked, so a cut in the middle of a copy loses nothing of it.

Turning it off, or removing the computer, deletes the copy here.

### What is in the copy

- The tasks, cards, conversation, schedules and settings of that crewdeck.
- The files you attached.
- The commits of unfinished tasks, including work that is prepared for a second target.
  For a task that waits to start from saved work, because it was moved here or started again, these are the saved commits.

### What is not in the copy

- Keys, access tokens and the sign-ins of agents.
- Edits that are not committed, and files that Git ignores.
  The exception is a task that waits to start from saved work: edits that crewdeck saved in a commit of its own, when it discarded or moved that task, come along with its saved commits.
- The commits of a task that hold a file such as `.env`, also when a later commit removed it.
  The row names the task.
- The newest commits of a task that Git cannot read at that moment, for example because its repository is damaged or not there.
  The row names the task or the project with the reason, the copy keeps the older commits it already has, and everything else is copied.
- The steps of a rebase that has not ended.
  Until it ends, the copy holds the task branch as it was before the rebase.
- Your repositories.
  Only the commits of a task that origin did not have at the last fetch are copied, or all commits since its target branch when the project has no origin.
  While a copy is kept, crewdeck there fetches from origin about every ten minutes for each project with unfinished tasks that have commits, and it copies a task again when a target branch was rewritten or deleted on origin.
  Commits that are on origin only in a branch of crewdeck itself are copied too, because such a branch can be deleted there.
  For a task that starts from another unfinished task, these include the commits of that other task.
  A merge on a local branch that you never pushed is not in the copy.

The copy is in crewdeck's data folder on this computer, and it is not encrypted.
It can hold work content, so keep it only on a computer that you trust.

### Before something leaves

Before crewdeck there pushes a branch, opens, closes or merges a pull request, shares a card, moves a task, writes to a [ticket on Azure DevOps](tickets.md), or starts, resumes or steers a crewmate in Devin's cloud, it brings the copy up to date first.
It waits up to 20 seconds for that, and goes on when this computer cannot be reached.
A computer that keeps no copy never makes it wait.

## Take over

The `Take over` button is there when the computer is not connected and there is a whole copy.
It is not there while the last answer of that computer shows that its crewdeck still runs: the two connection versions differ, it does not let other computers in, or [an administrator turned remote access off](remote-access.md) there.
The row then says so, and names what to do, for example to update the crewdeck that is too old, or to turn on `Let my other computers in` there.
It is also not there while remote access is off on this computer.
When the computer stops answering, or crewdeck no longer runs there, the button is there again.

1. Press `Take over`, read the sentence, and press it again.
   The tasks, cards and conversation of that computer open here under its name with `(taken over)`.
2. Choose the folder of each project on this computer with `Choose folder...`, or press `Clone into...` and choose where the new clone goes.
   `Clone into...` uses this computer's own Git sign-in, and it is there only when the project has an origin.
3. When every project with unfinished tasks has its folder, the assistant starts and the work goes on.

crewdeck brings the commits of each unfinished task into the folder you chose, into its own places in that repository.
It changes none of your files or branches there, except that it creates the target branch of a task from origin when you do not have that branch.

The old crewmates do not come along, because their sessions live on the old computer.
The assistant is told so, and starts new ones on the commits that are here.

Messages that still [wait for that computer](runs-on.md#when-that-computer-is-out-of-reach) go to the work that you took over, in the order you wrote them.

Messages that the old computer itself still kept for another computer are not sent by anyone.
The row names them under `never arrived`, as they were in the copy, until the old computer was told and its own list takes their place.
Such a message can have arrived after the copy was made, so look at the other computer before you write it again.

Sign in to the agents and add the keys on this computer that the work needs; see [Signing in the assistant's agent](guide.md#signing-in-the-assistants-agent) and [Service keys](guide.md#service-keys).

### Before you take over while only the network is down

This computer cannot tell a broken computer from a broken network: both show `Not connected`.
Only a computer that answers with another version, or that refuses this one, is known to run, and then there is no `Take over`.
In every other case, check first whether the other computer still runs:

1. If the network will be back soon, wait.
   The other computer goes on with its work, and nothing is lost.
2. If you cannot wait, quit crewdeck on the other computer, or switch that computer off, and then press `Take over`.
3. If you cannot get to it, take over only when you accept that both may push or open a pull request for the same task.
   Look at the open pull requests before you merge one of them.

### When commits do not fit

If the folder does not have the commits that a task starts from, or its target branch, crewdeck fetches from origin once.
When that does not help, it names the task and sets nothing.
It also removes the task folders and branches it had already made for that try; only what it fetched from origin stays, under `refs/crewdeck/origin`.
When the folder already keeps other saved commits for the same task, for example because the task was moved from there, crewdeck joins both, so none of them is lost.
Choose the right folder, or get the missing commits there and choose it again.

`Use this folder without them` goes on without the commits of the named tasks.
Such a task cannot start again here, and the assistant is told so.
It asks you, and then cancels the task and creates a new one with the same brief.

### Versions

A copy can be opened by the same version of crewdeck or a newer one.
When this crewdeck is older, it says so, and you update it first.

## When the old computer comes back

Each take over has a number that is higher than the one before.
This computer keeps trying to reach the old one at its address, and tells it the number.
Until that worked, the row says why the last try failed.
When another crewdeck answers at that address, for example on a new machine with the same name, the old one still counts as not told.
If the old computer comes back under another address, add it there: crewdeck tells it the number first.

The old crewdeck then stops its own work: it refuses every change to that work, and its own assistant and crewmates end.
Only after they have ended does it look at what never reached the copy.
When they do not end within a minute, it makes the list anyway and says so there.
Before it makes the list, it fetches from origin for each project with copied tasks, and waits up to 15 seconds for that.
It also refuses new messages to projects on other computers.
Nothing there is deleted:

- At its next start it puts its own record aside in the folder `set-aside` of its data folder and begins with an empty crewdeck.
- Its project folders and the folders of its tasks stay as they are, also with edits that were not committed.

The row here then shows what never reached the copy: newer commits, edits that were not committed, cards, answers, messages and tasks.
A task whose own commits are the same as in the copy is named with `The copy may miss commits of this task; look at it on the old computer before you delete anything` in three cases:

- The fetch shows that origin now has fewer of the commits of the task, or of the commits below them, for example after its target branch was rewritten.
- The old computer could not fetch from origin in time, so it cannot tell whether that happened.
- The old computer had already seen such a change on origin, in either direction, before it heard of the take over, and no newer copy was made after that.

A task is not named with it when the fetch only shows that its commits are on origin now, for example because you landed them after the take over.

The row also names each task whose folder could not be checked, for example in the middle of a rebase: look at that folder before you remove anything there.
A message that [still waited there for another computer](runs-on.md#when-that-computer-is-out-of-reach) is named too: from the moment the old computer hears of the take over, nothing sends it any more, so write it again.
Such a message can have arrived already when the other computer did not answer in time, so look there before you write it again.
The same list is there on the old computer, in Settings > Computers or with [`crewdeck-cli copies list`](cli.md#copies).

After that start you can add the old computer again as a new one.
Remove the row with `(taken over)` when its tasks are finished or cancelled and the old computer has heard of the take over.
When you remove it earlier, the old computer never hears of it and can go on with the same work.

### Before it has heard from this computer

After each start, a crewdeck that has a copy on another computer does not know whether its work was taken over.
Until it has heard from that computer once, it works but nothing leaves it:

- The assistant, the crewmates on that computer and local merges go on.
- No push, pull request, merge, shared card, moved task or hook goes out.
  No task that [moves from another computer](move-to-a-computer.md#with-a-live-copy) is opened here either.
  A merge card that you answer comes back with the reason.
- No comment, state change or new work item goes to a ticket on Azure DevOps.
  A write that is asked for in this time ends with the reason, which the assistant and the history of the task give.
  Afterwards, when crewdeck was not restarted again in between, the assistant sends a refused comment again, and what needs your yes, such as a state change or a new work item, comes back as a new card.
  A comment that was saved before crewdeck stopped, but never tried, waits and goes out by itself afterwards.
  Reading a ticket still works, and crewdeck still looks whether an earlier write arrived.
- No crewmate in Devin's cloud is started, resumed or sent a message, because its work goes to `origin`.
  Its task waits, and the task says why.
  You can still interrupt or close such a crewmate.
  A session that was already at work in the cloud keeps working there, also while crewdeck is closed, and can still push.

When it hears from the other computer, this ends by itself: the tasks go on, and the assistant is told to try again what was refused since the last start of crewdeck here.
So open crewdeck on this computer once after the other one was restarted.

If the computer with the copy is gone for good, press `Forget this copy` in Settings > Computers on the computer that waits, or run `crewdeck-cli copies forget <id>` there.
Do this only when you are sure that it did not take over.
You also need it when you switched the copy off, or removed the computer, while the two could not reach each other.

## Limits

- This was tested on Linux only, with two crewdecks on one computer, an SSH server that only that computer could reach, and scripted agents.
  It was not tried between two real computers, or on macOS or Windows.
- When only the network breaks, the other computer keeps running, and its crewdeck keeps pushing and merging.
  If you take over during such a cut, both computers work on the same tasks, and both can push, until they reach each other again.
  Then the old one hears the higher number and stops.
  See [Before you take over while only the network is down](#before-you-take-over-while-only-the-network-is-down).
- A command that you allow for a crewmate yourself is not held back; see [Permission cards](guide.md#permission-cards).
- A computer that only slept counts as one that kept running, so switch it off or quit crewdeck there before you press `Take over`.
- Work that a computer took over from another one is not in its live copy, so finish it before you rely on that copy.
- Work that the old computer took over earlier from another one goes on there until crewdeck is started again: finish it before that start, because its rows are then gone from crewdeck and its files stay in the folder `taken-over` of its data folder.
- `crewdeck-cli run` does not go on with work that was taken over, so when it hears that its own work was taken over, the earlier work can no longer be finished in crewdeck there.
- Delete the service keys of taken over work in its settings before you press `Remove`, because crewdeck does not delete them from the key store of this computer and no longer lists them afterwards.
  The keys of the old computer also stay in its key store after it begins empty.
- When crewdeck is closed during `Clone into...`, or the clone takes longer than 30 minutes, a half clone can stay in the chosen place, in a folder with the name of the repository: delete only that folder before you press `Clone into...` again.
- You cannot take over a computer that is connected.
- A `crewdeck-cli` with another connection version can also answer when crewdeck itself does not run there, and then there is no `Take over`: update the older side, or switch that computer off, before the take over.
- Right after crewdeck stops there, its last answer can still say that it runs: `Take over` comes back by itself after about 20 seconds, or press `Check again`.
- When an older crewdeck runs there but does not answer the question about its update, this computer does not count it as running, so check that yourself before you take over.
- A task whose crewmate runs in Devin's cloud comes along, but not the session in the cloud.
- Holding back a crewmate in the cloud was tested with a scripted agent, not with Devin's cloud itself.
- When a task gets another target branch before its first commit, the copy can still name the old one, so check the target branch of such a task after a take over.
- A task that is based on another task that is already finished cannot be brought back when the branch of that other task is gone: create a new task with the same brief from the main branch and cancel the old one.
- After a take over, when a second target was already merged and crewdeck refuses to push a later fix for it because the branch `crewdeck/second/<task-id>` has commits that it did not push, check that nobody else pushed there, then delete that branch on origin and try again.
- When a target branch is rewritten or deleted on origin and that computer breaks before it has fetched from origin again, the copy of a task can miss the commits that were only on that branch.
  The old computer names such a task when it comes back.
- crewdeck does not remember a refused push, pull request, merge, shared card or ticket write across another restart: after a second restart before the other computer is heard, tell the assistant again yourself.
- When a task starts from commits with a file such as `.env` that were not on origin when crewdeck last fetched, its commits are not in the copy until the next fetch finds them on origin, and the row names the task.
- When taken over work cannot be opened, for example because the disk is full, its row stays until a start of crewdeck can open it, and its files are in the folder `taken-over` of the data folder.
- While taken over work cannot be opened, the old computer does not hear of the take over, so do not add that computer again before a start has opened the work.
- A taken over crewdeck does not keep this computer awake.
- Each new copy writes the whole database file on this computer again, also when little was sent.
