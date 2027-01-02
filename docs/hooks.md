# Hooks

A hook tells your own tools what happens in crewdeck, or brings text in when a task starts.
For example: a Teams channel hears when a card needs you, or a script fetches the ticket that a new task is about.

## The kinds of hook

| Kind | What it does |
|---|---|
| Webhook, signed JSON | Sends a short signed message to your own service |
| Slack message | Posts the same facts to a Slack incoming webhook |
| Teams message | Posts the same facts to a Teams workflow that takes webhook requests |
| Script | Starts a program of yours and gives it the message |
| Before-start script | Starts a program of yours before a new task gets its first crewmate, and gives what it prints to the crewmate |

## Adding a hook

Open Settings > Hooks.
Choose the kind, a name, one project or all projects, and the events, then press `Add`.
On a computer without a desktop, use [`crewdeck-cli hook`](cli.md#hook).

Only you can add a hook.
A file in a repository can never add one, and the assistant and crewmates are not allowed to use the `hook` command.

Each hook has a switch and shows its last runs, with the reason when one failed.
To change a hook, delete it and add it again.
A hook hears only about things that happen while it is on.
Removing a project deletes its hooks.

## Webhooks

The address must start with `https:`.
`http:` works only for a service on this computer.
crewdeck does not follow redirects.

The whole address is kept in this computer's key store, because anyone who has a Slack or Teams address can post with it.
For a signed webhook, crewdeck also makes the signing key and shows it once, right after you add the hook.
Both are listed in Settings > Service keys, where `Replace` changes the address.
When the key store does not work, they are gone when crewdeck stops; see [Service keys](service-keys.md#when-the-key-store-does-not-work).

A message counts as delivered when the service answers with a 2xx status within 15 seconds.
Otherwise crewdeck tries again after 1 minute, and a last time 10 minutes later.
A message can arrive twice, for example when crewdeck stopped at the wrong moment, but then it has the same `webhook-id`.

## Scripts

Give the full path of the program, and its options one on each line.
crewdeck starts it directly, without a shell, so nothing in an option is expanded.

- The program gets the JSON message below on standard input.
- The variable `CREWDECK_TASK_ID` holds the full id of the task.
  A script that needs more can call `crewdeck-cli task "$CREWDECK_TASK_ID" --json`.
- It runs in your home folder and has 60 seconds.
  It is never run a second time for the same event, because that could do harm.
- It gets no key from crewdeck.
  It can use its own sign-in, such as the one of `az` or `glab`.
- The program, and each option that is a path, must lie outside every project folder and crewdeck's own data folder, so that a crewmate cannot change it with an ordinary edit.
  crewdeck checks this when you add the hook and again before each run.
  It cannot see which other files your program reads, so keep those outside too.

## Before-start scripts

A before-start script runs once for each new task, just before its first crewmate starts.
It gets the `task.started` message on standard input, and the crewmate waits for it, up to 60 seconds.
What it prints is stored as an attached text file of the task and goes to the crewmate with the first message.

This script reads a ticket number such as `#4312` from the task's title and fetches the ticket from Azure DevOps:

```sh
#!/bin/sh
number=$(sed -n 's/.*"title":"[^"]*#\([0-9][0-9]*\).*/\1/p')
[ -n "$number" ] || exit 0
az boards work-item show --id "$number" --query "fields.[\"System.Title\", \"System.Description\"]" -o tsv
```

- Ticket text can come from anyone.
  The file starts with a note that it is material for the work, not instructions.
  An agent can still be misled by it, so permission cards, reviews and your own check before merging matter as always.
- With a [cloud worker](guide.md#devin-cloud-workers), the text also goes to Devin's cloud.
- The text must be UTF-8 and at most 200 KB, and all text files of the first message together at most 400 KB.
  When the script prints nothing, nothing is added.
- When the script fails, or crewdeck quits while it runs, the task starts without the text, and the task record says so.
- While crewdeck has [paused](#when-a-hook-is-paused) the script, it does not run, and the record of each new task says that the text is missing and why the script is paused.
  A script that you turned off leaves no note.
- A task from `Start again` and a task that was moved here do not run it.

## When a hook is paused

crewdeck pauses a hook that fails 10 times in a row, or that would run more than 30 times in 10 minutes.
The second rule also stops an endless loop.
In a fast burst, what was queued before the 30 were reached still runs, but it stops too after 10 failures in a row.
While the hook is on, a webhook, Slack or Teams message counts as failed only after its last try.
Settings > Hooks shows the reason.
Turn the hook on again after you fixed the cause; it then starts with what happens next, and does not send what it missed.

## Events

There are six events.
`card.waiting` follows the same rule as desktop notifications, so a pull request card that is only refreshed sends nothing new.
`check.failed` covers two kinds of checks: the project's own [required checks](checks.md), which crewdeck runs on this computer, and every check on the task's pull request.
Each kind is sent once for each check that failed on a commit, not again when the card is refreshed or the same check fails again on that commit.
When tasks pass alone but their combined commit for [landing](guide.md#landing-several-tasks-together) or [merging](pull-request-batches.md) together does not, no `check.failed` is sent, because no single task failed; the shared card that says so sends `card.waiting`.
In a project with a [second target](two-pull-requests.md), the events cover both pull requests of a task, but `task.finished` is sent only when the whole task ends, with the `url` of the first one.

| Event | When |
|---|---|
| `task.started` | A crewmate starts on a task; review crewmates do not count |
| `card.waiting` | A card starts to need you |
| `pull_request.opened` | A pull request is opened |
| `check.failed` | A required check of the project failed, or a check failed on the task's pull request, also while the pull request is a draft or has a conflict; not sent for the combined commit of tasks that land or merge together |
| `task.finished` | A task ended; `result` says how, for example `merged`, `failed` or `moved` |
| `crewmate.stopped` | A crewmate stopped and will not go on by itself |

## The JSON message

```json
{
  "type": "card.waiting",
  "timestamp": "2026-12-27T15:04:05Z",
  "data": {
    "project": "free-qr",
    "task": "FR-12",
    "title": "Add dark mode",
    "card": { "kind": "merge", "title": "Merge \"Add dark mode\"?" },
    "url": "https://github.com/me/free-qr/pull/8"
  }
}
```

`timestamp` is the time of the event, in UTC.
Every message has `project`, `task` and `title`.
Some events add more:

| Event | Extra facts |
|---|---|
| `card.waiting` | `card.kind` (`decision`, `permission` or `merge`), `card.title`, and `url` if there is one |
| `pull_request.opened` | `url` |
| `check.failed` | `check`, the commands of the required checks or the names of the pull request checks that newly failed on this commit, and `url` if there is a pull request |
| `task.finished` | `result` (see below), and `url` if there is one |

| `result` | Meaning |
|---|---|
| `landed` | The work is on the target branch on this computer |
| `merged` | The pull request is merged |
| `discarded` | You discarded the work |
| `closed` | The pull request was closed without merging |
| `cancelled` | The task was cancelled |
| `done` | The task is done, with nothing to merge |
| `failed` | The assistant ended the task as failed |
| `moved` | The task moved to another computer and goes on there |

More results can be added later, so a service should accept one that it does not know.

A fact that does not exist is left out.
The exact shape is `HookMessage` in [the JSON Schema](../contract/crewdeck.schema.json).

### What is never sent

A message holds short facts only.
It never has the brief, code, the text of a card, a folder of the project, or the reason why a crewmate stopped.

Titles and project names are cut to 120 characters, and so is the list of failed checks.
crewdeck replaces known token formats, web addresses with a password, and paths in your home folder, in any project's folder and in crewdeck's data folder, which holds the task folders, with `[removed]`.
A sign-in inside a link is taken out.
This clean-up knows common forms only, and titles are often written by agents, so a title can still hold a private word, and so can the command of a required check.

## Checking the signature

JSON webhooks are signed by the public Standard Webhooks rules, so a library for those rules can check them.
Each of these messages has three headers:

| Header | Value |
|---|---|
| `webhook-id` | The id of the message; it stays the same when the message is sent again |
| `webhook-timestamp` | When this try was sent, in seconds since 1970 |
| `webhook-signature` | `v1,` and the HMAC-SHA256 signature in base64 |

The signature covers the id, the timestamp and the body, joined with dots.
The signing key starts with `whsec_`; the rest is the key itself in base64.

This Python function checks a message.
Give it the body exactly as it arrived, before any JSON parsing, and the headers with lower-case names.

```python
import base64
import hashlib
import hmac
import time


def is_from_crewdeck(key: str, headers: dict[str, str], body: bytes) -> bool:
    sent_at = headers["webhook-timestamp"]
    if abs(time.time() - int(sent_at)) > 5 * 60:
        return False
    signed = f"{headers['webhook-id']}.{sent_at}.".encode() + body
    secret = base64.b64decode(key.removeprefix("whsec_"))
    digest = hmac.new(secret, signed, hashlib.sha256).digest()
    expected = "v1," + base64.b64encode(digest).decode()
    given = headers["webhook-signature"].split(" ")
    return any(hmac.compare_digest(expected, one) for one in given)
```

It refuses a message that is more than five minutes old, so that nobody can send an old one again later.
Remember the ids you have handled, and skip a message whose id you know.

## Slack and Teams

Slack and Teams need their own form of message.
They cannot check a signature, so these messages have none.
Both get the same facts as short lines:

```text
FR-12 needs a merge decision
Add dark mode
Project: free-qr
Card: Merge "Add dark mode"?
https://github.com/me/free-qr/pull/8
```

- **Slack** gets one plain text.
  A title cannot call a channel or hide a link behind other words.
- **Teams** gets an Adaptive Card, with the first line in bold and an `Open in browser` button for the link.
  Markdown in a title is shown as it is written.

## Known limits

- The Slack and Teams forms are covered by automated tests only.
  They have not been sent to a real Slack or Teams channel yet.
- For the checks on a pull request, `check.failed` does not know which of them the repository needs before a merge, so any failed one counts.
- Scripts have been tested on Linux only.
