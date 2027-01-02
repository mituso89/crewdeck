# Two pull requests for one fix

Some projects have a branch where a tester tries the work before it goes to the real target.
With a second target, crewdeck opens two pull requests for each finished task: one into the task's own target, for example `dev`, and one into the tester's branch, for example `test/integration`.
You merge the second one first.
When the tester confirms the work, one press merges the first one.

crewdeck asks before each merge.
Nothing is merged because a tester confirmed something.

This works on GitHub, GitLab and Azure DevOps.
On GitLab a pull request is called a merge request, and the cards say so.

## Setting it up

1. Open Settings > Projects and set `Finish` to `Pull request`.
   The setup for your code host is in [Pull request](guide.md#pull-request).
2. Under `Also open a pull request to`, type the tester's branch.
3. Choose how the first pull request is opened:
   - `Draft`: on by default, so that nobody merges it before the test.
   - `Label`: a label to put on it, or empty for none. On GitHub the label must exist already.
   - `Assignee`: a user name, or empty for nobody. On GitHub, `@me` is the account that `gh` is signed in with. Azure DevOps has no assignee, so crewdeck leaves it out there.
4. Press `Save`.
   The branch must be on `origin`; crewdeck looks there when you save.
   If `origin` cannot be reached, the setting is saved without that check.

`Turn off` removes the second target.
Without a desktop, use [`crewdeck-cli second-target`](cli.md#second-target).

A task whose own target is the tester's branch opens one pull request, as before.
A task that already has its first pull request gets the second one the next time its work is offered.

## What happens to a task

1. The work is finished, passes the [required checks](checks.md) for its own target, and is reviewed when the project's care asks for a review.
2. crewdeck opens the first pull request, with the draft setting, label and assignee you chose.
   Its text starts with the repository's own pull request template, when it has one.
   There is no merge card for it yet.
3. crewdeck runs the required checks for the second target too, and then opens the second pull request.
   It is never a draft.
   Its text is short: the task's number and the address of the first pull request.
4. A card offers to merge the second pull request.
   It works like every [pull request card](guide.md#pull-request), but `Merge` keeps the task and its worktree.
5. After that merge, the task shows `With the tester` on the task board, and its card has two buttons:
   - `Tester confirmed`: crewdeck marks the first pull request as ready when it is a draft, and shows the card that merges it.
   - `Tester found a problem`: write in the note what the tester saw.
     The assistant gives your note to the crewmate.
     When the fix is committed, it goes through the same steps, and crewdeck opens a new pull request into the tester's branch with only what is not there yet.
     When crewdeck does not find the earlier work in the tester's branch any more, the new pull request brings the whole change of the task again.
     That happens when the branch was reset or the merge was reverted.
     A file that someone only renamed there still counts as found; see [Limits](#limits) for the rare exceptions.
     When the report was wrong, or you pressed the button by mistake, tell the assistant that no code change is needed.
     The task then shows `With the tester` again with a new card, which says that the tester reported a problem and no code changed since then.
     The newest answer counts, so `Tester confirmed` on that card goes on with the first pull request.
     When crewdeck does not find the work in the tester's branch any more, for one of the same reasons, it opens a new pull request with the whole change instead of showing that card.
6. After you merge the first pull request, the task is done.

If someone merges the second pull request on the code host, crewdeck sees that within about a minute and shows the tester's card.
If someone closes it there, a note says so; tell the assistant to offer the work again, and crewdeck opens a new one.
If the tester's branch is reset or the merge is reverted before the tester confirmed the work, also after a reported problem, tell the assistant to offer the work again, and crewdeck opens a new pull request with the whole change.
After `Tester confirmed`, a reset of that branch changes nothing.
When the first target moves and the work still fits without a conflict, the confirmation still counts.
After any conflict with the first target, it does not: the solution is made by hand on the task branch, so it goes through the review and to the tester again, also when it is correct.
When the tester's branch needs nothing from that solution, a card says that the tester has not seen this work and asks how to go on; see [When there is nothing to add for the tester](#when-there-is-nothing-to-add-for-the-tester).
If someone merges the first pull request on the code host before the tester answered, the task is done, and the open card goes away.

`Discard` on the second card works as on the first: it removes the task's worktree and branch on this computer, keeps the work, and leaves both pull requests on the code host.
The receipt names both.

## When the work conflicts with the tester's branch

The tester's branch often holds work that the real target does not have.
So crewdeck never merges it into the task branch: that work would then reach the real target with the first pull request.

- When the task branch fits as it is, both pull requests come from the task branch.
- When it does not fit, crewdeck puts only the task's own change on a branch of its own, `crewdeck/second/<task-id>`, that starts from the tester's branch.
  The second pull request comes from there, and one that was already open from the task branch is closed.
- When Git cannot do that by itself, the assistant gives the crewmate exact steps to solve the conflict on a separate local branch.
  A crewmate in Devin's cloud cannot do that, because the commits are only on your computer; the assistant then gives you the steps.

The commit on the separate branch is not the commit that was checked and reviewed for the first target.
So crewdeck runs the required checks on it again.
A commit that a crewmate made by hand also gets a [review](guide.md#review) of its own, unless the project's care is `Quick`.

`crewdeck/second/<task-id>` is the only branch that crewdeck may replace on the code host, because a later fix, or work that the code host refused, starts again from the tester's branch.
It replaces only a commit that it pushed there itself; if someone else pushed to that branch, crewdeck stops and says so.
The task branch is never force pushed.

Only work that passed the checks and review for the first pull request, and is in it, goes to the tester's branch.
While a crewmate has newer commits that are not finished, crewdeck leaves the second pull request as it is.
`Check again` on its card then shows a note that says so.
When the newer work is finished but not in the second pull request yet, `Check again` runs its failed checks for the tester's branch again.
If there is a conflict to solve first, a note names the files.

When both pull requests come from the task branch, newer work is in both as soon as crewdeck pushes it.
The second card then says that this work is not ready for the tester's branch yet, and offers no `Merge` until the checks for that branch have passed.

## When the code host refuses work that fits

Git on your computer can find no conflict while the code host still refuses the second pull request:

- The repository merges only a branch that stands on the newest commit of its target.
  GitHub calls that branch out of date, and GitLab asks for a rebase.
- The host reports a conflict that Git does not have, for example because it does not follow a merge rule in `.gitattributes`.

When the host says so about the commit that is open now, crewdeck puts the task's own change on the newest commit of the tester's branch.
It uses `crewdeck/second/<task-id>` for that, and the card says so.
This happens by itself within about a minute, and also when you press `Check again` or ask the assistant to offer the work again.
The new commit runs the required checks again before it is offered.
The task branch stays as it is.
So do not use the button on the code host that updates the branch: it would bring the tester's branch into your first pull request.

A solution that a crewmate made by hand is kept and moves to the newest commit too.
It is then a new commit, so it gets a new review, unless the project's care is `Quick`.
When it needs that review, or no longer fits, press `Check again`; the assistant then goes on with the review or gets the steps for a new solution.

crewdeck makes at most one new commit each time the tester's branch moves.
When the open commit already stands on the newest one and the host still refuses it, crewdeck makes no new commit, and the card shows what the host says.

## When there is nothing to add for the tester

Sometimes crewdeck has nothing to put into the tester's branch, although no tester confirmed this work:

- crewdeck compares the branches with Git and sees that the tester's branch already has the whole change, for example because someone put it there by hand.
- A crewmate solved a conflict by hand, and the solution adds nothing. The change may then be missing there.
  After a conflict with the first target, this is also the normal case when the tester's branch already has the earlier work.

crewdeck does not take that as a test.
The first pull request stays held back, and a card says that the tester has not seen this work, and why.
The task board does not show `With the tester` for it.
The card has two buttons:

- `Open it for the tester anyway`: crewdeck opens the second pull request, after the same checks and review as always.
  Some code hosts refuse a pull request without a difference; a new card then shows the reason and asks again.
- `Go on without the tester`: crewdeck shows the card that merges the first pull request.
  Nothing is merged before you press `Merge` there.

Your choice counts only for the commit on the card.
A newer commit of the task gets a new look, and the old card goes away.
If a crewmate's solution left the change out, tell the assistant; the crewmate can add it, and crewdeck then opens the second pull request as usual.

## When a required check fails for the second target

If the second pull request is not open yet, a card shows the results, with `Check again` and `Discard`.
If it is open with that commit, its own card shows them.
When newer work of the task fails while the second pull request still offers the earlier work, the newer results get a card of their own.
The assistant gets the output and has the crewmate fix the cause.

## Limits

- One project has at most one second target.
- A second target needs Git 2.41 or newer.
- [Several pull requests together](pull-request-batches.md) covers the first pull requests only; each second one has its own card.
- A pull request template longer than 50,000 bytes, or 3,500 on Azure DevOps, is left out.
  A repository with several templates to choose from uses only its default one.
- When someone renames a file in the tester's branch that the task added, crewdeck follows the new name.
  It cannot do that when one commit or merge changed more than half of the file together with its name, or when the old file was removed in another commit than the one that added the new one.
  Then it takes the work for gone, and the next time the work is offered, it opens a new pull request that adds the file again under its old name.
  You see the duplicate in that pull request, and nothing is merged before you press `Merge`.
- crewdeck does not delete the branches on the code host.
- A task that already has a pull request cannot be moved to another computer.
