# Move a task to a computer

A task that a crewmate has started can go on at another of your computers, from the same commits and with the edits that are not committed yet.
crewdeck sends it through the SSH connection between [your computers](computers.md).

This works with every code host, and nothing is stored there.
Both computers must be on and connected.
For a computer that is off, move the task [through GitHub](guide.md#moving-a-task-to-another-computer) instead.
An administrator can [turn both ways off](remote-access.md).

## What you need

- The other computer is in Settings > Computers and connected; see [Add a computer](computers.md#add-a-computer).
- The project is added in crewdeck on both computers, as a clone of the same repository.
- The repository has an `origin` remote, on any code host or server, and `origin` has every commit that the task started from.
- The target branch of the task exists on the computer that takes it, and is not older than the one the task started from.
- The computer that sends the task has the Git version that [the guide](guide.md#moving-a-task-to-another-computer) names.

## Move the task

1. Open the record of the task and press `Move to a computer`.
2. Choose the computer.
   A computer that is out of reach cannot be chosen.
3. Read what is sent, and which project takes the task there.
   If more than one project fits, choose one.
4. Press `Move to <computer>`, or `Not now` to go back.

Until step 4 nothing is sent or changed, and the crewmate goes on.
Then crewdeck stops the crewmate, checks that the work is still what you read, sends it, and closes the task where it was.
If the work changed after you looked at it, nothing is sent, and crewdeck shows what it would send now.
The crewmate is stopped by then, so read it, check the project there, and press `Move to <computer>` again, or press `Not now` and ask the assistant to go on.

On the other computer the task gets a new number, and a new crewmate goes on with it at once.
It uses the agent that the project uses there, and it reads the brief, the last report, your answers and the attached files.

The direction does not matter.
From one window you can move a task of this computer to another one, bring a task of another computer here, or move it between two other computers.

## What moves and what does not

The same things move as through GitHub; the guide has [the full list](guide.md#moving-a-task-to-another-computer), and also explains which secrets stop a move.

These do not move:

- the conversation of the agent
- files that Git ignores, such as `.env`; they are deleted with the task folder
- keys, sign-ins, settings and remembered commands

The closed task keeps a card that names the computer and the new number.
Its work also stays in the repository on the computer that sent it, at `refs/crewdeck/kept/<task-id>`, both the commits and the edits that were not committed.
If the task is ever missing on the other computer, [look for the work there](guide.md#reaching-saved-work-with-git).

crewdeck on the computer that takes the task does not trust what arrives.
It checks the package before it opens a task, runs nothing from it, and opens nothing when a check fails.

## When the move does not finish

The task has one owner at any time.
While crewdeck cannot know whether the other computer opened the task, it stays locked where it was, and no crewmate works on it there.

- **The connection breaks while the work is sent.** Nothing was opened, so the task stays open where it was, with its crewmate stopped.
  Move it again, or ask the assistant to go on with it.
- **The connection breaks while the other computer opens the task.** crewdeck says that it could not find out what happened.
  Open the record and press `Move to a computer` again when both computers are connected.
  crewdeck asks the other computer and then offers `Finish the move`, or shows a new preview when nothing was opened.
- **The other computer never comes back.** Press `Move to a computer`, then `Keep it here`; for a task of another computer the button names that computer.
  The task opens again where it was, with its crewmate stopped.
  Do this only when you are sure that the other computer did not open the task; otherwise both computers work on it.

An unfinished move is finished from the same window that started it.

## With a live copy

A computer whose work may have been [taken over](live-copy.md#before-it-has-heard-from-this-computer) sends no task and opens none, until it has heard from the computer that keeps its copy.
crewdeck gives the reason, and the task stays where it is.
When the copy is only a few seconds behind, crewdeck first waits for a newer one, for at most 20 seconds each time.

When the computer that takes the task has a live copy, the task is closed on the first computer only after the copy has it too.
Meanwhile the window shows `Making sure the copy has it…`, for at most 20 seconds.
When the copy does not catch up in that time, the move finishes anyway.
If the computer that took the task is then lost before its next copy, the work is still on the first computer, at `refs/crewdeck/kept/<task-id>`.

A crewdeck that stopped because its work was taken over sends and opens no task either, and it does not say whether a task arrived before that.
After its next start it looks in the records that it [set aside](live-copy.md#when-the-old-computer-comes-back).
When the task is in one of them, or when one of them cannot be read, it still does not say who has the task now.
When the task is in none of them, it never arrived, and it opens again where it was.
So keep the folder `set-aside` while a move to that computer is not finished: without its records, crewdeck cannot see that a task had arrived.

While crewdeck does not say it, the task stays locked where it was, and crewdeck names the computer that took over if it still knows it.
Look for the task in the work that was taken over:

- If it is there, go on with it there, and leave the first one locked.
- If it is not there, press `Keep it here` on the first one.

You can move a task out of work that you took over, to this computer or to another one.
Work that you took over is not in the list of computers to move to, because that list is for your own crewdecks.

## Limits

- Only the desktop app can move a task this way; `crewdeck-cli move` always uses GitHub.
- The package can be at most 500 MB.
- It holds Git commits only, not the content of Git LFS files.
  When a commit or an edit of the task holds a Git LFS file that is not on `origin` yet, crewdeck names the file and sends nothing.
  Move the task through GitHub instead, which uploads such files, or commit the edits, push the branch of the task to `origin`, and move it again.
- A repository without an `origin` remote cannot send a task.
- A task that cannot move through GitHub because of its own state, for example because it has a pull request or runs in Devin's cloud, cannot move this way either.
- This was tested on Linux only, with crewdecks on one computer that were connected through a local SSH server, and with scripted agents.
  It was not tried between two real computers, on macOS, on Windows, or over Tailscale.
