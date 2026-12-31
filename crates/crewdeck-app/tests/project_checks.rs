#![expect(clippy::unwrap_used, reason = "test helpers fail fast on setup errors")]

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use crewdeck_app::AppState;
use crewdeck_core::MemorySecretStore;
use crewdeck_git::Git;
use crewdeck_types::{
    AddProjectCheck, CheckId, CoreCommand, ProjectId, RemoveProject, SetCheckMinutes, SettingsView,
};

#[path = "support/core_calls.rs"]
mod core_calls;

use core_calls::core_calls;

core_calls! {
    add_project_check(input: AddProjectCheck) -> Settings(SettingsView) = CoreCommand::AddProjectCheck(input);
    clean_check_folder(project_id: ProjectId) -> CheckFolderRemoved(bool) = CoreCommand::CleanCheckFolder { project_id };
    delete_project_check(check_id: CheckId) -> Settings(SettingsView) = CoreCommand::DeleteProjectCheck { check_id };
    remove_project(input: RemoveProject) -> Settings(SettingsView) = CoreCommand::RemoveProject(input);
    set_check_minutes(input: SetCheckMinutes) -> Settings(SettingsView) = CoreCommand::SetCheckMinutes(input);
    settings() -> Settings(SettingsView) = CoreCommand::Settings;
}

fn git(repo: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn every_change_of_a_required_check_returns_the_new_settings() {
    let dir = tempfile::tempdir().unwrap();
    let state = AppState::open_with_parts(
        &dir.path().join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().to_path_buf(),
    )
    .unwrap();
    let repo = dir.path().join("repo");
    let project = state
        .core
        .store
        .writer()
        .create_project("harbor", repo.to_str().unwrap())
        .await
        .unwrap();
    let add = |command: &str| AddProjectCheck {
        project_id: project.id,
        command: command.to_owned(),
        minutes: 30,
    };

    let view = add_project_check(&state, add("npm test")).await.unwrap();
    assert_eq!(view.project_checks.len(), 1);
    let check = view.project_checks[0].clone();
    assert_eq!((check.command.as_str(), check.minutes), ("npm test", 30));

    let refused = add_project_check(&state, add("npm test | tee log"))
        .await
        .unwrap_err();
    assert!(refused.message.contains('|'), "{}", refused.message);

    let view = set_check_minutes(
        &state,
        SetCheckMinutes {
            check_id: check.id,
            minutes: 45,
        },
    )
    .await
    .unwrap();
    assert_eq!(view.project_checks[0].minutes, 45);
    assert!(!clean_check_folder(&state, project.id).await.unwrap());

    let view = delete_project_check(&state, check.id).await.unwrap();
    assert!(view.project_checks.is_empty());
    assert!(settings(&state).await.unwrap().project_checks.is_empty());
}

#[tokio::test]
async fn the_check_folder_is_removed_when_the_cache_folder_is_somewhere_else() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let repo = dir.path().join("repo");
    std::fs::create_dir(&data).unwrap();
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("file.txt"), "work").unwrap();
    git(&repo, &["add", "file.txt"]);
    git(&repo, &["commit", "-q", "-m", "first"]);
    let state = AppState::open_with_parts(
        &data.join("crewdeck.db"),
        Arc::new(MemorySecretStore::default()),
        HashMap::new(),
        dir.path().join("cache"),
    )
    .unwrap();
    let project = crewdeck_core::ensure_project(&state.core.store, &repo)
        .await
        .unwrap();
    let folder = data
        .join("worktrees")
        .join("checks")
        .join(project.id.to_string());
    let checks = Git::new(&repo, data.join("worktrees"));

    drop(checks.open_check_folder(project.id, "main").await.unwrap());
    assert!(folder.join("file.txt").exists());
    assert!(clean_check_folder(&state, project.id).await.unwrap());
    assert!(!folder.exists());

    drop(checks.open_check_folder(project.id, "main").await.unwrap());
    assert!(folder.join("file.txt").exists());
    remove_project(
        &state,
        RemoveProject {
            project_id: project.id,
        },
    )
    .await
    .unwrap();
    assert!(!folder.exists());
}
