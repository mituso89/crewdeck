use crewdeck_forge::FirstPullRequest;
use crewdeck_git::{SecondCommit, SecondCommitMade};
use crewdeck_types::{
    DecisionOption, OPEN_FOR_TESTER_OPTION, PullRequestNeed, SecondTarget, TESTER_CONFIRMED_OPTION,
    TaskPullRequestState, WITHOUT_TESTER_OPTION,
};

use super::*;

const SECOND: &str = "test/integration";
const SECOND_URL: &str = "https://github.com/acme/demo/pull/2";
const TEMPLATE: &str = "## What changed\n\n## How it was tested\n";

fn first_as_asked() -> FirstPullRequest {
    FirstPullRequest {
        draft: true,
        label: Some("bug".to_owned()),
        assignee: Some("@me".to_owned()),
    }
}

fn from_task_branch(head: &str) -> SecondCommit {
    SecondCommit {
        target: "main".to_owned(),
        head: head.to_owned(),
        made: SecondCommitMade::TaskBranch,
    }
}

impl Fixture {
    async fn opened_first(&self) -> (Task, String, PullRequest) {
        fs::create_dir_all(self.repo.join(".github")).unwrap();
        write_file(&self.repo, ".github/PULL_REQUEST_TEMPLATE.md", TEMPLATE);
        git(&self.repo, &argv!["add", ".github"]);
        git(&self.repo, &argv!["commit", "-q", "-m", "template"]);
        git(
            &self.repo,
            &argv!["push", "-q", "origin", "main", "main:test/integration"],
        );
        let (task, _, head) = self.task_with_worktree().await;
        let first = self
            .forge
            .open_first_pr(task.id, &head, &first_as_asked())
            .await
            .unwrap();
        (task, head, first)
    }

    fn pr(&self, index: usize) -> Value {
        self.state()["prs"][index].clone()
    }
}

#[tokio::test]
async fn the_first_is_a_draft_with_the_template_and_the_second_is_ready_with_a_short_text() {
    let fixture = Fixture::new();
    let (task, head, first) = fixture.opened_first().await;
    let second = fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();

    assert_eq!(first.url, PR_URL);
    assert!(first.readiness.draft);
    let sent = fixture.pr(0);
    assert_eq!(sent["baseRefName"], "main");
    assert_eq!(sent["label"], "bug");
    assert_eq!(sent["assignee"], "@me");
    let body = sent["body"].as_str().unwrap();
    assert!(body.starts_with(TEMPLATE.trim_end()), "{body}");
    assert!(body.contains("Opened by crewdeck for task"), "{body}");

    assert_eq!(second.url, SECOND_URL);
    assert!(!second.readiness.draft);
    assert_eq!(
        (second.head.as_str(), second.base.as_str()),
        (head.as_str(), SECOND)
    );
    let sent = fixture.pr(1);
    assert_eq!(sent["title"], "Fix the bug");
    assert_eq!(sent["label"], Value::Null);
    assert_eq!(sent["assignee"], Value::Null);
    let body = sent["body"].as_str().unwrap();
    assert!(!body.contains("What changed"), "{body}");
    assert!(
        body.contains(&format!("the same change as {PR_URL} into `{SECOND}`")),
        "{body}"
    );
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn opening_twice_or_after_a_lost_answer_keeps_one_pull_request_for_each_target() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture.set("createAnswerLost", Value::from(true));
    for _ in 0..2 {
        let second = fixture
            .forge
            .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
            .await
            .unwrap();
        assert_eq!(second.url, SECOND_URL);
        let first = fixture
            .forge
            .open_first_pr(task.id, &head, &first_as_asked())
            .await
            .unwrap();
        assert_eq!(first.url, PR_URL);
    }
    assert_eq!(fixture.gh_commands_named("create").len(), 2);
    let opened = fixture.count(task.id, |kind| {
        let TaskEventKind::OnSecondTarget { step } = kind else {
            return false;
        };
        matches!(**step, TaskEventKind::PullRequestOpened { .. })
    });
    assert_eq!(opened, 1);
}

#[tokio::test]
async fn a_conflict_moves_the_second_pull_request_to_its_own_branch() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let tree = format!("{head}^{{tree}}");
    let own = git(
        &fixture.repo,
        &argv!["commit-tree", "-p", "main", "-m", "own change", tree],
    );
    let commit = SecondCommit {
        target: "main".to_owned(),
        head: own.clone(),
        made: SecondCommitMade::OwnChange,
    };

    let second = fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &commit)
        .await
        .unwrap();

    let own_branch = Git::second_branch_name(task.id);
    assert_eq!((second.number, &second.branch), (3, &own_branch));
    assert_eq!(second.head, own);
    assert_eq!(fixture.remote_branch_head(&own_branch), own);
    assert_eq!(
        fixture.remote_branch_head(&Git::branch_name(task.id)),
        head,
        "the task branch keeps only the task's own work"
    );
    let states = [0, 1, 2].map(|index| fixture.pr(index)["state"].clone());
    assert_eq!(states, ["OPEN", "CLOSED", "OPEN"]);
}

#[tokio::test]
async fn work_that_is_not_in_the_first_pull_request_never_reaches_the_second_target() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    let tree = format!("{head}^{{tree}}");
    let newer = git(
        &fixture.repo,
        &argv!["commit-tree", "-p", &head, "-m", "newer work", tree],
    );
    let commit = SecondCommit {
        target: "main".to_owned(),
        head: newer.clone(),
        made: SecondCommitMade::OwnChange,
    };

    let error = fixture
        .forge
        .open_second_pr(task.id, SECOND, &newer, &commit)
        .await
        .unwrap_err();

    assert!(
        matches!(
            error,
            Error::Worktree(crewdeck_git::Error::HeadMoved { .. })
        ),
        "{error}"
    );
    let on_origin = git(&fixture.repo, &argv!["ls-remote", "origin"]);
    assert!(!on_origin.contains(&newer), "{on_origin}");
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
}

#[tokio::test]
async fn the_second_pull_request_needs_the_first_one_at_the_same_commit_and_another_target() {
    let fixture = Fixture::new();
    let (task, _, head) = fixture.task_with_worktree().await;
    let commit = from_task_branch(&head);
    let error = fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &commit)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::NoPullRequest(_)), "{error}");

    fixture
        .forge
        .open_first_pr(task.id, &head, &FirstPullRequest::default())
        .await
        .unwrap();
    let error = fixture
        .forge
        .open_second_pr(task.id, "main", &head, &commit)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::SameTarget { .. }), "{error}");
    let error = fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&"b".repeat(40)))
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            Error::Worktree(crewdeck_git::Error::HeadMoved { .. })
        ),
        "{error}"
    );
    assert_eq!(fixture.gh_commands_named("create").len(), 1);
}

#[tokio::test]
async fn marking_the_first_ready_never_merges_and_is_sent_once() {
    let fixture = Fixture::new();
    let (task, _, _) = fixture.opened_first().await;
    for _ in 0..2 {
        let first = fixture.forge.mark_first_pr_ready(task.id).await.unwrap();
        assert!(!first.readiness.draft);
    }
    assert_eq!(fixture.gh_commands_named("ready").len(), 1);
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn the_second_merge_uses_its_own_card_and_leaves_the_first_open() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let second = fixture.forge.on_second_target();
    let MergeCardOutcome::Waiting { card, problem, .. } =
        second.merge_card(task.id, None).await.unwrap()
    else {
        panic!("expected a card for the second target");
    };
    assert_eq!(problem, None);
    assert_eq!(card.title, "Merge \"Fix the bug\" into test/integration?");
    assert!(card.body_html.contains(SECOND_URL), "{}", card.body_html);
    assert!(!fixture.forge.is_merge_card(card.id).await.unwrap());
    assert!(second.is_merge_card(card.id).await.unwrap());
    assert_eq!(fixture.merges_sent(), 0);

    fixture.answer(card.id, MERGE_OPTION_ID).await;
    let outcome = second.merge_answered(card.id).await.unwrap();

    assert_eq!(
        outcome,
        MergeOutcome::Merged {
            url: SECOND_URL.to_owned(),
            head: head.clone()
        }
    );
    assert_eq!(fixture.merges_sent(), 1);
    let states = [0, 1].map(|index| fixture.pr(index)["state"].clone());
    assert_eq!(states, ["OPEN", "MERGED"]);
    let requests = fixture.store.reader().unwrap();
    let requests = requests.task_pull_requests(task.id).unwrap();
    let rows = requests
        .iter()
        .map(|request| (request.target.as_str(), request.draft, request.state))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            ("main", true, TaskPullRequestState::Open),
            (SECOND, false, TaskPullRequestState::Merged)
        ]
    );
    assert_eq!(
        fixture.count(task.id, |kind| matches!(
            kind,
            TaskEventKind::PullRequestMerged { .. }
        )),
        0,
        "the first pull request is not merged"
    );
    let again = second.merge_answered(card.id).await.unwrap();
    assert!(matches!(again, MergeOutcome::Merged { .. }));
    assert_eq!(fixture.merges_sent(), 1);
}

#[tokio::test]
async fn the_second_card_refuses_a_press_after_its_pull_request_moved() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let second = fixture.forge.on_second_target();
    let MergeCardOutcome::Waiting { card, .. } = second.merge_card(task.id, None).await.unwrap()
    else {
        panic!("expected a card for the second target");
    };
    let mut state = fixture.state();
    state["prs"][1]["pinnedHead"] = Value::from(true);
    state["prs"][1]["headRefOid"] = Value::from("d".repeat(40));
    fixture.write_state(&state);

    fixture.answer(card.id, MERGE_OPTION_ID).await;
    let outcome = second.merge_answered(card.id).await.unwrap();

    assert!(
        refused(&outcome).contains("moved from commit"),
        "{outcome:?}"
    );
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn newer_work_that_crewdeck_pushed_is_not_blamed_on_someone_else() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let second = fixture.forge.on_second_target();
    let shown = async || {
        let outcome = second.merge_card(task.id, None).await.unwrap();
        let MergeCardOutcome::Waiting { card, problem, .. } = outcome else {
            panic!("expected a card for the second target, got {outcome:?}");
        };
        let need = fixture
            .events(task.id)
            .into_iter()
            .rev()
            .find_map(|event| match event {
                TaskEventKind::OnSecondTarget { step } => match *step {
                    TaskEventKind::PullRequestMergeCardPosted { need, .. } => Some(need),
                    _ => None,
                },
                _ => None,
            })
            .unwrap();
        (card, problem.unwrap_or_default(), need)
    };
    let (offered, ..) = shown().await;
    assert_eq!(option_ids(&offered)[0], MERGE_OPTION_ID);

    let worktree = fixture.worktrees.join(task.id.to_string());
    write_file(&worktree, "feature.txt", "better feature\n");
    git(&worktree, &argv!["commit", "-qam", "better"]);
    let newer = git(&worktree, &argv!["rev-parse", "HEAD"]);
    let writer = fixture.store.writer();
    let command = "git --version".parse().unwrap();
    writer
        .add_project_check(task.project_id, command, 30)
        .await
        .unwrap();
    fixture
        .forge
        .open_first_pr(task.id, &newer, &first_as_asked())
        .await
        .unwrap();
    let task_branch = Git::branch_name(task.id);
    assert_eq!(fixture.pr(1)["headRefName"], task_branch.as_str());
    assert_eq!(fixture.remote_branch_head(&task_branch), newer);

    fixture.answer(offered.id, MERGE_OPTION_ID).await;
    let outcome = second.merge_answered(offered.id).await.unwrap();
    assert!(
        refused(&outcome).contains("moved from commit"),
        "{outcome:?}"
    );
    let (card, problem, need) = shown().await;
    assert!(!problem.contains("Someone else"), "{problem}");
    assert!(problem.contains("newer work"), "{problem}");
    assert!(problem.contains(&newer[..12]), "{problem}");
    assert!(problem.contains("has not run"), "{problem}");
    assert_eq!(need, None);
    assert_eq!(option_ids(&card)[0], CHECK_AGAIN_OPTION_ID);

    let change = CommitIntoTarget {
        project_id: task.project_id,
        base: SECOND.to_owned(),
        base_head: fixture.remote_branch_head(SECOND),
        head: newer,
    };
    writer.start_checks(task.id, change, false).await.unwrap();
    let waiting = fixture.store.reader().unwrap().next_waiting_check();
    let run = waiting.unwrap().unwrap().id;
    writer.begin_check_run(run).await.unwrap();
    writer
        .end_check_run(run, CheckResult::Failed, String::new())
        .await
        .unwrap();
    let (_, problem, need) = shown().await;
    assert!(problem.contains("did not pass"), "{problem}");
    assert_eq!(need, Some(PullRequestNeed::FailedCheck));

    let mut state = fixture.state();
    state["prs"][1]["pinnedHead"] = Value::from(true);
    state["prs"][1]["headRefOid"] = Value::from("d".repeat(40));
    fixture.write_state(&state);
    let (_, problem, need) = shown().await;
    assert!(problem.contains("Someone else"), "{problem}");
    assert_eq!(need, Some(PullRequestNeed::Attention));
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn the_second_card_names_the_failed_commit_of_its_own_branch() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    let own_commit = |of: &str| {
        let tree = format!("{of}^{{tree}}");
        git(
            &fixture.repo,
            &argv!["commit-tree", "-p", "main", "-m", "own change", tree],
        )
    };
    let commit = SecondCommit {
        target: "main".to_owned(),
        head: own_commit(&head),
        made: SecondCommitMade::OwnChange,
    };
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &commit)
        .await
        .unwrap();
    let writer = fixture.store.writer();
    let command = "git --version".parse().unwrap();
    writer
        .add_project_check(task.project_id, command, 30)
        .await
        .unwrap();
    let worktree = fixture.worktrees.join(task.id.to_string());
    write_file(&worktree, "feature.txt", "better feature\n");
    git(&worktree, &argv!["commit", "-qam", "better"]);
    let newer = git(&worktree, &argv!["rev-parse", "HEAD"]);
    fixture
        .forge
        .open_first_pr(task.id, &newer, &first_as_asked())
        .await
        .unwrap();
    let prepared = own_commit(&newer);
    let change = CommitIntoTarget {
        project_id: task.project_id,
        base: SECOND.to_owned(),
        base_head: fixture.remote_branch_head(SECOND),
        head: prepared.clone(),
    };
    writer.start_checks(task.id, change, false).await.unwrap();
    let waiting = fixture.store.reader().unwrap().next_waiting_check();
    let run = waiting.unwrap().unwrap().id;
    writer.begin_check_run(run).await.unwrap();
    writer
        .end_check_run(run, CheckResult::Failed, String::new())
        .await
        .unwrap();

    let second = fixture.forge.on_second_target();
    let outcome = second.merge_card(task.id, None).await.unwrap();
    let MergeCardOutcome::Waiting { card, problem, .. } = outcome else {
        panic!("expected a card for the second target, got {outcome:?}");
    };
    let problem = problem.unwrap_or_default();
    let failed = format!("did not pass for commit {}", &prepared[..12]);
    assert!(problem.contains(&failed), "{problem}");
    assert_eq!(option_ids(&card)[0], CHECK_AGAIN_OPTION_ID);
}

#[tokio::test]
async fn the_first_one_waits_until_the_tester_confirmed_the_work() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    let writer = fixture.store.writer();
    let test_in = async |branch: &str| {
        let wanted = SecondTarget {
            project_id: task.project_id,
            branch: branch.to_owned(),
            first_draft: true,
            first_label: None,
            first_assignee: None,
        };
        writer.set_second_target(wanted).await.unwrap();
    };
    test_in(SECOND).await;
    fixture.forge.mark_first_pr_ready(task.id).await.unwrap();
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let problem = async || match fixture.forge.merge_card(task.id, None).await.unwrap() {
        MergeCardOutcome::Waiting { problem, .. } => problem,
        other => panic!("expected a card: {other:?}"),
    };
    let not_confirmed = "the tester has not confirmed this work in test/integration yet";
    assert!(problem().await.unwrap().contains(not_confirmed));
    test_in("main").await;
    assert_eq!(problem().await, None, "its own target has no tester");
    test_in(SECOND).await;

    let second = writer.clone().on_second_target();
    second
        .record_pull_request_merged(task.id, SECOND_URL, head.as_str())
        .await
        .unwrap();
    let ask = async || {
        writer
            .emit_tester_card(
                task.id,
                SECOND_URL.to_owned(),
                "With the tester".to_owned(),
                "body".to_owned(),
                question([TESTER_CONFIRMED_OPTION, "tester-problem"]),
            )
            .await
            .unwrap()
    };
    let card = ask().await;
    assert!(problem().await.unwrap().contains(not_confirmed));
    fixture.answer(card.id, "tester-problem").await;
    assert!(problem().await.unwrap().contains(not_confirmed));
    let newest = ask().await;
    assert!(problem().await.unwrap().contains(not_confirmed));
    fixture.answer(newest.id, TESTER_CONFIRMED_OPTION).await;
    assert_eq!(problem().await, None);
}

fn question(options: [&str; 2]) -> CardShape {
    CardShape::Decision {
        options: options
            .map(|id| DecisionOption {
                id: id.to_owned(),
                label: id.to_owned(),
                recommended: false,
            })
            .to_vec(),
        answer: None,
        expired_at_ms: None,
    }
}

#[tokio::test]
async fn only_the_user_releases_work_that_no_tester_has_and_only_for_that_commit() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    let writer = fixture.store.writer();
    writer
        .set_second_target(SecondTarget {
            project_id: task.project_id,
            branch: SECOND.to_owned(),
            first_draft: true,
            first_label: None,
            first_assignee: None,
        })
        .await
        .unwrap();
    fixture.forge.mark_first_pr_ready(task.id).await.unwrap();
    let ask = async |head: &str| {
        let shape = question([OPEN_FOR_TESTER_OPTION, WITHOUT_TESTER_OPTION]);
        let (title, body) = ("No tester has this work".to_owned(), "body".to_owned());
        writer
            .emit_untested_card(
                task.id,
                SECOND.to_owned(),
                head.to_owned(),
                title,
                body,
                shape,
            )
            .await
            .unwrap()
            .id
    };
    let is_held = async || match fixture.forge.merge_card(task.id, None).await.unwrap() {
        MergeCardOutcome::Waiting { problem, .. } => problem.is_some_and(|problem| {
            problem.contains("the tester has not confirmed this work in test/integration yet")
        }),
        other => panic!("expected a card: {other:?}"),
    };

    let other = ask(&"b".repeat(40)).await;
    fixture.answer(other, WITHOUT_TESTER_OPTION).await;
    assert!(is_held().await, "the choice was for another commit");
    let anyway = ask(&head).await;
    assert!(is_held().await);
    fixture.answer(anyway, OPEN_FOR_TESTER_OPTION).await;
    assert!(is_held().await);
    let without = ask(&head).await;
    fixture.answer(without, WITHOUT_TESTER_OPTION).await;
    assert!(!is_held().await);
    assert_eq!(fixture.merges_sent(), 0);
}

#[tokio::test]
async fn a_refusal_counts_only_for_the_open_commit_and_the_card_says_what_happens() {
    let fixture = Fixture::new();
    let (task, head, _) = fixture.opened_first().await;
    fixture
        .forge
        .open_second_pr(task.id, SECOND, &head, &from_task_branch(&head))
        .await
        .unwrap();
    let set = |field: &str, value: Value| {
        let mut state = fixture.state();
        state["prs"][1][field] = value;
        fixture.write_state(&state);
    };
    let second = fixture.forge.on_second_target();
    let refused = async || fixture.forge.refused_second_commit(task.id).await.unwrap();
    let problem = async || match second.merge_card(task.id, None).await.unwrap() {
        MergeCardOutcome::Waiting { problem, .. } => problem.unwrap_or_default(),
        other => panic!("expected a card: {other:?}"),
    };
    assert_eq!(refused().await, None);

    for (field, value, reason) in [
        ("mergeStateStatus", "BEHIND", "only from the newest commit"),
        ("mergeable", "CONFLICTING", "conflicts with"),
    ] {
        set(field, Value::from(value));
        assert_eq!(refused().await, Some(head.clone()), "{value}");
        let problem = problem().await;
        assert!(problem.contains(reason), "{problem}");
        assert!(problem.contains("crewdeck makes no new one"), "{problem}");
        assert!(!problem.contains("up to date"), "{problem}");
    }

    let tree = format!("{head}^{{tree}}");
    let tip = git(
        &fixture.repo,
        &argv!["commit-tree", "-p", "main", "-m", "others", tree],
    );
    let moved = format!("{tip}:refs/heads/{SECOND}");
    git(&fixture.repo, &argv!["push", "-q", "origin", moved]);
    let text = problem().await;
    assert!(
        text.contains("on a branch for test/integration only"),
        "{text}"
    );
    assert!(text.contains("do not update the branch"), "{text}");

    set("mergeStateStatus", Value::from("UNKNOWN"));
    assert_eq!(refused().await, None, "the host has not decided");
    set("mergeStateStatus", Value::from("BEHIND"));
    set("pinnedHead", Value::from(true));
    set("headRefOid", Value::from("d".repeat(40)));
    assert_eq!(refused().await, None, "the host answers for another commit");
}
