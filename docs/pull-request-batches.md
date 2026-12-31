# Merging several pull requests together

When you merge one pull request, the target branch moves, and nobody has checked the next one against the new state.
So when two or more finished tasks of a `Pull request` project on GitHub or GitLab are ready for the same target branch, crewdeck offers one extra card: `Merge these 3 pull requests?`.
crewdeck joins them on your computer first, checks the result, and after one press merges them one by one.

You do not ask for this card, and the assistant does not write it; crewdeck makes it.
For projects that land on this computer, see [Landing several tasks together](guide.md#landing-several-tasks-together).

## What the card shows

- every pull request that will be merged, in order, with its number, its exact commit and its commits
- the tasks that were left out, with the reason, for example the files where their changes conflict with the tasks above
- the combined commit, and the commit of the target branch it was made for
- the result of the [required checks](checks.md) on the combined commit, and the review when the project's care asks for one

`See the change` shows the files and the diff of all the tasks together.
Each task also keeps its own card.
Use that card to merge or discard one task alone, and press nothing on the shared card if you do not want it.

## How the combined result is made and checked

1. crewdeck takes the tasks whose own card offers `Merge` now.
   In a project with [required checks](checks.md), the checks of each task must have passed for the current commit of the target branch.
2. It fetches the target branch from the code host and joins the tasks to it, oldest first, one commit for each task.
   That is what the squash merges on the host will do too.
   A task whose changes conflict is left out.
3. It runs your [required checks](checks.md) on the combined commit.
   When they fail, the card says that the tasks do not pass together, and it offers only `Check again`.
4. Under `Default` care, one independent reviewer reads the combined work, by the same rules as [the review for `Land`](guide.md#landing-several-tasks-together).
   If no model is free for that review, there is no shared card.

All of this happens in Git's own storage on your computer.
Nothing is pushed for it, and no folder of yours changes.
The checks on the code host never run on the combined commit, because it is not sent there.

## What one press does

crewdeck first looks at everything again: the target branch, every pull request, the required checks and the review.
If the target branch moved or one pull request is not ready, nothing is merged and a note says why.

Then it merges the pull requests in the order on the card.
Each merge is an ordinary squash merge of exactly the commit on the card, and each task finishes on its own, with its own receipt.
Unlike `Land`, this is not all or nothing: a merge on the code host cannot be taken back.

crewdeck stops at the first pull request that cannot be merged.
A note then says, for example, `2 of 3 pull requests merged`, with the reason.
The tasks that are not merged stay open and keep their own cards.
If two or more of them are still ready and fit together at that moment, crewdeck makes a new card for them, under `Default` care after a new review.
If one of them becomes ready again only later, see [When crewdeck makes a new card](#when-crewdeck-makes-a-new-card).

If crewdeck quits or crashes in the middle, it goes on at the next start.
It never sends a merge again when the answer was lost; it stops there and says so.

## When someone else merges at the same time

- Before you press: the card no longer fits the target branch, so crewdeck withdraws it.
  [When crewdeck makes a new card](#when-crewdeck-makes-a-new-card) says when the next one comes.
- After you press, before the first merge: nothing is merged.
  Your press counts as news, so crewdeck makes a new card for the new state of the target branch, under `Default` care after a new review.
  In a project with required checks, the checks of each task run again first.
- Between two merges, in a project with required checks: crewdeck stops, because the checks do not count for that mix.
- Between two merges, in a project without required checks: crewdeck goes on.

After the last merge, crewdeck compares the files of the target branch with the combined result.
If they differ, a note says that the target branch has other changes too, so run your tests on it.

## When crewdeck makes a new card

crewdeck looks at the pull requests about once a minute.
When the target branch moved, or the tasks that fit together changed, the shared card is out of date.
Each task keeps its own card in the meantime.

- Under `Default` care, every new card needs a new combined review, so crewdeck makes one only on news from this project:
  a task is settled, you answer a merge card, required checks end, or a pull request is ready to merge for the first time with its commit, for example because its checks on the code host passed.
  Without news, crewdeck only withdraws the outdated card and stops a combined review that still runs for it.
  Someone else's merge is not news, because it would then cost you a review each time.
  The end of a combined review is not news either: if the target branch moved during the review, the card is withdrawn too.
- Under `Quick` care, there is no combined review, so crewdeck replaces the card at once.

In a project with [required checks](checks.md), the checks of each task run again by themselves when the target branch moved.
A task joins a new card only after its own checks passed for the new commit of the target branch.
The end of the checks is news, so there a new combined review can follow without a press.

## When there is no shared card

- **Something changed and there is no news yet.**
  Under `Default` care, see [When crewdeck makes a new card](#when-crewdeck-makes-a-new-card).
  This also holds when a pull request stops being ready and becomes ready again later with the same commit, for example after crewdeck stopped at it.
  crewdeck already tried to join that commit with other pull requests for this target branch, so it waits for the next news.
- **The repository wants up-to-date branches.**
  Some repositories merge a branch only when it is up to date with the target branch.
  On GitLab, this is so when the project's merge method is `Merge commit with semi-linear history` or `Fast-forward merge`.
  In such a repository each merge would block the next one, so crewdeck offers no shared card and says why once for each target branch.
- **crewdeck does not know that rule.**
  GitHub shows a classic branch protection rule only to administrators of the repository, so your account may see that a rule exists but not what it says.
  GitLab can leave out the project's merge method, or name one that crewdeck does not know.
  On GitHub and GitLab, crewdeck then looks for a pull request that is behind the target branch and may still merge.
  Without that proof, it offers no shared card and says why.
- **The project is on Azure DevOps.**
  crewdeck cannot yet tell whether Azure DevOps accepts a branch that is behind its target, and a ready pull request is no proof there.
  So for now each pull request keeps its own card, and crewdeck says why once for each target branch.
- **Fewer than two tasks fit together.**
- **Your Git is older than 2.41.**
