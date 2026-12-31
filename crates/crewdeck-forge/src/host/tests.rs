use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crewdeck_git::Git;
use crewdeck_store::Store;
use crewdeck_types::{
    Card, CardShape, CareLevel, CommitIntoTarget, MERGE_REQUEST_CLOSED_REASON,
    MERGE_REQUEST_MERGED_REASON, Project, TaskId,
};
use tempfile::TempDir;

use super::{BranchRule, CodeHost, HostCall, HostWords, MergeReply, NewPullRequest, TemplatePlace};
use crate::{
    CHECK_AGAIN_OPTION_ID, CheckResult, CheckState, DISCARD_OPTION_ID, EndingKind, Error, Forge,
    JointMerge, MERGE_OPTION_ID, MergeAnswer, MergeCardOutcome, MergeOutcome, MergeReadiness,
    OfferedMerge, PullRequest, PullRequestState, Result, ReviewDecision, offered_merge,
};

const URL: &str = "https://code.example.test/acme/demo/-/merge_requests/7";
const ORIGIN: &str = "https://github.com/acme/demo.git";
const WORDS: HostWords = HostWords {
    host: "ExampleHub",
    request: "merge request",
    request_title: "Merge request",
    number_mark: '!',
    closed_reason: MERGE_REQUEST_CLOSED_REASON,
    merged_reason: MERGE_REQUEST_MERGED_REASON,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnMerge {
    Merge,
    Refuse,
    LoseTheAnswer,
}

#[derive(Debug)]
struct Script {
    remote: PathBuf,
    request: Option<PullRequest>,
    on_merge: OnMerge,
    rule: BranchRule,
    lose_create_answer: bool,
    created: usize,
    merged_heads: Vec<String>,
}

#[derive(Debug)]
struct ScriptedHost(Mutex<Script>);

impl ScriptedHost {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.0.lock().unwrap()
    }
}

fn lost_answer() -> Error {
    Error::MalformedOutput("the answer was lost".to_owned())
}

impl CodeHost for ScriptedHost {
    fn words(&self) -> HostWords {
        WORDS
    }

    fn merges_in_background(&self) -> bool {
        false
    }

    fn reports_behind(&self) -> bool {
        true
    }

    fn find<'a>(
        &'a self,
        _dir: &'a Path,
        _repo: &'a str,
        branch: &'a str,
        base: Option<&'a str>,
    ) -> HostCall<'a, Result<Option<String>>> {
        Box::pin(async move {
            Ok(self
                .script()
                .request
                .as_ref()
                .filter(|request| {
                    request.branch == branch && base.is_none_or(|base| request.base == base)
                })
                .map(|request| request.url.clone()))
        })
    }

    fn create<'a>(
        &'a self,
        _dir: &'a Path,
        _repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>> {
        Box::pin(async move {
            let mut script = self.script();
            let head = git(&script.remote, &["rev-parse", new.branch]);
            script.created += 1;
            script.request = Some(PullRequest {
                head,
                branch: new.branch.to_owned(),
                base: new.base.to_owned(),
                title: new.title.to_owned(),
                ..ready_request()
            });
            if script.lose_create_answer {
                return Err(lost_answer());
            }
            Ok(URL.to_owned())
        })
    }

    fn mark_ready<'a>(&'a self, _dir: &'a Path, _url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            self.script().request.as_mut().unwrap().readiness.draft = false;
            Ok(())
        })
    }

    fn close<'a>(&'a self, _dir: &'a Path, _url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            self.script().request.as_mut().unwrap().state = PullRequestState::Closed;
            Ok(())
        })
    }

    fn template(&self) -> TemplatePlace {
        TemplatePlace {
            paths: &[],
            most_bytes: 0,
        }
    }

    fn branch_rule<'a>(
        &'a self,
        _dir: &'a Path,
        _url: &'a str,
    ) -> HostCall<'a, Result<BranchRule>> {
        Box::pin(async move { Ok(self.script().rule) })
    }

    fn read<'a>(&'a self, _dir: &'a Path, _url: &'a str) -> HostCall<'a, Result<PullRequest>> {
        Box::pin(async move { self.script().request.clone().ok_or_else(lost_answer) })
    }

    fn merge<'a>(
        &'a self,
        _dir: &'a Path,
        _url: &'a str,
        head: &'a str,
    ) -> HostCall<'a, MergeReply> {
        Box::pin(async move {
            let mut script = self.script();
            script.merged_heads.push(head.to_owned());
            match script.on_merge {
                OnMerge::Merge => {
                    script.request.as_mut().unwrap().state = PullRequestState::Merged;
                    MergeReply::Accepted
                }
                OnMerge::Refuse => {
                    MergeReply::Refused(Error::MalformedOutput("the branch moved".to_owned()))
                }
                OnMerge::LoseTheAnswer => MergeReply::Unclear,
            }
        })
    }
}

fn joint(fixture: &Fixture, base_head: &str, merged: usize) -> JointMerge {
    JointMerge {
        change: CommitIntoTarget {
            project_id: fixture.project().id,
            base: "main".to_owned(),
            base_head: base_head.to_owned(),
            head: fixture.head.clone(),
        },
        merged,
        total: 2,
    }
}

fn ready_request() -> PullRequest {
    PullRequest {
        number: 7,
        url: URL.to_owned(),
        title: "Fix the bug".to_owned(),
        state: PullRequestState::Open,
        head: "a".repeat(40),
        branch: "crewdeck/task/1".to_owned(),
        base: "main".to_owned(),
        cross_repository: false,
        merge_failed: false,
        checks: vec![CheckResult {
            name: "test".to_owned(),
            state: CheckState::Passed,
            url: None,
        }],
        readiness: MergeReadiness {
            draft: false,
            merges_by_itself: false,
            needs_queue: false,
            conflicts: false,
            may_merge: true,
            squash_allowed: true,
            review: ReviewDecision::Settled,
            answer: MergeAnswer::Ready,
        },
        words: WORDS,
    }
}

struct Fixture {
    _temp: TempDir,
    store: Arc<Store>,
    host: Arc<ScriptedHost>,
    forge: Forge,
    task: TaskId,
    head: String,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let remote = temp.path().join("remote.git");
        let worktrees = temp.path().join("worktrees");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare"]);
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "crewdeck test"]);
        git(&repo, &["config", "user.email", "crewdeck@example.test"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        git(&repo, &["remote", "add", "origin", ORIGIN]);
        let instead = format!("url.{}.insteadOf", remote.display());
        git(&repo, &["config", &instead, ORIGIN]);
        git(&repo, &["push", "-q", "-u", "origin", "main"]);

        let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).unwrap());
        let writer = store.writer();
        let project = writer
            .create_project("demo", repo.to_string_lossy().into_owned())
            .await
            .unwrap();
        writer
            .set_project_care(project.id, CareLevel::Quick)
            .await
            .unwrap();
        let task = writer
            .create_task(project.id, "Fix the bug", "task brief")
            .await
            .unwrap()
            .id;
        let worktree = Git::new(repo, worktrees.clone())
            .create_worktree(task, "main")
            .await
            .unwrap();
        fs::write(worktree.path.join("feature.txt"), "feature\n").unwrap();
        git(&worktree.path, &["add", "feature.txt"]);
        git(&worktree.path, &["commit", "-q", "-m", "feature"]);
        let head = git(&worktree.path, &["rev-parse", "HEAD"]);

        let host = Arc::new(ScriptedHost(Mutex::new(Script {
            remote,
            request: None,
            on_merge: OnMerge::Merge,
            rule: BranchRule::MayBeBehind,
            lose_create_answer: false,
            created: 0,
            merged_heads: Vec::new(),
        })));
        let mut forge =
            Forge::new(Arc::clone(&store), worktrees).with_read_delay(Duration::from_millis(1));
        forge.scripted = Some(Arc::<ScriptedHost>::clone(&host));
        Self {
            _temp: temp,
            store,
            host,
            forge,
            task,
            head,
        }
    }

    fn project(&self) -> Project {
        self.store.reader().unwrap().projects().unwrap().remove(0)
    }

    fn target(&self) -> String {
        git(
            &self.host.script().remote,
            &["rev-parse", "refs/heads/main"],
        )
    }

    fn offer(&self) -> OfferedMerge {
        let reader = self.store.reader().unwrap();
        let events = reader.events(self.task).unwrap();
        offered_merge(&events, &reader.cards(self.task).unwrap()).unwrap()
    }

    async fn card(&self) -> Card {
        match self.forge.merge_card(self.task, None).await.unwrap() {
            MergeCardOutcome::Waiting { card, .. } => card,
            outcome => panic!("expected a waiting card, got {outcome:?}"),
        }
    }

    async fn press(&self, card: &Card, option: &str) -> MergeOutcome {
        self.store
            .writer()
            .answer_decision(card.id, option, None)
            .await
            .unwrap();
        self.forge.merge_answered(card.id).await.unwrap()
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    let output = command.current_dir(dir).args(args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn offered(card: &Card) -> Vec<&str> {
    match &card.shape {
        CardShape::Decision { options, .. } => {
            options.iter().map(|option| option.id.as_str()).collect()
        }
        CardShape::Note => Vec::new(),
    }
}

fn assert_only_own_words(text: &str) {
    assert!(!text.contains("GitHub"), "{text}");
    assert!(!text.to_lowercase().contains("pull request"), "{text}");
}

#[tokio::test]
async fn another_host_gets_the_shared_card_in_its_own_words_and_one_pinned_merge() {
    let fixture = Fixture::new().await;
    let opened = fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    assert_eq!((opened.number, &opened.head), (7, &fixture.head));

    let card = fixture.card().await;

    assert_eq!(offered(&card), [MERGE_OPTION_ID, DISCARD_OPTION_ID]);
    assert!(card.body_html.contains("Merge request !7 into"));
    assert!(card.body_html.contains("on ExampleHub"));
    assert!(card.body_html.contains(URL));
    assert_only_own_words(&card.body_html);

    let outcome = fixture.press(&card, MERGE_OPTION_ID).await;

    assert!(
        matches!(outcome, MergeOutcome::Merged { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        fixture.host.script().merged_heads,
        [fixture.head.as_str()],
        "one merge, for exactly the commit on the card"
    );
}

#[tokio::test]
async fn another_host_merges_jointly_with_the_same_rules_and_its_own_words() {
    let fixture = Fixture::new().await;
    fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    let card = fixture.card().await;
    let (offer, target) = (fixture.offer(), fixture.target());
    assert_eq!((offer.card_id, offer.answered), (card.id, false));

    let moved = joint(&fixture, &fixture.head, 0);
    let problem = fixture.forge.joint_merge_problem(card.id, &moved).await;
    let problem = problem.unwrap().unwrap();
    assert_eq!(
        problem,
        "Nothing was merged. main on ExampleHub moved after the card was shown."
    );
    let current = joint(&fixture, &target, 0);
    let problem = fixture.forge.joint_merge_problem(card.id, &current).await;
    assert_eq!(problem.unwrap(), None);
    assert!(fixture.host.script().merged_heads.is_empty());

    fixture
        .store
        .writer()
        .answer_decision(card.id, MERGE_OPTION_ID, None)
        .await
        .unwrap();
    assert!(fixture.offer().answered);
    let outcome = fixture.forge.merge_jointly(card.id, &current).await;
    assert!(matches!(outcome.unwrap(), MergeOutcome::Merged { .. }));
    assert_eq!(fixture.host.script().merged_heads, [fixture.head.as_str()]);
}

#[tokio::test]
async fn a_host_that_may_want_current_branches_keeps_requests_apart_and_says_what_is_known() {
    let fixture = Fixture::new().await;
    fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    fixture.card().await;
    let (offers, project) = ([fixture.offer()], fixture.project());
    for (rule, expected) in [
        (BranchRule::MayBeBehind, None),
        (
            BranchRule::MustBeCurrent,
            Some("only when its branch is up to date with main"),
        ),
        (
            BranchRule::Hidden,
            Some("ExampleHub does not show your account"),
        ),
        (
            BranchRule::Unknown,
            Some("crewdeck does not know whether ExampleHub merges a merge request into main"),
        ),
    ] {
        fixture.host.script().rule = rule;
        let reason = fixture
            .forge
            .keeps_apart(&project, &offers, &fixture.target())
            .await
            .unwrap();
        assert_eq!(reason.is_some(), expected.is_some(), "{reason:?}");
        if let (Some(reason), Some(expected)) = (reason, expected) {
            assert!(reason.contains(expected), "{reason}");
            assert_only_own_words(&reason);
        }
    }
}

#[tokio::test]
async fn a_lost_answer_to_create_finds_the_request_of_another_host_again() {
    let fixture = Fixture::new().await;
    fixture.host.script().lose_create_answer = true;

    let opened = fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();

    assert_eq!(opened.url, URL);
    assert_eq!(fixture.host.script().created, 1);
}

#[tokio::test]
async fn a_merge_that_another_host_refused_can_be_pressed_again() {
    let fixture = Fixture::new().await;
    fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    fixture.host.script().on_merge = OnMerge::Refuse;
    let card = fixture.card().await;

    let outcome = fixture.press(&card, MERGE_OPTION_ID).await;

    let MergeOutcome::Refused { reason } = outcome else {
        panic!("expected a refusal, got {outcome:?}");
    };
    assert!(
        reason.starts_with("ExampleHub refused the merge, and nothing was merged."),
        "{reason}"
    );
    assert!(reason.ends_with("the branch moved."), "{reason}");
    fixture.host.script().on_merge = OnMerge::Merge;
    let again = fixture.card().await;
    assert!(matches!(
        fixture.press(&again, MERGE_OPTION_ID).await,
        MergeOutcome::Merged { .. }
    ));
    assert_eq!(fixture.host.script().merged_heads.len(), 2);
}

#[tokio::test]
async fn an_unclear_merge_is_never_sent_to_another_host_twice() {
    let fixture = Fixture::new().await;
    fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    fixture.host.script().on_merge = OnMerge::LoseTheAnswer;
    let card = fixture.card().await;

    let outcome = fixture.press(&card, MERGE_OPTION_ID).await;

    let MergeOutcome::Unclear { reason } = outcome else {
        panic!("expected an unclear merge, got {outcome:?}");
    };
    assert!(reason.starts_with("crewdeck asked ExampleHub"), "{reason}");
    assert_only_own_words(&reason);
    let open = fixture.card().await;
    assert_eq!(offered(&open), [CHECK_AGAIN_OPTION_ID, DISCARD_OPTION_ID]);
    fixture.forge.merge_answered(card.id).await.unwrap();
    assert_eq!(fixture.host.script().merged_heads.len(), 1);

    fixture.host.script().request.as_mut().unwrap().state = PullRequestState::Merged;
    let finished = fixture.forge.refresh(fixture.task).await.unwrap();
    let Some(MergeCardOutcome::Finish(ending)) = finished else {
        panic!("expected the task to finish, got {finished:?}");
    };
    assert_eq!(ending.kind, EndingKind::Merged);
    assert_only_own_words(&ending.summary());
    assert_eq!(fixture.host.script().merged_heads.len(), 1);
}

#[tokio::test]
async fn a_request_closed_on_another_host_is_told_in_its_own_words() {
    let fixture = Fixture::new().await;
    fixture
        .forge
        .open_pr(fixture.task, &fixture.head)
        .await
        .unwrap();
    fixture.host.script().request.as_mut().unwrap().state = PullRequestState::Closed;

    let card = fixture.card().await;

    assert!(
        card.body_html
            .contains("The merge request was closed on ExampleHub without merging."),
        "{}",
        card.body_html
    );
    assert_only_own_words(&card.body_html);
}

#[test]
fn a_host_that_answers_ready_to_everything_is_ready() {
    assert_eq!(ready_request().readiness_problem(), None);
}

#[test]
fn every_reason_not_to_merge_is_told_in_the_words_of_the_host() {
    let ready = || ready_request().readiness;
    let cases = [
        (
            MergeReadiness {
                draft: true,
                ..ready()
            },
            "The merge request is a draft.",
        ),
        (
            MergeReadiness {
                merges_by_itself: true,
                ..ready()
            },
            "ExampleHub is already set to merge this merge request by itself",
        ),
        (
            MergeReadiness {
                needs_queue: true,
                ..ready()
            },
            "crewdeck does not add merge requests to a queue",
        ),
        (
            MergeReadiness {
                conflicts: true,
                ..ready()
            },
            "The merge request conflicts with main.",
        ),
        (
            MergeReadiness {
                may_merge: false,
                ..ready()
            },
            "Your ExampleHub account is not allowed to merge",
        ),
        (
            MergeReadiness {
                squash_allowed: false,
                ..ready()
            },
            "The repository does not allow squash merging",
        ),
        (
            MergeReadiness {
                review: ReviewDecision::Required,
                ..ready()
            },
            "needs an approving review on ExampleHub",
        ),
        (
            MergeReadiness {
                review: ReviewDecision::ChangesRequested,
                ..ready()
            },
            "A reviewer on ExampleHub asked for changes.",
        ),
        (
            MergeReadiness {
                answer: MergeAnswer::Undecided,
                ..ready()
            },
            "ExampleHub is still working out if this can be merged.",
        ),
        (
            MergeReadiness {
                answer: MergeAnswer::Behind,
                ..ready()
            },
            "brought up to date with main first",
        ),
        (
            MergeReadiness {
                answer: MergeAnswer::Blocked,
                ..ready()
            },
            "The repository's rules on ExampleHub block this merge.",
        ),
        (
            MergeReadiness {
                answer: MergeAnswer::Other("a state from next year".to_owned()),
                ..ready()
            },
            "ExampleHub reports the merge state as a state from next year.",
        ),
    ];
    for (readiness, expected) in cases {
        let request = PullRequest {
            readiness,
            ..ready_request()
        };
        let problem = request.readiness_problem().unwrap();
        assert!(problem.contains(expected), "{problem}");
        assert_only_own_words(&problem);
        assert!(!request.is_merge_ready(), "{expected}");
    }
}

#[test]
fn a_failed_check_is_named_before_a_review_or_the_answer_of_the_host() {
    let mut request = ready_request();
    request.checks[0].state = CheckState::Failed;
    request.readiness.review = ReviewDecision::Required;
    request.readiness.answer = MergeAnswer::Undecided;

    assert_eq!(
        request.readiness_problem().unwrap(),
        "These checks failed: test."
    );
    assert!(request.is_undecided(), "crewdeck still reads it again");
}
