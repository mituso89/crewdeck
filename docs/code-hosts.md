# Code hosts

A code host is the place where a project's pull requests live.
This page says which hosts crewdeck knows, what crewdeck promises on each of them, and how a new host is added.

## Which hosts work

| Host | Pull requests | How crewdeck talks to it |
| --- | --- | --- |
| github.com | Yes | The [GitHub CLI](https://cli.github.com) `gh`, with your own sign-in |
| gitlab.com and your own GitLab server | Yes, there called merge requests | The web API of GitLab, with an access token that you give crewdeck |
| Azure DevOps on `dev.azure.com`, also with an old `visualstudio.com` address | Yes | The web API of Azure DevOps, with an access token that you give crewdeck |

No other host works yet, and GitHub Enterprise servers and an Azure DevOps Server that you run yourself do not work.
A project on another host can still use `Land here`.
How a finished task becomes a pull request is described in [Pull request](guide.md#pull-request).

crewdeck finds the host by the address of the project's `origin` remote.
A pull request that is already open stays with the host it was opened on.

## GitLab

### What you need

- An `origin` remote on gitlab.com or on your own GitLab server, over HTTPS or SSH.
  crewdeck refuses an `origin` with a plain `http://` address, because your Git sign-in and your code could be read on the way, except for a server on this computer.
  `git remote set-url origin <address>` changes it.
- Git that can already push to it. crewdeck pushes with your own Git sign-in, not with the access token.
- An access token with the `api` scope, for an account with at least the Developer role in the project.
  If your target branch is protected, the account must be allowed to merge into it.

The `api` scope is broad: a personal token with it can do almost everything you can do.
Where your server offers project access tokens, make one for only this project instead.
Give the token an end date, and replace it here before that day.

### Connect a server

In the desktop app, open Settings > Code hosts.
Under `Add a GitLab server`, type the address, such as `gitlab.com` or `gitlab.example.com`, paste the token and press `Save`.
crewdeck asks the server once whether the token works, and saves nothing when it does not.

Without a desktop, use a second terminal while `crewdeck-cli run` is running:

```sh
crewdeck-cli code-host add --kind gitlab --address gitlab.com < token.txt
```

Then set the project's `Finish` choice to `Pull request`.

To change a token, press `Replace token`, or run the same `add` command again.
`Remove`, or `crewdeck-cli code-host delete <HOST_ID>`, forgets the server and deletes its token from this computer.
Open merge requests stay on the server, but crewdeck can no longer read or merge them until you add the server again.
This does not make the token invalid; to do that, revoke it on GitLab.

### The address

- A server in a folder works too, such as `example.com/gitlab`.
- crewdeck uses HTTPS. It refuses a plain `http://` address, because the token could be read on the way, except for a server on this computer.
- crewdeck does not follow a redirect, so that the token goes only to the address you typed.
- A server with a certificate of your own organization works when this computer trusts that certificate.
  Restart crewdeck after you add a certificate to the computer.

### Where the token is kept

The token is a [service key](service-keys.md) with the service `GitLab` and the address as its name.
So the same rules hold: it is in the key store of your system, and no agent, card, log or task record gets it.
When the key store does not work, the token is kept only until crewdeck stops, and you have to add it again.

### What the card shows

- **Checks:** the pipeline of exactly the commit on the card, and when it failed, the names of its failed jobs.
  crewdeck reads the pipeline itself, because GitLab can call a merge request mergeable while its pipeline failed.
  A job that is allowed to fail does not count as failed.
  A pipeline that waits for a manual job, or that was skipped, does not count as passed: merge such a request on GitLab.
- **The reason when it is not ready:** GitLab names only the first reason, so another one can appear after you solved it.

### What Merge does

crewdeck squashes the commit on the card into the target branch and tells GitLab the exact commit, so GitLab refuses when the branch moved.
If the project uses merge commits, GitLab adds its merge commit on top of the squashed one.
The branch on GitLab is kept, also when the project is set to delete merged branches.
crewdeck does not merge when the project forbids squashing or uses merge trains; the card then says to merge on GitLab.

One press can merge several merge requests [together](pull-request-batches.md) when the project's merge method is `Merge commit`, which is GitLab's default.
The two other methods want every branch to be up to date, so there each merge request keeps only its own card.

### Limits

- [Shared cards](guide.md#sharing-a-card-as-a-link), [moving a task through the code host](guide.md#moving-a-task-to-another-computer) and [Devin cloud workers](guide.md#devin-cloud-workers) work with github.com only.
- The host name of an SSH `origin` must be the same as the host name of the server's web address.
- If you rename or move the project on GitLab while a merge request is open, crewdeck cannot follow it.
- Tested by hand on Linux with a local GitLab 19.7 Community Edition server and scripted agents: opening, a running, failed and passed pipeline, merge, a conflict, a moved commit, a wrong token, a certificate of a private authority, and a crash right after the merge was sent.
  The tasks ran in `crewdeck-cli`; in the desktop app only Settings > Code hosts was tried by hand.
  Not tested: gitlab.com itself, SSH, merge trains, required approvals, pipelines for merged results, and the app on macOS or Windows.

## Azure DevOps

### What you need

- An `origin` remote on Azure DevOps, over HTTPS or SSH, as Azure DevOps shows it under `Clone`.
- Git that can already push to it. crewdeck pushes with your own Git sign-in, not with the access token.
- A personal access token for this one organization with the scope `Code: Read & write`, for an account that may complete pull requests in the project.
  For [tickets](tickets.md) it also needs `Work Items: Read & write`.
  In Azure DevOps, make it under `User settings` > `Personal access tokens`, give it an end date, and replace it here before that day.

### Connect an organization

In the desktop app, open Settings > Code hosts.
Under `Add an Azure DevOps organization`, type its address, such as `dev.azure.com/example`, paste the token and press `Save`.
crewdeck asks Azure DevOps once whether the token works, and saves nothing when it does not.
You can also paste the address of a repository; crewdeck keeps only the organization, and one token serves all its projects.

Without a desktop, use a second terminal while `crewdeck-cli run` is running:

```sh
crewdeck-cli code-host add --kind azure-devops --address dev.azure.com/example < token.txt
```

Then set the project's `Finish` choice to `Pull request`.

Changing and removing the token works as for [GitLab](#connect-a-server), and the token is [kept in the same place](#where-the-token-is-kept), with the service `Azure DevOps`.
Without a connected organization, crewdeck pushes nothing and says what is missing.

### What the card shows

- **Checks:** every branch policy that applies, with the name you gave it, such as a build or comments that must be resolved, and every status that another tool set on the pull request or its commit.
  An optional policy counts too: while it runs or when it failed, `Merge` is not offered.
  A status for an older push is left out.
- **Reviews:** a required policy that asks for reviewers must be met first; an optional one does not block `Merge`.
  A vote `Wait for author` or `Reject` also blocks `Merge`, whoever gave it.
- A pull request that is set to auto-complete is not merged by crewdeck, because Azure DevOps does that by itself.

### What Merge does

crewdeck completes the pull request with a squash and sends the exact commit on the card.
It never asks to bypass a policy, to delete the branch or to change linked work items.

- Just before that, crewdeck reads the branch again and stops when it moved.
- Azure DevOps merges in the background.
  crewdeck reads the pull request until it is completed; when that takes long, the card says so, and crewdeck finishes the task when it sees the merge.
- The merge can still fail in the background, for example because the target branch got a conflicting change.
  When Azure DevOps shows conflicts, a policy that rejects the merge, or a failed merge for this commit, crewdeck counts that as a refusal: the card shows the reason, and you can press `Merge` again after it is solved.
  While Azure DevOps shows the merge as queued, or anything else, crewdeck does not send it again.
- When someone pushes to the branch while Azure DevOps may still be merging, crewdeck does not say that nothing was merged.
  It says that the result is not known yet, and finishes the task when it sees the merge.
- Azure DevOps does not say beforehand whether your account may complete the pull request, so that refusal comes after the press.
- crewdeck does not merge when a policy forbids squashing; the card then says to merge on Azure DevOps.

For now, one press never merges several pull requests [together](pull-request-batches.md) on Azure DevOps: each pull request keeps only its own card.
crewdeck cannot yet tell whether Azure DevOps accepts a branch that is behind its target.
A pull request that is behind and still ready is no proof, because a build policy can ask for a new build each time the target branch moves.

### Limits

- [Shared cards](guide.md#sharing-a-card-as-a-link), [moving a task through the code host](guide.md#moving-a-task-to-another-computer) and [Devin cloud workers](guide.md#devin-cloud-workers) work with github.com only.
- If you rename the organization, the project or the repository while a pull request is open, crewdeck cannot follow it.
- Tested only with a scripted server that answers like Azure DevOps, not with a real Azure DevOps project.
  So two things are not proven until they are tried on a real project:
  - That Azure DevOps refuses the merge when the branch moves in the moment between crewdeck's last read and the merge.
    Other projects report that it does, with the message `TF401192`.
  - What Azure DevOps shows after a merge failed in the background.
    crewdeck expects the merge status `conflicts`, `rejectedByPolicy` or `failure`.
- If Azure DevOps silently drops a second merge of the same commit after an earlier one failed, the card can stay unclear, and you then merge on Azure DevOps; this was not tried on a real project.

## What is the same on every host

These rules belong to crewdeck, not to the host:

- crewdeck merges only the commit that the card shows, and only after you press `Merge`.
- crewdeck stores that it is about to merge before it sends the merge.
- A merge is sent again only when the host clearly refused the first one, or shows that it ended without merging.
  When neither is certain, such as after a lost answer, crewdeck only reads the state and never sends that merge a second time.
- A state that crewdeck does not know counts as not ready.
- Several pull requests are merged [together](pull-request-batches.md) only when crewdeck knows that the host accepts a branch that is behind its target.
- Pushing is plain Git with your own Git sign-in.

Cards use the host's own name and its own word for a pull request.

## For developers: the interface

All code for one host lives in `crates/crewdeck-forge`, behind the `CodeHost` trait in `src/host.rs`.
`Forge::host_of_origin` picks the host for a new pull request, and `Forge::host_of` picks it by the address of an open one.
A host answers seven calls:

| Call | Question | Answer |
| --- | --- | --- |
| `find` | Is there an open pull request for this branch, and into this target when one is given, made from this repository and not from a fork? | Its address, or none |
| `create` | Open a pull request for this branch, as a draft and with a label and an assignee when they are given | Its address |
| `read` | What is its state now? | A `PullRequest` |
| `merge` | Squash exactly this commit | `Accepted`, `Refused` or `Unclear` |
| `mark_ready` | Make this draft ready | Done, or an error |
| `close` | Close this pull request without merging | Done, or an error |
| `branch_rule` | Must a branch be up to date with the target before it merges? | `MayBeBehind`, `MustBeCurrent`, `Hidden` or `Unknown` |

`words` gives the name of the host and its word for a pull request.
`template` says where a repository keeps its default pull request template on this host, and how long it may be.
The template, the draft, label and assignee of `create`, `mark_ready` and `close` are there for projects with a [second target](two-pull-requests.md).
`merges_in_background` says whether the host can still be merging after it accepted a merge.
It is true for Azure DevOps only.
On such a host, an open pull request at another commit does not prove that a sent merge did nothing, so the merge stays unclear.
`reports_behind` says whether the host tells when a pull request must first be brought up to date with its target.
It is false for Azure DevOps only.
On such a host, `Ready` does not prove that a branch may be behind.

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

`read` also sets `merge_failed` when the host shows that its merge of this commit failed.
The shared code then takes a merge that it sent for this commit as refused.
Only Azure DevOps sets it, because it merges in the background.

The shared code decides from these facts whether `Merge` is offered, which reason comes first, and how it is written.
The host never decides that itself.

Rules for a new host:

- Answer `Ready` only for a state that you know means ready.
  Use `Other` for a state you do not know.
- Answer `Undecided` only while the host is still working it out, because crewdeck then reads again.
- Report every check in `checks`, also when the host would merge without it.
- Answer `Refused` only when it is certain that nothing was merged.
  Use `Unclear` for a timeout, a lost connection or an answer you do not know.
- Answer `BranchNotShown` to `create` when the host took the push but does not show the new branch yet, because crewdeck then tries again for a few seconds.
- Set `merge_failed` only when it is certain that no merge of this commit can still be running.
- Send the commit with the merge, so that the host refuses when the branch moved.
- Answer `branch_rule` from the host's own setting, and answer `MayBeBehind` only when you know it.
  Use `Hidden` only when the host shows that a rule exists but not what it says to this account, because the user is told so.
  Use `Unknown` when the host gives no answer, or one that you do not know.
  After `Hidden` or `Unknown`, crewdeck needs an open pull request that is behind its target and still `Ready` as proof.
- Answer `reports_behind` with true only when the host has a state for `Behind`.
  Without one, crewdeck looks for no proof, and each pull request keeps its own card.

The GitHub part is `src/gh.rs`, the GitLab part is `src/gitlab.rs`, and the Azure DevOps part is `src/azure.rs` with its folder.

A host that is reached through its web API uses two shared parts:

- `src/connection.rs` finds the saved server for an origin, a pull request address or the organization of a [ticket](tickets.md), and asks for its token by service and name.
- `src/web.rs` sends the requests: it limits time and size, follows no redirect, and says whether a failed request was sent at all.

The saved servers are in the `code_hosts` table, and `CodeHosts` in `crewdeck-core` adds, lists and removes them for the app and the CLI.
A new kind needs a `CodeHostKind`, its `HostWords` with a rule in `HostWords::of_request`, and an entry with its Settings texts and the same rule in `ui/src/codeHosts.ts`.

`tests/gitlab.rs` and `tests/azure.rs` run the GitLab and the Azure DevOps part against a scripted server on this computer, and `tests/tickets.rs` does the same for tickets.
The Azure DevOps part reaches that server only with the `scripted-azure` feature of `crewdeck-forge`, which only tests turn on.
With that feature every Azure DevOps address leads to this computer, so no test can reach the real host.
`src/host/tests.rs` runs the shared rules with a second, scripted host.

These parts are still written for GitHub only:

- Settings, the assistant's prompts and its short replies say pull request for every host. Cards, receipts and the activity history use the host's own word.
- [Shared cards](guide.md#sharing-a-card-as-a-link) and [moved tasks](guide.md#moving-a-task-to-another-computer) do not use this interface.
