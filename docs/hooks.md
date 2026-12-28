# Hooks: message formats and signing

A hook tells another system that something happened in crewdeck.
This page describes the messages: what is in them, how they are signed, and how they look in Slack and Teams.

**crewdeck does not send these messages yet.**
The formats come first, so that you can prepare a receiver.
Sending them and choosing them in Settings come in a later part.

## Events

There are six events.

| Event | When |
|---|---|
| `task.started` | A crewmate starts |
| `card.waiting` | A card starts to need you |
| `pull_request.opened` | A pull request is opened |
| `check.failed` | A required check failed |
| `task.finished` | A task is over; `result` says how |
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
| `card.waiting` | `card.kind` (`decision`, `note`, `permission` or `merge`), `card.title`, and `url` if there is one |
| `pull_request.opened` | `url` |
| `check.failed` | `check`, the name of the check, and `url` if there is one |
| `task.finished` | `result` (`landed`, `merged`, `discarded`, `closed` or `cancelled`), and `url` if there is one |

A fact that does not exist is left out.
The exact shape is `HookMessage` in [the JSON Schema](../contract/crewdeck.schema.json).

### What is never sent

A message holds short facts only.
It never has the brief, code, the text of a card, a folder of the project, or the reason why a crewmate stopped.

Titles, project names and check names are cut to 120 characters.
crewdeck replaces known token formats, web addresses with a password, and paths in your home folder, the project's folder and the task's own folder with `[removed]`.
A sign-in inside a link is taken out.
This clean-up knows common forms only, and titles are often written by agents, so a title can still hold a private word.

## Checking the signature

Messages are signed by the public Standard Webhooks rules, so a library for those rules can check them.
Each message has three headers:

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
