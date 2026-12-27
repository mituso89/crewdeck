#![expect(
    clippy::panic,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

mod support;

use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crewdeck_forge::{Error, Forge};
use crewdeck_store::{ShareError, Store};
use crewdeck_types::{
    Card, CardId, CardShape, CardSharing, DecisionOption, SharePreview, SharedCard, Task,
};
use serde_json::{Value, json};
use support::install_fake_gh;
use tempfile::TempDir;

struct Fixture {
    temp: TempDir,
    state_path: PathBuf,
    log_path: PathBuf,
    store: Arc<Store>,
    forge: Forge,
    task: Task,
}

impl Fixture {
    async fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(temp.path().join("crewdeck.db")).unwrap());
        let state_path = temp.path().join("fake-gh-state.json");
        let log_path = temp.path().join("fake-gh-log.jsonl");
        let gh_dir = temp.path().join("fake gh bin");
        fs::create_dir(&gh_dir).unwrap();
        fs::write(&state_path, "{}").unwrap();
        install_fake_gh(&gh_dir, &state_path, &log_path);
        let mut paths = vec![gh_dir];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        let search_path: OsString = std::env::join_paths(paths).unwrap();
        let forge = Forge::new(Arc::clone(&store), temp.path().join("worktrees"))
            .with_gh_search_path(search_path);
        let writer = store.writer();
        let project = writer
            .create_project("demo", "/repos/no-longer-there")
            .await
            .unwrap();
        writer
            .set_project_share_cards(project.id, true)
            .await
            .unwrap();
        let task = writer.create_task(project.id, "work", "").await.unwrap();
        Self {
            temp,
            state_path,
            log_path,
            store,
            forge,
            task,
        }
    }

    async fn decision(&self) -> Card {
        let options = [("redis", "Redis", true), ("memory", "In memory", false)];
        self.store
            .writer()
            .emit_card(
                self.task.id,
                "Which cache?",
                "<style>p{}</style><p>Pick <b>one</b>.</p>",
                CardShape::Decision {
                    options: options
                        .map(|(id, label, recommended)| DecisionOption {
                            id: id.to_owned(),
                            label: label.to_owned(),
                            recommended,
                        })
                        .to_vec(),
                    answer: None,
                    expired_at_ms: None,
                },
            )
            .await
            .unwrap()
    }

    async fn preview(&self, card: CardId) -> SharePreview {
        match self.forge.card_sharing(card).await.unwrap() {
            CardSharing::Preview { preview } => preview,
            shared @ CardSharing::Shared { .. } => panic!("expected a preview, got {shared:?}"),
        }
    }

    async fn share(&self, card: CardId) -> SharedCard {
        let preview = self.preview(card).await;
        self.forge.share_card(card, &preview).await.unwrap()
    }

    fn listed(&self) -> Vec<SharedCard> {
        self.store.reader().unwrap().shared_cards().unwrap()
    }

    fn state(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(&self.state_path).unwrap()).unwrap()
    }

    fn set(&self, field: &str, value: Value) {
        let mut state = self.state();
        state[field] = value;
        fs::write(&self.state_path, state.to_string()).unwrap();
    }

    fn gists(&self) -> Vec<Value> {
        self.state()["gists"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn sent(&self, method: &str) -> usize {
        fs::read_to_string(&self.log_path)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.contains(&format!("\"{method}\"")))
            .count()
    }
}

#[tokio::test]
async fn a_shared_card_is_a_secret_gist_with_exactly_the_previewed_text() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;

    let preview = fixture.preview(card.id).await;

    assert_eq!(preview.account, "octo-tester");
    assert!(
        preview.text.starts_with(
            "# Which cache?\n\nPick <b>one</b>.\n\n## Options\n\n- Redis (recommended)\n- In memory\n"
        ),
        "{}",
        preview.text
    );
    assert_eq!(fixture.sent("POST"), 0);
    assert!(fixture.gists().is_empty());

    let shared = fixture.forge.share_card(card.id, &preview).await.unwrap();

    let gists = fixture.gists();
    assert_eq!(gists.len(), 1);
    assert_eq!(gists[0]["public"], json!(false));
    assert_eq!(gists[0]["description"], preview.description.as_str());
    let mut files = json!({});
    files[&preview.file_name] = json!({ "content": preview.text });
    assert_eq!(gists[0]["files"], files);
    assert_eq!(shared.url.as_deref(), gists[0]["html_url"].as_str());
    assert_eq!(shared.account, "octo-tester");
    assert_eq!(fixture.listed(), std::slice::from_ref(&shared));
    assert_eq!(
        fixture.forge.card_sharing(card.id).await.unwrap(),
        CardSharing::Shared { shared }
    );
}

#[tokio::test]
async fn an_answer_is_not_part_of_the_copy() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let before = fixture.preview(card.id).await;

    fixture
        .store
        .writer()
        .answer_decision(card.id, "memory", Some("my private note".to_owned()))
        .await
        .unwrap();

    assert_eq!(fixture.preview(card.id).await, before);
}

#[tokio::test]
async fn nothing_is_sent_when_the_preview_or_the_account_is_no_longer_the_same() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;

    let mut other = preview.clone();
    other.text.push_str("more");
    let error = fixture.forge.share_card(card.id, &other).await.unwrap_err();
    assert!(matches!(error, Error::SharePreviewChanged), "{error}");

    fixture.set("account", json!("work-account"));
    let error = fixture
        .forge
        .share_card(card.id, &preview)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::SharePreviewChanged), "{error}");

    assert_eq!(fixture.sent("POST"), 0);
    assert!(fixture.listed().is_empty());
}

#[tokio::test]
async fn a_project_with_sharing_off_shares_nothing_but_can_still_remove_links() {
    let fixture = Fixture::new().await;
    let shared = fixture.decision().await;
    fixture.share(shared.id).await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    fixture
        .store
        .writer()
        .set_project_share_cards(fixture.task.project_id, false)
        .await
        .unwrap();

    for error in [
        fixture.forge.card_sharing(card.id).await.unwrap_err(),
        fixture
            .forge
            .share_card(card.id, &preview)
            .await
            .unwrap_err(),
    ] {
        assert!(
            matches!(
                error,
                Error::Store(crewdeck_store::Error::Share(ShareError::SharingOff))
            ),
            "{error}"
        );
    }
    assert_eq!(fixture.gists().len(), 1);

    fixture.forge.remove_card_link(shared.id).await.unwrap();
    assert!(fixture.gists().is_empty());
    assert!(fixture.listed().is_empty());
}

#[tokio::test]
async fn removing_a_link_deletes_only_its_gist_and_works_when_it_is_already_gone() {
    let fixture = Fixture::new().await;
    let first = fixture.decision().await;
    let second = fixture.decision().await;
    fixture.share(first.id).await;
    let kept = fixture.share(second.id).await;

    fixture.forge.remove_card_link(first.id).await.unwrap();

    let gists = fixture.gists();
    assert_eq!(gists.len(), 1);
    assert_eq!(gists[0]["html_url"].as_str(), kept.url.as_deref());
    assert_eq!(fixture.listed(), [kept]);

    fixture.set("gists", json!([]));
    fixture.forge.remove_card_link(second.id).await.unwrap();
    assert!(fixture.listed().is_empty());
    fixture.share(second.id).await;
}

#[tokio::test]
async fn a_link_stays_listed_when_github_did_not_remove_it() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let shared = fixture.share(card.id).await;

    fixture.set("account", json!("work-account"));
    let error = fixture.forge.remove_card_link(card.id).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("gh auth switch --user octo-tester"),
        "{error}"
    );

    fixture.set("account", json!("octo-tester"));
    fixture.set("gistMode", json!("deleteIsHidden"));
    fixture.forge.remove_card_link(card.id).await.unwrap_err();

    fixture.set(
        "fail",
        json!({ "api user": "error connecting to api.github.com" }),
    );
    let error = fixture.forge.remove_card_link(card.id).await.unwrap_err();
    assert!(matches!(error, Error::Offline { .. }), "{error}");

    assert_eq!(fixture.gists().len(), 1);
    assert_eq!(fixture.listed(), [shared]);
}

#[tokio::test]
async fn a_refused_share_leaves_nothing_behind() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    let missing_scope = "gh: Not Found (HTTP 404)\ngh: This API operation needs the \"gist\" scope. To request it, run:  gh auth refresh -h github.com -s gist";
    for (message, told) in [
        (missing_scope, "gh auth refresh -h github.com -s gist"),
        ("gh: Validation Failed (HTTP 422)", "Validation Failed"),
        ("gh: Resource not accessible (HTTP 403)", "not allowed"),
    ] {
        fixture.set("fail", json!({ "api gists": message }));
        let error = fixture
            .forge
            .share_card(card.id, &preview)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(told), "{error}");
        assert!(fixture.listed().is_empty(), "{message}");
    }

    fixture.set("fail", json!({}));
    fixture.share(card.id).await;
}

#[tokio::test]
async fn a_lost_answer_never_loses_the_link() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    fixture.set("gistMode", json!("createsButAnswerIsLost"));
    let shared = fixture.share(card.id).await;
    assert_eq!(
        shared.url.as_deref(),
        fixture.gists()[0]["html_url"].as_str()
    );
    fixture.forge.remove_card_link(card.id).await.unwrap();

    for mode in ["answerIsLost", "answersAreLost"] {
        fixture.set("gistMode", json!("works"));
        let preview = fixture.preview(card.id).await;
        fixture.set("gistMode", json!(mode));
        let error = fixture
            .forge
            .share_card(card.id, &preview)
            .await
            .unwrap_err();
        assert!(matches!(error, Error::ShareUnclear { .. }), "{error}");
        let listed = fixture.listed();
        assert_eq!(listed.len(), 1, "{mode}");
        assert_eq!(listed[0].url, None);

        fixture.set("gistMode", json!("works"));
        fixture.set(
            "gists",
            json!([{
                "id": "late",
                "html_url": "https://gist.github.com/late",
                "description": preview.description,
                "owner": { "login": "octo-tester" }
            }]),
        );
        fixture.forge.remove_card_link(card.id).await.unwrap();
        assert!(fixture.gists().is_empty(), "{mode}");
        assert!(fixture.listed().is_empty(), "{mode}");
    }
}

#[tokio::test]
async fn a_reopened_card_waits_for_its_running_share_and_shows_the_result() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    for (mode, has_url) in [("works", true), ("answerIsLost", false)] {
        let preview = fixture.preview(card.id).await;
        let posts = fixture.sent("POST");
        fixture.set("gistMode", json!("createsWhenReleased"));
        let forge = fixture.forge.clone();
        let share = tokio::spawn(async move { forge.share_card(card.id, &preview).await });
        while fixture.sent("POST") == posts {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        assert_eq!(fixture.forge.creating_link(), Some(card.id));
        let mut reopened = Box::pin(fixture.forge.card_sharing(card.id));
        tokio::time::timeout(Duration::from_millis(300), &mut reopened)
            .await
            .unwrap_err();

        fixture.set("gistMode", json!(mode));
        let shown = reopened.await.unwrap();
        assert_eq!(share.await.unwrap().is_ok(), has_url, "{mode}");
        assert_eq!(fixture.forge.creating_link(), None);
        let CardSharing::Shared { shared } = shown else {
            panic!("expected a shared card, got {shown:?}");
        };
        assert_eq!(shared.url.is_some(), has_url, "{mode}");
        assert_eq!(fixture.listed(), [shared]);
        fixture.forge.remove_card_link(card.id).await.unwrap();
    }
}

#[tokio::test]
async fn a_share_that_stops_early_is_no_longer_being_created() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    fixture.set("gistMode", json!("createsWhenReleased"));

    tokio::select! {
        shared = fixture.forge.share_card(card.id, &preview) => panic!("{shared:?}"),
        () = async {
            while fixture.sent("POST") == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        } => {}
    }

    assert_eq!(fixture.forge.creating_link(), None);
    let listed = fixture.listed();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].url, None);
}

#[tokio::test]
async fn removing_a_link_that_is_still_being_created_leaves_no_gist() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    fixture.set("gistMode", json!("createsSlowly"));
    let forge = fixture.forge.clone();

    let (shared, removed) = tokio::join!(fixture.forge.share_card(card.id, &preview), async {
        while fixture.sent("POST") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        forge.remove_card_link(card.id).await
    });

    shared.unwrap();
    removed.unwrap();
    assert!(fixture.gists().is_empty());
    assert!(fixture.listed().is_empty());
}

#[tokio::test]
async fn a_gist_whose_link_cannot_be_saved_is_deleted_or_stays_listed() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    fixture.set("gistMode", json!("answerHasNoAddress"));

    let error = fixture
        .forge
        .share_card(card.id, &preview)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Store(_)), "{error}");
    assert_eq!(fixture.sent("POST"), 1);
    assert!(fixture.gists().is_empty());
    assert!(fixture.listed().is_empty());

    let id = format!("{:032x}", 1);
    let delete = format!("api gists/{id}");
    fixture.set(
        "fail",
        json!({ delete: "error connecting to api.github.com" }),
    );
    let error = fixture
        .forge
        .share_card(card.id, &preview)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("the secret gist {id} may still exist")),
        "{error}"
    );
    assert_eq!(fixture.gists().len(), 1);
    let listed = fixture.listed();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].url, None);

    fixture.set("fail", json!({}));
    fixture.forge.remove_card_link(card.id).await.unwrap();
    assert!(fixture.gists().is_empty());
    assert!(fixture.listed().is_empty());
}

#[tokio::test]
async fn an_unconfirmed_gist_is_found_behind_many_newer_ones() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let preview = fixture.preview(card.id).await;
    fixture.set("gistMode", json!("answerIsLost"));
    fixture
        .forge
        .share_card(card.id, &preview)
        .await
        .unwrap_err();
    let gist = |id: String, description: &str| {
        json!({
            "id": id,
            "html_url": format!("https://gist.github.com/{id}"),
            "description": description,
            "owner": { "login": "octo-tester" }
        })
    };
    let mut gists = (0..230)
        .map(|index| gist(format!("other{index}"), "something else"))
        .collect::<Vec<_>>();
    gists.push(gist("late".to_owned(), &preview.description));
    fixture.set("gists", Value::from(gists));

    fixture.forge.remove_card_link(card.id).await.unwrap();

    let left = fixture.gists();
    assert_eq!(left.len(), 230);
    assert!(left.iter().all(|gist| gist["id"] != "late"));
    assert!(fixture.listed().is_empty());
}

#[tokio::test]
async fn a_missing_or_signed_out_gh_says_what_to_do() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let empty = fixture.temp.path().join("empty");
    fs::create_dir(&empty).unwrap();
    let error = Forge::new(Arc::clone(&fixture.store), fixture.temp.path())
        .with_gh_search_path(empty)
        .card_sharing(card.id)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::GhMissing { .. }), "{error}");

    fixture.set(
        "authError",
        json!("To get started with GitHub CLI, please run:  gh auth login"),
    );
    let error = fixture.forge.card_sharing(card.id).await.unwrap_err();
    assert!(matches!(error, Error::NotSignedIn { .. }), "{error}");
}

#[tokio::test]
async fn a_given_search_path_is_the_only_place_for_gh() {
    let fixture = Fixture::new().await;
    let card = fixture.decision().await;
    let empty = fixture.temp.path().join("empty");
    fs::create_dir(&empty).unwrap();

    let error = Forge::new(Arc::clone(&fixture.store), fixture.temp.path())
        .with_gh_search_path(empty)
        .with_found_gh(async { panic!("gh was looked up elsewhere") })
        .await
        .card_sharing(card.id)
        .await
        .unwrap_err();

    assert!(matches!(error, Error::GhMissing { .. }), "{error}");
}

#[tokio::test]
async fn a_long_card_arrives_whole() {
    let fixture = Fixture::new().await;
    let body = format!("<pre>{}</pre>", "0123456789abcde\n".repeat(4_000));
    let card = fixture
        .store
        .writer()
        .emit_card(fixture.task.id, "Log", body, CardShape::Note)
        .await
        .unwrap();
    let preview = fixture.preview(card.id).await;
    assert!(preview.text.len() > 63_000);

    fixture.forge.share_card(card.id, &preview).await.unwrap();

    assert_eq!(
        fixture.gists()[0]["files"][&preview.file_name]["content"],
        preview.text.as_str()
    );
}
