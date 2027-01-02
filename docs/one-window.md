# One window for all your computers

When you add [another computer](computers.md) to crewdeck, its work appears in the same window as the work of this computer.
There is one task board and one card stack for all of them.
Everything from another computer carries that computer's name.

Each computer keeps its own assistant, projects, crewmates, sign-ins and keys.
The window only shows their work and sends your answers and messages to the right one.

## What you see

Add the computer first, as described in [Your other computers](computers.md#add-a-computer).
Its work then appears by itself, and a change there shows here within a few seconds.

- **Cards** of all computers are in one stack, the oldest first and notes last.
  The name of the computer is next to the task key.
- **The task board**, the list of tasks and the activity at the bottom show all tasks, with the name on each row.
  Two computers can both have a task `HA-1`; the name tells them apart.
- **The conversation** shows what you wrote and what was answered on every computer, in the order of time.
- **A task record** opens from any row or card, with the same steps, files and messages as on its own computer.
- **The changes** of a merge card are read from the other computer when you open them.

## Work on another computer

Answer a card, write a note, steer a crewmate, cancel, start again or move a task as you do for a task of this computer.
crewdeck sends it to the computer that the task belongs to, and that computer does the work.
A started task can also [move to another of your computers](move-to-a-computer.md).

To send a message, pick the project in the message box.
A project on another computer shows the name of the computer after its own name, for example `harbor (mac-mini)`.
The assistant of that computer gets the message.
You choose the computer of a project when you add it; see [The computer a project runs on](runs-on.md).

If the connection breaks while you answer or change something, crewdeck cannot always know whether it arrived.
It then says so, and does not send it a second time by itself.
Look at the task before you try again.
A message to the assistant waits instead, and never arrives twice; see [When that computer is out of reach](runs-on.md#when-that-computer-is-out-of-reach).

## Settings of another computer

When you have added a computer, Settings shows `Settings of` at the top left.
Choose the computer there, and the page shows and changes the settings of crewdeck on that computer.

- To add a project there, see [Add a project](runs-on.md#add-a-project).
- Commands that you copy from this page, for example to sign in to an agent, must run on that computer.
  Settings > Computers shows [commands that sign in there from this computer](runs-on.md#sign-ins-on-another-computer).
- A key that you type is kept on that computer only; see [Keys stay where they belong](runs-on.md#keys-stay-where-they-belong).
- Keyboard, Computers and updates of the app belong to this window, so they are only in the settings of this computer.

## Notifications

A new card on another computer also gives a notification here, when `Card notifications` is on in the settings of this computer and the window is not in front.
The notification starts with the task key and the name of the computer, for example `HA-3 on mac-mini`.
More than three new cards from one computer at once give one notification with the number.
Cards that were already open when you added the computer give none.
Cards that opened there while crewdeck was closed here, or while that computer was out of reach, give a notification when it is connected again.
A pull request card notifies when it starts to need you, and stays quiet while it only waits for checks or for the code host.
Each card notifies here at most once, also after a restart, and also when crewdeck on the other computer already showed its own notification.
A card that arrives while the window is in front, or while notifications are off, is not notified later.

crewdeck on the other computer has its own switch.
Turn it off there when you do not want the notification on both.

## When a computer is out of reach

crewdeck keeps showing what the computer last showed, with the time.
The name gets a dashed line and the time, and the task board says which computer is out of reach.

You can read its cards, tasks and conversation, but you cannot change anything there.
Answers and notes are off.
A message to one of its projects [waits in a list](runs-on.md#when-that-computer-is-out-of-reach) until the computer is connected again.
A task record that is already open stays open.
Another one, the changes of a merge card and its settings can be opened when the computer is connected again.

crewdeck connects again by itself; see [How crewdeck connects](computers.md#how-crewdeck-connects).

## What is kept on this computer

To show the last view also after a restart, crewdeck keeps one copy of it for each computer in its own database on this computer.
The copy has the tasks, the open cards, the latest activity and the conversation.
It can hold work content, such as the text of cards and messages.
With it crewdeck keeps a short list of the cards that this window already noticed, so that none of them notifies twice.
The copy is saved at most every 30 seconds while something changes, when a new card needs you, when the connection ends, and when crewdeck quits.

It never has service keys, sign-ins, access tokens, settings, attached files, task records or the changes of a merge card.

A message that [waits for a computer](runs-on.md#when-that-computer-is-out-of-reach) is kept in the same database, with its attached files, until it arrives or you take it out of the list.

`Remove` in Settings > Computers deletes this copy and the messages that wait, together with the computer.
A [live copy](live-copy.md) is something else: it is the whole crewdeck of that computer, and it is off until you switch it on.
As with everything that crewdeck deletes from its database, traces can stay in the database files until their space is used again.
[Add a computer](computers.md#add-a-computer) says what `Remove` means for the other computer.

## Limits

- `Schedules` and `Moved tasks` show only this computer.
- The window does not choose a computer for you: a message goes to the computer of the project you pick.
- Both computers need a crewdeck version that can talk to the other; crewdeck says which one to update.
- This was tested on Linux only, with two crewdecks on one computer that were connected through a local SSH server, and with scripted agents.
  It was not tried by hand between two real computers, on macOS, on Windows, or over Tailscale.
