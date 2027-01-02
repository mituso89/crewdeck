# The computer a project runs on

Each project runs on one computer: this one, or one of [your other computers](computers.md).
Its tasks run there, with the agents, sign-ins and keys of that computer.
A task never moves to another computer by itself.

`Runs on` and `Change computer` appear only after you have added another computer in Settings > Computers.
Without one, every project runs on this computer, and you can still clone a repository.

## Add a project

Open Settings > Projects and find `Add a project`.

1. Choose the computer under `Runs on`.
   A computer that is out of reach cannot be chosen.
2. Choose where the files come from.
   - `Existing folder` is a git repository that is already on that computer.
     For another computer, type its full path; `Choose folder` shows only folders of this computer.
   - `Clone a repository` makes a new folder from an address, such as `git@github.com:acme/app.git` or `https://github.com/acme/app.git`.
     Without a folder, crewdeck makes one with the name of the repository in your home folder there.
     You can type another new folder, as a full path or starting with `~/`.
     Only https and ssh addresses can be cloned, not a path on a disk.
3. Press `Add`.

git on the chosen computer does the clone with its own sign-in.
It asks no question, so sign git in there first when the repository is private.
crewdeck refuses an address with a password or a token in it, and an https address with a user name, such as `https://me@dev.azure.com/...`: leave out `me@`.
A clone that takes longer than 30 minutes is stopped, and a clone that fails leaves no folder behind.
You can close Settings while it runs; the main window then says how it ended.

## Send a message

Choose the project next to the message box, as for a project on this computer.
The message goes to the assistant of the computer that the project runs on.
Right after you add or move a project, the message box can say that it is waiting for the project to appear.
You can already write to it: the message goes to that project.

### When that computer is out of reach

Your message waits on this computer and is sent when the other one is connected again.
Under the message box you see how many messages wait and for which computer.
Press that line to see the messages.

- `Cancel` takes a message out of the list before it is sent.
- Messages to one computer arrive in the order you wrote them, each one once.
- They keep waiting when you close crewdeck, and are sent while it is open.
- When no answer comes, because the connection breaks in the middle or crewdeck there does not answer within a minute after the whole message was sent, the list says that the message may have arrived already.
  A large file on a slow connection has more time: crewdeck gives up only when nothing was sent for a minute.
  It then sends the message again with the same number, so the other computer does not take it twice.
- A message that the other computer refuses stays in the list with the reason, for example when its project was removed there.
  `Remove` takes it out of the list.
  The messages after it still go on.
- When you remove a computer from Settings > Computers, the messages that wait for it are deleted.
- When you [take over the work](live-copy.md#take-over) of that computer, the messages that wait for it go to that work on this computer.
- When another computer takes over the work of this one, the messages that still wait here are [not sent any more](live-copy.md#when-the-old-computer-comes-back).

When an administrator [turned remote access off](remote-access.md) on this computer, crewdeck refuses a new message with the reason, and the ones that wait already stay in the list.

Only messages to the assistant wait.
An answer to a card, a note to a crewmate and a change in Settings never wait: crewdeck says that the computer is out of reach, and nothing is sent.
What you saw when you answered may no longer be true later.

## Change the computer of a project

1. Finish or cancel the open tasks of the project, or [move them](guide.md#moving-a-task-to-another-computer).
   Messages that wait for it must arrive or be cancelled first.
2. In Settings > Projects, press `Change computer` under the project.
   For a project on another computer, choose that computer under `Settings of` first.
3. Choose the new computer, and a folder or a clone there, as for a new project.
   Here `Choose folder` only fills in the path.
4. Press `Change computer`.

crewdeck adds the project on the new computer with its settings, and then removes it from the old one.

| Goes along | Does not go along |
|---|---|
| Crew agent, where its workers run, care, models, finish mode and card sharing | Finished tasks and their records |
| Second target, required checks and [Azure DevOps ticket settings](tickets.md) | Hooks and schedules |
| Remembered commands | Cards that are shared already |
| Directions of this project | Directions for all projects |
| | Keys, code hosts and sign-ins |

The old folder and its files stay on disk.
When the project cannot be removed from the old computer, for example because the connection broke, crewdeck says so.
The project is then on both computers; remove it on the old one yourself.
It also stays on both when its settings change, hooks or schedules are added or removed, or a message starts to wait for it, while the new computer clones it.
crewdeck then removes nothing and says what changed, so that nothing is lost.

Work that is not in the repository address yet does not go along with a clone: push it first.

## Sign-ins on another computer

Each computer has its own sign-ins.
In Settings > Computers, press `Show sign-ins` under a connected computer.
crewdeck checks Devin, Claude, Codex, the GitHub program `gh` and the code hosts there.

For each missing sign-in of an agent or `gh` it shows the exact command.
Most of them run in a terminal on this computer and sign in on the other one through SSH.

On a Mac, Claude is different.
It keeps its sign-in in the macOS keychain, which an SSH session usually cannot open.
crewdeck then says that you must run the command on the screen of that Mac itself.

A code host has no sign-in command, because it uses a token; see [Keys stay where they belong](#keys-stay-where-they-belong).

## Keys stay where they belong

You can type a key for another computer, such as a code host token, in the Settings of that computer.
It goes there once, through the SSH connection, and is kept in the key store there.
crewdeck does not save it on this computer, and the other computer never sends it back.
A key never waits: when the computer is out of reach, nothing is sent or kept.

## Limits

- This was tested on Linux only, with two crewdecks on one computer, an SSH server that only this computer can reach, and scripted agents.
  It was not tried between two real computers, on macOS, on Windows, or with real sign-ins.
- Nobody signed in on a real Mac with the commands that crewdeck shows.
- A clone was tested over SSH from a repository on the same computer, not from GitHub or another code host, and not over https.
- After you close and open crewdeck, the list no longer says which waiting messages may have arrived already.
  They still do not arrive twice.
- `crewdeck-cli` cannot add a project on another computer or change the computer of a project.
