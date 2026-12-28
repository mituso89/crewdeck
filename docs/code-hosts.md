# Code hosts

A code host is the place where a project's pull requests live.
This page says which hosts crewdeck knows, what crewdeck promises on each of them, and how a new host is added.

## Which hosts work

| Host | Pull requests | How crewdeck talks to it |
| --- | --- | --- |
| github.com | Yes | The [GitHub CLI](https://cli.github.com) `gh`, with your own sign-in |

No other host works yet.
A project on another host can still use `Land here`.
How to set up a project is described in [Pull request](guide.md#pull-request).

## What is the same on every host

These rules belong to crewdeck, not to the host:

- crewdeck merges only the commit that the card shows, and only after you press `Merge`.
- crewdeck stores that it is about to merge before it sends the merge.
- A merge is sent again only when the host clearly refused the first one.
  When the answer is lost, crewdeck reads the state and never sends that merge a second time.
- A state that crewdeck does not know counts as not ready.
- Pushing is plain Git with your own Git sign-in.

Cards use the host's own name and its own word for a pull request.

## For developers: the interface

All code for one host lives in `crates/crewdeck-forge`, behind the `CodeHost` trait in `src/host.rs`.
A host answers four calls:

| Call | Question | Answer |
| --- | --- | --- |
| `find` | Is there an open pull request for this branch, made from this repository and not from a fork? | Its address, or none |
| `create` | Open a pull request for this branch | Its address |
| `read` | What is its state now? | A `PullRequest` |
| `merge` | Squash exactly this commit | `Accepted`, `Refused` or `Unclear` |

`words` gives the name of the host and its word for a pull request.

`read` fills in `MergeReadiness`, which holds facts in crewdeck's own words:

| Field | Meaning |
| --- | --- |
| `draft` | It is marked as not finished |
| `merges_by_itself` | The host is already set to merge it |
| `needs_queue` | The target branch takes merges only through a queue |
| `conflicts` | It conflicts with the target branch |
| `may_merge` | This account may merge here |
| `squash_allowed` | The repository allows a squash merge |
| `review` | Whether a review is settled, still required, or asks for changes |
| `answer` | The host's own verdict: `Ready`, `Undecided`, `Behind`, `Blocked`, or `Other` with the host's text |

The shared code decides from these facts whether `Merge` is offered, which reason comes first, and how it is written.
The host never decides that itself.

Rules for a new host:

- Answer `Ready` only for a state that you know means ready.
  Use `Other` for a state you do not know.
- Answer `Undecided` only while the host is still working it out, because crewdeck then reads again.
- Report every check in `checks`, also when the host would merge without it.
- Answer `Refused` only when it is certain that nothing was merged.
  Use `Unclear` for a timeout, a lost connection or an answer you do not know.
- Send the commit with the merge, so that the host refuses when the branch moved.

The GitHub part is `src/gh.rs`.
`src/host/tests.rs` runs the shared rules with a second, scripted host.

These parts are still written for GitHub only, because no other host needs them yet:

- crewdeck does not choose a host: every project uses GitHub, and `origin` must be on github.com.
- Some texts name GitHub or say pull request: the errors for sign-in, network and push problems, the assistant's receipts and prompts, the description of a new pull request, the message when a card's commit is not on this computer, and the app's own labels and Settings texts.
- The rule that stops a builder from printing the [stored sign-in](guide.md#github-pull-requests) knows only `gh`.
- [Shared cards](guide.md#sharing-a-card-as-a-link) and [moved tasks](guide.md#moving-a-task-to-another-computer) do not use this interface.
