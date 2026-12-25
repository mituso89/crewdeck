use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crewdeck_git::Git;
use serde::Deserialize;

use crate::pr::{CheckResult, CheckState, MergeState, Mergeable, PullRequest, PullRequestState};
use crate::{Error, Result, process};
use process::argv;

const PR_FIELDS: &str = "number,url,title,state,isDraft,mergeable,mergeStateStatus,headRefName,headRefOid,baseRefName,isCrossRepository,statusCheckRollup";

const MERGE_SNAPSHOT_QUERY: &str = "query($url: URI!) { resource(url: $url) { ... on PullRequest { state headRefOid isInMergeQueue autoMergeRequest { enabledAt } } } }";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergeSnapshot {
    pub(crate) state: PullRequestState,
    pub(crate) head: String,
    pub(crate) queued: bool,
}

impl MergeSnapshot {
    pub(crate) fn dropped(&self) -> bool {
        self.state == PullRequestState::Open && !self.queued
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Gh {
    worktrees_dir: PathBuf,
    search_path: Option<OsString>,
}

impl Gh {
    pub(crate) fn new(worktrees_dir: PathBuf, search_path: Option<OsString>) -> Self {
        Self {
            worktrees_dir,
            search_path,
        }
    }

    pub(crate) async fn list_open(
        &self,
        dir: &Path,
        branch: &str,
        base: &str,
    ) -> Result<Vec<PullRequest>> {
        let output = self
            .execute(
                dir,
                argv![
                    "pr",
                    "list",
                    "--head",
                    branch.to_owned(),
                    "--base",
                    base.to_owned(),
                    "--state",
                    "open",
                    "--json",
                    PR_FIELDS,
                ],
            )
            .await?;
        let raw: Vec<RawPullRequest> = serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("pull request list JSON: {error}")))?;
        raw.into_iter().map(PullRequest::try_from_raw).collect()
    }

    pub(crate) async fn create(
        &self,
        dir: &Path,
        base: &str,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String> {
        let output = self
            .execute(
                dir,
                argv![
                    "pr",
                    "create",
                    "--base",
                    base.to_owned(),
                    "--head",
                    branch.to_owned(),
                    "--title",
                    title.to_owned(),
                    "--body",
                    body.to_owned(),
                ],
            )
            .await?;
        let url = process::stdout_line(&output)?;
        if url.trim().is_empty() {
            return Err(Error::MalformedOutput(
                "gh pr create succeeded without printing a URL".to_owned(),
            ));
        }
        Ok(url)
    }

    pub(crate) async fn view(&self, dir: &Path, pr: &str) -> Result<PullRequest> {
        let output = self
            .execute(dir, argv!["pr", "view", pr.to_owned(), "--json", PR_FIELDS])
            .await?;
        let raw: RawPullRequest = serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("pull request JSON: {error}")))?;
        PullRequest::try_from_raw(raw)
    }

    pub(crate) async fn merge(&self, dir: &Path, pr: &str, head: &str) -> Result<()> {
        self.execute(
            dir,
            argv![
                "pr",
                "merge",
                pr.to_owned(),
                "--squash",
                "--match-head-commit",
                head.to_owned(),
            ],
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn merge_snapshot(&self, dir: &Path, pr: &str) -> Result<MergeSnapshot> {
        let output = self
            .execute(
                dir,
                argv![
                    "api",
                    "graphql",
                    "--hostname",
                    url_host(pr)?.to_owned(),
                    "-f",
                    format!("query={MERGE_SNAPSHOT_QUERY}"),
                    "-f",
                    format!("url={pr}"),
                ],
            )
            .await?;
        let raw: RawMergeSnapshot = serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("merge queue JSON: {error}")))?;
        let Some(resource) = raw.data.resource else {
            return Err(Error::MalformedOutput(format!(
                "merge queue lookup found no pull request at {pr}"
            )));
        };
        Ok(MergeSnapshot {
            state: PullRequestState::parse(&resource.state),
            head: resource.head_ref_oid,
            queued: resource.is_in_merge_queue || resource.auto_merge_request.is_some(),
        })
    }

    async fn execute(&self, dir: &Path, args: Vec<OsString>) -> Result<process::Executed> {
        let command = process::display_command("gh", &args);
        let environment = Git::new(dir, self.worktrees_dir.clone())
            .project_environment()
            .await?;
        let output = process::execute(dir, &args, self.search_path.as_deref(), environment)
            .await
            .map_err(|source| {
                if source.kind() == std::io::ErrorKind::NotFound {
                    Error::GhMissing { command, source }
                } else {
                    Error::Process { command, source }
                }
            })?;
        if output.status.success() {
            return Ok(output);
        }
        let stderr = output.stderr.clone();
        let lower = stderr.to_ascii_lowercase();
        if lower.contains("not logged")
            || lower.contains("authentication")
            || lower.contains("bad credentials")
            || lower.contains("no oauth token")
            || lower.contains("gh auth login")
            || lower.contains("401")
        {
            return Err(Error::NotSignedIn { stderr });
        }
        if lower.contains("no git remotes") || lower.contains("no git remote") {
            return Err(Error::NoRemote {
                remote: "origin".to_owned(),
                stderr,
            });
        }
        Err(Error::Gh {
            command: output.command,
            status: output.status.to_string(),
            stderr,
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPullRequest {
    number: u64,
    url: String,
    title: String,
    state: String,
    is_draft: bool,
    mergeable: String,
    merge_state_status: String,
    head_ref_name: String,
    head_ref_oid: String,
    base_ref_name: String,
    is_cross_repository: bool,
    status_check_rollup: Option<Vec<RawCheck>>,
}

#[derive(Debug, Deserialize)]
struct RawMergeSnapshot {
    data: RawMergeSnapshotData,
}

#[derive(Debug, Deserialize)]
struct RawMergeSnapshotData {
    resource: Option<RawMergeSnapshotResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawMergeSnapshotResource {
    state: String,
    head_ref_oid: String,
    is_in_merge_queue: bool,
    auto_merge_request: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawCheck {
    #[serde(rename = "__typename")]
    typename: Option<String>,
    name: Option<String>,
    context: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    #[serde(rename = "detailsUrl")]
    details_url: Option<String>,
    #[serde(rename = "targetUrl")]
    target_url: Option<String>,
}

impl PullRequest {
    fn try_from_raw(raw: RawPullRequest) -> Result<Self> {
        if raw.number == 0 {
            return Err(Error::MalformedOutput(
                "pull request number was zero".to_owned(),
            ));
        }
        if raw.url.trim().is_empty() || raw.head_ref_oid.trim().is_empty() {
            return Err(Error::MalformedOutput(
                "pull request URL or head was empty".to_owned(),
            ));
        }
        if !raw.url.starts_with("https://") && !raw.url.starts_with("http://") {
            return Err(Error::MalformedOutput(format!(
                "pull request URL `{}` is not HTTP or HTTPS",
                raw.url
            )));
        }
        let checks = raw.status_check_rollup.map_or_else(
            || vec![missing_checks()],
            |raw_checks| raw_checks.into_iter().map(check_result).collect(),
        );
        Ok(Self {
            number: raw.number,
            url: raw.url,
            title: raw.title,
            state: PullRequestState::parse(&raw.state),
            draft: raw.is_draft,
            mergeable: Mergeable::parse(&raw.mergeable),
            merge_state: MergeState::parse(&raw.merge_state_status),
            head: raw.head_ref_oid,
            branch: raw.head_ref_name,
            base: raw.base_ref_name,
            cross_repository: raw.is_cross_repository,
            checks,
        })
    }
}

fn url_host(url: &str) -> Result<&str> {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|rest| rest.split('/').next())
        .filter(|host| !host.is_empty())
        .ok_or_else(|| Error::MalformedOutput(format!("pull request URL `{url}` has no host")))
}

fn missing_checks() -> CheckResult {
    CheckResult {
        name: "check rollup".to_owned(),
        state: CheckState::Unknown,
        url: None,
    }
}

fn check_result(raw: RawCheck) -> CheckResult {
    let name = raw
        .name
        .or(raw.context)
        .unwrap_or_else(|| "unknown check".to_owned());
    let url = raw.details_url.or(raw.target_url);
    let state = if raw.typename.as_deref() == Some("StatusContext")
        || (raw.status.is_none() && raw.state.is_some())
    {
        match raw.state.as_deref().map(str::to_ascii_uppercase).as_deref() {
            Some("SUCCESS") => CheckState::Passed,
            Some("FAILURE" | "ERROR") => CheckState::Failed,
            Some("PENDING" | "EXPECTED") => CheckState::Pending,
            _ => CheckState::Unknown,
        }
    } else {
        match raw
            .status
            .as_deref()
            .map(str::to_ascii_uppercase)
            .as_deref()
        {
            Some("COMPLETED") => match raw
                .conclusion
                .as_deref()
                .map(str::to_ascii_uppercase)
                .as_deref()
            {
                Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => CheckState::Passed,
                Some(
                    "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
                    | "STALE",
                ) => CheckState::Failed,
                _ => CheckState::Unknown,
            },
            Some("QUEUED" | "IN_PROGRESS" | "REQUESTED" | "WAITING" | "PENDING") => {
                CheckState::Pending
            }
            _ => CheckState::Unknown,
        }
    };
    CheckResult { name, state, url }
}
