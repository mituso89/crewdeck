# L3 live Devin smoke run

Date: 2026-12-18 UTC.
crewdeck commit: `5c0b58573145d9862c6b38550ad8f0d64562e551`.
The commit that adds this record changes only documentation, so its parent is the code that ran.
Devin CLI version: `devin 3000.17.20 (5f23852263c1)`.
The first mate used the Devin default model from settings because no model override was passed.
The crewmate used `swe-2`, shown by the crew process argument `--model swe-2`.
The commands below write the scratch folder as `<scratch>`, its data folder as `<data-dir>`, and the path of the `crewdeck-cli` debug binary built from that commit with `cargo build --locked -p crewdeck-cli` as `<crewdeck-cli>`.
The scratch repository had no remote.
No GitHub command, push, or pull request was used.

## Commands

The scratch repository was created with:

```sh
mkdir -p <scratch>/repo
git -C <scratch>/repo init -b main
printf '# smoke\n' > <scratch>/repo/README.md
git -C <scratch>/repo add README.md
git -C <scratch>/repo -c user.name=crewdeck-smoke -c user.email=smoke@example.invalid commit -m initial
```

The core was started in the background with:

```sh
env -u DISPLAY -u WAYLAND_DISPLAY <crewdeck-cli> --data-dir <data-dir> --project <scratch>/repo run > <scratch>/run.stdout 2> <scratch>/run.stderr < /dev/null &
```

The user message was sent with:

```sh
<crewdeck-cli> --data-dir <data-dir> --project <scratch>/repo say "Add a file named hello.txt at the repository root containing the single line: hello from crewdeck. Commit it on the task branch. When the commit is made, post a decision card asking me whether to accept the change."
```

The output was:

```text
sent message 01a28845-76e0-733b-ad83-0167efca0b54 to the first mate for project repo
```

Progress was polled every 15 to 20 seconds with these commands:

```sh
<crewdeck-cli> --data-dir <data-dir> tasks
<crewdeck-cli> --data-dir <data-dir> cards
git -C <scratch>/repo branch --list 'crewdeck/*'
```

The two permission cards were answered with:

```sh
<crewdeck-cli> --data-dir <data-dir> answer 01a28845-c58f-75be-add2-943ce8b1adb8 allow
<crewdeck-cli> --data-dir <data-dir> answer 01a28846-9fdc-7308-8667-069007014fbe allow
```

The final decision was answered with:

```sh
<crewdeck-cli> --data-dir <data-dir> answer 01a28847-bc76-7780-92ac-d7410e7772ec accept
```

The receipt note was acknowledged with:

```sh
<crewdeck-cli> --data-dir <data-dir> answer 01a28848-0403-7324-8319-423cef2ea0a8 ack
```

The core was stopped with `kill -INT <core-pid>`.

## Timeline

`08:29:38` UTC: the core started.
`08:29:43` UTC: the user message was sent.
`08:29:50.269` UTC: the task was created, according to `createdAtMs` in `tasks-final.json`.
`08:30:09` UTC: the first poll showed the running task, the task branch, and the first permission card.
`08:30:56` UTC: the first permission card was answered with `allow`.
`08:32:06` UTC: the second permission card was answered with `allow`.
`08:32:06` UTC: the crew commit was created, according to the git commit time converted to UTC.
`08:32:12.406` UTC: the accept-or-reject decision card was created, according to `createdAtMs` in `cards-before-answer.json`.
`08:32:24` UTC: a poll first showed the accept-or-reject decision card.
`08:32:28` UTC: the decision card was answered with `accept`.
`08:32:30.723` UTC: the task reached `done`, according to `updatedAtMs` in `tasks-final.json`.
`08:32:48` UTC: the receipt note was acknowledged with `ack`.
`08:32:48` UTC: SIGINT was sent, and the core had exited within the same second.
The time from sending the message to the task reaching `done` was two minutes and forty-seven seconds.
Most of that time was spent waiting for the human to answer the two permission cards.
The total time from core start to core stop was three minutes and ten seconds.

## Result

The task branch was `crewdeck/task/01a28845-913d-77cf-94b6-e3b7476c67d1`.
The produced commit was `b0dbfe55cf101818b239ab16bb783a2df002de89` with subject `Add hello.txt`.
It was the only commit on the task branch after `main`.
`hello.txt` contained exactly:

```text
hello from crewdeck
```

The diff against `main` was:

```text
 hello.txt | 1 +
 1 file changed, 1 insertion(+)
```

The final task state was `done`.
The final open card list after the receipt acknowledgement was `[]`.

## Permission cards exactly as printed

```text
01a28845-c58f-75be-add2-943ce8b1adb8  decision  Add hello.txt and commit on task branch  Permission: git status && git branch --show-current && git log --oneline -5 && ls
  options: allow (Allow once), reject (Reject)
  body: <dl><dt>Permission request</dt><dd>Tool: execute<br>Title: Ran git, ls<br>Command: git status &amp;&amp; git branch --show-current &amp;&amp; git log --oneline -5 &amp;&amp; ls<br>Rule: Exec(git status)</dd></dl>
```

```text
01a28846-9fdc-7308-8667-069007014fbe  decision  Add hello.txt and commit on task branch  Permission: printf 'hello from crewdeck\n' > hello.txt && git add hello.txt && git commit -m "Add hello.txt" && git log --oneline -2 && git show --stat HEAD
  options: allow (Allow once), reject (Reject)
  body: <dl><dt>Permission request</dt><dd>Tool: execute<br>Title: Ran printf, git<br>Command: printf &#39;hello from crewdeck\n&#39; &gt; hello.txt &amp;&amp; git add hello.txt &amp;&amp; git commit -m &quot;Add hello.txt&quot; &amp;&amp; git log --oneline -2 &amp;&amp; git show --stat HEAD<br>Rule: Exec(git add)</dd></dl>
```

## Final decision card exactly as printed

```text
01a28847-bc76-7780-92ac-d7410e7772ec  decision  Add hello.txt and commit on task branch  Accept the change?
  options: accept (Accept the change), reject (Reject it)
  body: <p>Committed <code>b0dbfe5</code> "Add hello.txt" on branch <code>crewdeck/task/01a28845-913d-77cf-94b6-e3b7476c67d1</code>.</p><p>New file <code>hello.txt</code> at repo root with one line: <code>hello from crewdeck</code>. Not pushed.</p>
```

The receipt note was printed as:

```text
01a28848-0403-7324-8319-423cef2ea0a8  note  Add hello.txt and commit on task branch  Done: Add hello.txt and commit on task branch
  body: <p>hello.txt committed as b0dbfe5 on branch crewdeck/task/01a28845-913d-77cf-94b6-e3b7476c67d1; user accepted the change.</p>
```

## Core output

`run.stdout` contained:

```text
crewdeck core running with data folder <data-dir>; press Ctrl-C to stop
first mate turn started for message 01a28845-76e0-733b-ad83-0167efca0b54
first mate turn ended for message 01a28845-76e0-733b-ad83-0167efca0b54
first mate turn started for message 01a28845-c58f-75be-add2-943d544243cf
first mate turn ended for message 01a28845-c58f-75be-add2-943d544243cf
first mate turn started for message 01a28846-9fdc-7308-8667-0691589492dc
first mate turn ended for message 01a28846-9fdc-7308-8667-0691589492dc
first mate turn started for message 01a28847-ad6f-77fa-8b21-a50162727a5c
first mate turn ended for message 01a28847-ad6f-77fa-8b21-a50162727a5c
first mate turn started for message 01a28847-f9cf-7342-b1a8-498ae64aff63
first mate turn ended for message 01a28847-f9cf-7342-b1a8-498ae64aff63
crewdeck core stopped
```

`run.stderr` was empty.
Before the stop, the core had two child processes: the first mate (`devin --config <data-dir>/first-mate-state/devin-config.json acp`) and the crewmate (`devin --config <data-dir>/crew-state/<session-id>/devin-config.json acp --model swe-2`).
After the core exited, neither child process was still running.
The control file `cli-control.json` was removed during shutdown.

## What broke or surprised

Nothing in the crewdeck core failed.
There were no turn failure lines, no retries, no interrupted-work cards, and no unhandled-work cards.
The crewmate needed two permission decisions before the final accept-or-reject decision.
Each permission was answered with `allow` after inspection.
The answers to the two permission cards, the `accept` decision and the `ack` note went through the `/answer` control endpoint, which maps the choice by card shape.
The exact process exit code of the core was not collected, because the core was started by an earlier shell that had already exited, so `wait` could not be used.
The core still printed `crewdeck core stopped`, exited within one second of SIGINT, removed the control file, and left no child processes.
The saved artifacts were scanned for 64-character hexadecimal tokens and for the words `token`, `secret`, `api_key` and `bearer`.
Nothing matched, so no secret value and no control token was saved.
The scratch folder was deleted after this record was written.
