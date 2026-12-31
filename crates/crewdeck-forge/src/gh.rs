use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crewdeck_git::Git;
use crewdeck_types::{PULL_REQUEST_CLOSED_REASON, PULL_REQUEST_MERGED_REASON, RepoVisibility};
use serde::Deserialize;

use crate::host::{
    BranchRule, CodeHost, HostCall, HostWords, MergeReply, NewPullRequest, TemplatePlace,
};
use crate::pr::{
    CheckResult, CheckState, MergeAnswer, MergeReadiness, PullRequest, PullRequestState,
    ReviewDecision,
};
use crate::{Error, Result, process};
use process::argv;

const PR_FIELDS: &str = "number,url,title,state,isDraft,mergeable,mergeStateStatus,headRefName,headRefOid,baseRefName,isCrossRepository,statusCheckRollup";

const GIST_HOST: &str = "github.com";

const RULES_QUERY: &str = "query($url: URI!) { resource(url: $url) { ... on PullRequest { isInMergeQueue isMergeQueueEnabled autoMergeRequest { enabledAt } reviewDecision baseRepository { viewerPermission squashMergeAllowed } } } }";

const BRANCH_RULE_QUERY: &str = "query($url: URI!) { resource(url: $url) { ... on PullRequest { baseRef { branchProtectionRule { requiresStatusChecks requiresStrictStatusChecks } refUpdateRule { requiredStatusCheckContexts } rules(first: 100) { nodes { parameters { ... on RequiredStatusChecksParameters { strictRequiredStatusChecksPolicy } } } } } } } }";

impl HostWords {
    pub const GITHUB: Self = Self {
        host: "GitHub",
        request: "pull request",
        request_title: "Pull request",
        number_mark: '#',
        closed_reason: PULL_REQUEST_CLOSED_REASON,
        merged_reason: PULL_REQUEST_MERGED_REASON,
    };
}

#[derive(Debug, Clone)]
pub(crate) struct Gh {
    worktrees_dir: PathBuf,
    pub(crate) search_path: Option<OsString>,
    pub(crate) timeout: Duration,
}

impl CodeHost for Gh {
    fn words(&self) -> HostWords {
        HostWords::GITHUB
    }

    fn merges_in_background(&self) -> bool {
        false
    }

    fn reports_behind(&self) -> bool {
        true
    }

    fn find<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        branch: &'a str,
        base: Option<&'a str>,
    ) -> HostCall<'a, Result<Option<String>>> {
        Box::pin(async move {
            Ok(self
                .list_open(dir, repo, branch, base)
                .await?
                .into_iter()
                .find(|pr| !pr.is_cross_repository)
                .map(|pr| pr.url))
        })
    }

    fn create<'a>(
        &'a self,
        dir: &'a Path,
        repo: &'a str,
        new: NewPullRequest<'a>,
    ) -> HostCall<'a, Result<String>> {
        Box::pin(self.create_pull_request(dir, repo, new))
    }

    fn read<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<PullRequest>> {
        Box::pin(self.view(dir, url))
    }

    fn merge<'a>(&'a self, dir: &'a Path, url: &'a str, head: &'a str) -> HostCall<'a, MergeReply> {
        Box::pin(async move {
            match self.squash(dir, url, head).await {
                Ok(()) => MergeReply::Accepted,
                Err(error) if error.proves_merge_was_not_applied() => MergeReply::Refused(error),
                Err(_) => MergeReply::Unclear,
            }
        })
    }

    fn mark_ready<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            self.execute(dir, argv!["pr", "ready", url.to_owned()])
                .await
                .map(drop)
        })
    }

    fn close<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<()>> {
        Box::pin(async move {
            self.execute(dir, argv!["pr", "close", url.to_owned()])
                .await
                .map(drop)
        })
    }

    fn template(&self) -> TemplatePlace {
        TemplatePlace {
            paths: &[
                ".github/pull_request_template.md",
                "pull_request_template.md",
                "docs/pull_request_template.md",
            ],
            most_bytes: 50_000,
        }
    }

    fn branch_rule<'a>(&'a self, dir: &'a Path, url: &'a str) -> HostCall<'a, Result<BranchRule>> {
        Box::pin(async move {
            let raw: RawBranchRules = self.ask(dir, BRANCH_RULE_QUERY, url).await?;
            Ok(raw
                .data
                .resource
                .and_then(|found| found.base_ref)
                .map_or(BranchRule::Unknown, |target| target.branch_rule()))
        })
    }
}

impl Gh {
    pub(crate) fn new(worktrees_dir: PathBuf) -> Self {
        Self {
            worktrees_dir,
            search_path: None,
            timeout: process::COMMAND_TIMEOUT,
        }
    }

    async fn list_open(
        &self,
        dir: &Path,
        repo: &str,
        branch: &str,
        base: Option<&str>,
    ) -> Result<Vec<OpenPullRequest>> {
        let mut args = argv![
            "pr",
            "list",
            "--repo",
            host_repo(repo),
            "--head",
            branch.to_owned(),
            "--state",
            "open",
            "--json",
            "url,isCrossRepository",
        ];
        if let Some(base) = base {
            args.extend(argv!["--base", base.to_owned()]);
        }
        let output = self.execute(dir, args).await?;
        serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("pull request list JSON: {error}")))
    }

    async fn create_pull_request(
        &self,
        dir: &Path,
        repo: &str,
        new: NewPullRequest<'_>,
    ) -> Result<String> {
        let mut args = argv![
            "pr",
            "create",
            "--repo",
            host_repo(repo),
            "--base",
            new.base.to_owned(),
            "--head",
            new.branch.to_owned(),
            "--title",
            new.title.to_owned(),
            "--body",
            new.body.to_owned(),
        ];
        if new.draft {
            args.push("--draft".into());
        }
        if let Some(label) = new.label {
            args.extend(argv!["--label", label.to_owned()]);
        }
        if let Some(assignee) = new.assignee {
            args.extend(argv!["--assignee", assignee.to_owned()]);
        }
        let output = self.execute(dir, args).await?;
        let url = process::stdout_line(&output)?;
        if url.trim().is_empty() {
            return Err(Error::MalformedOutput(
                "gh pr create succeeded without printing a URL".to_owned(),
            ));
        }
        Ok(url)
    }

    async fn view(&self, dir: &Path, pr: &str) -> Result<PullRequest> {
        let output = self
            .execute(dir, argv!["pr", "view", pr.to_owned(), "--json", PR_FIELDS])
            .await?;
        let raw: RawPullRequest = serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("pull request JSON: {error}")))?;
        let rules = self.rules(dir, &raw.url).await?;
        PullRequest::try_from_raw(raw, &rules)
    }

    async fn squash(&self, dir: &Path, pr: &str, head: &str) -> Result<()> {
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

    pub(crate) async fn repository(&self, dir: &Path, repo: &str) -> Result<Repository> {
        let output = self
            .execute(
                dir,
                argv![
                    "repo",
                    "view",
                    host_repo(repo),
                    "--json",
                    "visibility,viewerPermission",
                ],
            )
            .await?;
        let raw: RawRepository = serde_json::from_slice(&output.stdout)
            .map_err(|error| Error::MalformedOutput(format!("repository JSON: {error}")))?;
        Ok(Repository {
            visibility: match raw.visibility.to_ascii_uppercase().as_str() {
                "PUBLIC" => RepoVisibility::Public,
                "PRIVATE" => RepoVisibility::Private,
                "INTERNAL" => RepoVisibility::Internal,
                _ => RepoVisibility::Unknown,
            },
            read_only: matches!(raw.viewer_permission.as_deref(), Some("READ" | "TRIAGE")),
        })
    }

    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        dir: &Path,
        query: &str,
        pr: &str,
    ) -> Result<T> {
        let output = self
            .execute(
                dir,
                argv![
                    "api",
                    "graphql",
                    "--hostname",
                    url_host(pr)?.to_owned(),
                    "-f",
                    format!("query={query}"),
                    "-f",
                    format!("url={pr}"),
                ],
            )
            .await?;
        parse(&output, "merge rules")
    }

    async fn rules(&self, dir: &Path, pr: &str) -> Result<MergeRules> {
        let raw: RawRules = self.ask(dir, RULES_QUERY, pr).await?;
        let resource = raw.data.resource.ok_or_else(|| {
            Error::MalformedOutput(format!("GitHub found no pull request at {pr}"))
        })?;
        let repository = resource.base_repository.ok_or_else(|| {
            Error::MalformedOutput(format!("GitHub reported no repository for {pr}"))
        })?;
        Ok(MergeRules {
            queued: resource.is_in_merge_queue,
            auto_merge: resource.auto_merge_request.is_some(),
            merge_queue: resource.is_merge_queue_enabled,
            can_write: matches!(
                repository.viewer_permission.as_deref(),
                Some("ADMIN" | "MAINTAIN" | "WRITE")
            ),
            squash_allowed: repository.squash_merge_allowed,
            review: match resource.review_decision.as_deref() {
                None | Some("APPROVED" | "") => ReviewDecision::Settled,
                Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
                Some(_) => ReviewDecision::Required,
            },
        })
    }

    pub(crate) async fn account(&self) -> Result<String> {
        let output = self
            .account_api("user", argv!["--hostname", GIST_HOST], None)
            .await?;
        let user: RawUser = parse(&output, "account")?;
        if user.login.is_empty() {
            return Err(Error::MalformedOutput(
                "GitHub reported an account without a name".to_owned(),
            ));
        }
        Ok(user.login)
    }

    pub(crate) async fn create_gist(
        &self,
        description: &str,
        file_name: &str,
        text: &str,
    ) -> Result<Gist> {
        let body = serde_json::json!({
            "description": description,
            "public": false,
            "files": { file_name: { "content": text } },
        });
        let output = self
            .account_api(
                "gists",
                argv!["--hostname", GIST_HOST, "--method", "POST", "--input", "-"],
                Some(body.to_string().into_bytes()),
            )
            .await?;
        parse(&output, "gist")
    }

    pub(crate) async fn find_gist(&self, description: &str) -> Result<Option<Gist>> {
        for page in 1_u32.. {
            let output = self
                .account_api(
                    &format!("gists?per_page=100&page={page}"),
                    argv!["--hostname", GIST_HOST, "--method", "GET"],
                    None,
                )
                .await?;
            let gists: Vec<Gist> = parse(&output, "gist list")?;
            if gists.is_empty() {
                break;
            }
            let found = gists
                .into_iter()
                .find(|gist| gist.description.as_deref() == Some(description));
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
    }

    pub(crate) async fn delete_gist(&self, id: &str) -> Result<()> {
        let path = format!("gists/{id}");
        let deleted = self
            .account_api(
                &path,
                argv!["--hostname", GIST_HOST, "--method", "DELETE"],
                None,
            )
            .await;
        match deleted {
            Err(error) if error.is_not_found() => {
                let read = argv!["--hostname", GIST_HOST, "--method", "GET"];
                match self.account_api(&path, read, None).await {
                    Err(read) if read.is_not_found() => Ok(()),
                    _ => Err(error),
                }
            }
            deleted => deleted.map(|_| ()),
        }
    }

    async fn account_api(
        &self,
        path: &str,
        options: Vec<OsString>,
        input: Option<Vec<u8>>,
    ) -> Result<process::Executed> {
        let mut args = argv!["api", path];
        args.extend(options);
        self.run(&std::env::temp_dir(), args, Vec::new(), input)
            .await
    }

    async fn execute(&self, dir: &Path, args: Vec<OsString>) -> Result<process::Executed> {
        let environment = Git::new(dir, self.worktrees_dir.clone())
            .project_environment()
            .await
            .map_err(|source| Error::GhNotStarted { source })?;
        self.run(dir, args, environment, None).await
    }

    async fn run(
        &self,
        dir: &Path,
        args: Vec<OsString>,
        environment: Vec<(String, OsString)>,
        input: Option<Vec<u8>>,
    ) -> Result<process::Executed> {
        let search_path = self.search_path.as_deref();
        let output = process::execute(dir, &args, search_path, self.timeout, environment, input)
            .await
            .map_err(|source| match source.kind() {
                std::io::ErrorKind::NotFound => Error::GhMissing { source },
                std::io::ErrorKind::TimedOut => Error::TimedOut {
                    host: HostWords::GITHUB.host,
                },
                _ => Error::Process { source },
            })?;
        if output.status.success() {
            return Ok(output);
        }
        let action = args
            .iter()
            .take(2)
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ");
        Err(Error::from_gh(&action, &output.stderr))
    }
}

fn parse<T: serde::de::DeserializeOwned>(output: &process::Executed, what: &str) -> Result<T> {
    serde_json::from_slice(&output.stdout)
        .map_err(|error| Error::MalformedOutput(format!("{what} JSON: {error}")))
}

fn host_repo(repo: &str) -> String {
    format!("github.com/{repo}")
}

#[derive(Debug, Deserialize)]
struct RawUser {
    login: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Gist {
    pub(crate) id: String,
    pub(crate) html_url: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenPullRequest {
    url: String,
    is_cross_repository: bool,
}

#[derive(Debug)]
struct MergeRules {
    queued: bool,
    auto_merge: bool,
    merge_queue: bool,
    can_write: bool,
    squash_allowed: bool,
    review: ReviewDecision,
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

pub(crate) struct Repository {
    pub(crate) visibility: RepoVisibility,
    pub(crate) read_only: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRepository {
    visibility: String,
    viewer_permission: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawRules {
    data: RawRulesData,
}

#[derive(Debug, Deserialize)]
struct RawRulesData {
    resource: Option<RawRulesResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRulesResource {
    is_in_merge_queue: bool,
    is_merge_queue_enabled: bool,
    auto_merge_request: Option<serde_json::Value>,
    review_decision: Option<String>,
    base_repository: Option<RawRulesRepository>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRulesRepository {
    viewer_permission: Option<String>,
    squash_merge_allowed: bool,
}

#[derive(Debug, Deserialize)]
struct RawBranchRules {
    data: RawBranchRulesData,
}

#[derive(Debug, Deserialize)]
struct RawBranchRulesData {
    resource: Option<RawBranchRulesResource>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawBranchRulesResource {
    base_ref: Option<RawTarget>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTarget {
    branch_protection_rule: Option<RawProtection>,
    ref_update_rule: Option<RawUpdateRule>,
    rules: Option<RawRuleList>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawProtection {
    requires_status_checks: bool,
    requires_strict_status_checks: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawUpdateRule {
    required_status_check_contexts: Option<Vec<Option<String>>>,
}

#[derive(Debug, Deserialize)]
struct RawRuleList {
    nodes: Vec<RawRule>,
}

#[derive(Debug, Deserialize)]
struct RawRule {
    parameters: Option<RawRuleParameters>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRuleParameters {
    strict_required_status_checks_policy: Option<bool>,
}

impl RawTarget {
    fn branch_rule(self) -> BranchRule {
        let Some(rules) = self.rules else {
            return BranchRule::Unknown;
        };
        let strict_ruleset = rules
            .nodes
            .into_iter()
            .filter_map(|rule| rule.parameters)
            .any(|rule| rule.strict_required_status_checks_policy == Some(true));
        let hides_protection = self
            .ref_update_rule
            .and_then(|rule| rule.required_status_check_contexts)
            .is_some_and(|checks| !checks.is_empty());
        match self.branch_protection_rule {
            _ if strict_ruleset => BranchRule::MustBeCurrent,
            Some(rule) if rule.requires_status_checks && rule.requires_strict_status_checks => {
                BranchRule::MustBeCurrent
            }
            None if hides_protection => BranchRule::Hidden,
            _ => BranchRule::MayBeBehind,
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawCheck {
    #[serde(rename = "__typename")]
    typename: Option<String>,
    name: Option<String>,
    context: Option<String>,
    #[serde(rename = "workflowName")]
    workflow_name: Option<String>,
    #[serde(rename = "startedAt")]
    started_at: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    #[serde(rename = "detailsUrl")]
    details_url: Option<String>,
    #[serde(rename = "targetUrl")]
    target_url: Option<String>,
}

impl PullRequest {
    fn try_from_raw(raw: RawPullRequest, rules: &MergeRules) -> Result<Self> {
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
            |raw_checks| {
                without_replaced_runs(raw_checks)
                    .into_iter()
                    .map(check_result)
                    .collect()
            },
        );
        Ok(Self {
            number: raw.number,
            url: raw.url,
            title: raw.title,
            state: pull_request_state(&raw.state),
            head: raw.head_ref_oid,
            branch: raw.head_ref_name,
            base: raw.base_ref_name,
            cross_repository: raw.is_cross_repository,
            merge_failed: false,
            checks,
            readiness: MergeReadiness {
                draft: raw.is_draft,
                merges_by_itself: rules.queued || rules.auto_merge,
                needs_queue: rules.merge_queue,
                conflicts: raw.mergeable.eq_ignore_ascii_case("CONFLICTING")
                    || raw.merge_state_status.eq_ignore_ascii_case("DIRTY"),
                may_merge: rules.can_write,
                squash_allowed: rules.squash_allowed,
                review: rules.review,
                answer: merge_answer(&raw.mergeable, &raw.merge_state_status),
            },
            words: HostWords::GITHUB,
        })
    }
}

fn pull_request_state(value: &str) -> PullRequestState {
    match value.to_ascii_uppercase().as_str() {
        "OPEN" => PullRequestState::Open,
        "CLOSED" => PullRequestState::Closed,
        "MERGED" => PullRequestState::Merged,
        _ => PullRequestState::Other(value.to_owned()),
    }
}

fn merge_answer(mergeable: &str, merge_state: &str) -> MergeAnswer {
    match (
        mergeable.to_ascii_uppercase().as_str(),
        merge_state.to_ascii_uppercase().as_str(),
    ) {
        ("UNKNOWN", _) | (_, "UNKNOWN") => MergeAnswer::Undecided,
        ("MERGEABLE", "CLEAN") => MergeAnswer::Ready,
        (_, "BEHIND") => MergeAnswer::Behind,
        (_, "BLOCKED") => MergeAnswer::Blocked,
        (_, known @ ("CLEAN" | "DIRTY" | "DRAFT" | "HAS_HOOKS" | "UNSTABLE")) => {
            MergeAnswer::Other(known.to_ascii_lowercase().replace('_', " "))
        }
        _ => MergeAnswer::Other(merge_state.to_owned()),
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

impl RawCheck {
    fn started(&self) -> Option<&str> {
        self.started_at
            .as_deref()
            .filter(|at| !at.is_empty() && !at.starts_with("0001-"))
    }

    fn is_same_check(&self, other: &Self) -> bool {
        self.typename == other.typename
            && self.name == other.name
            && self.context == other.context
            && self.workflow_name == other.workflow_name
    }

    fn is_replaced_by(&self, other: &Self) -> bool {
        self.conclusion
            .as_deref()
            .is_some_and(|conclusion| conclusion.eq_ignore_ascii_case("CANCELLED"))
            && self.is_same_check(other)
            && self
                .started()
                .zip(other.started())
                .is_some_and(|(own, newer)| own < newer)
    }
}

fn without_replaced_runs(checks: Vec<RawCheck>) -> Vec<RawCheck> {
    let stays = checks
        .iter()
        .map(|check| !checks.iter().any(|other| check.is_replaced_by(other)))
        .collect::<Vec<_>>();
    checks
        .into_iter()
        .zip(stays)
        .filter_map(|(check, stays)| stays.then_some(check))
        .collect()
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

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn a_branch_may_be_behind_only_when_no_rule_forbids_or_hides_it() {
        let rules =
            |strict: Value| json!({"nodes": [{"parameters": null}, {"parameters": {}}, strict]});
        let none = || rules(json!({"parameters": {"strictRequiredStatusChecksPolicy": false}}));
        let protection = |checks: bool, strict: bool| json!({"requiresStatusChecks": checks, "requiresStrictStatusChecks": strict});
        let needs = |checks: Value| json!({"requiredStatusCheckContexts": checks});
        for (rule, update, rules, expected) in [
            (Value::Null, Value::Null, none(), BranchRule::MayBeBehind),
            (
                Value::Null,
                Value::Null,
                rules(json!({"parameters": {"strictRequiredStatusChecksPolicy": true}})),
                BranchRule::MustBeCurrent,
            ),
            (
                protection(true, true),
                needs(json!(["test"])),
                none(),
                BranchRule::MustBeCurrent,
            ),
            (
                protection(true, false),
                needs(json!(["test"])),
                none(),
                BranchRule::MayBeBehind,
            ),
            (
                protection(false, true),
                needs(json!([])),
                none(),
                BranchRule::MayBeBehind,
            ),
            (
                Value::Null,
                needs(json!(["test"])),
                none(),
                BranchRule::Hidden,
            ),
            (
                Value::Null,
                needs(json!([])),
                none(),
                BranchRule::MayBeBehind,
            ),
            (Value::Null, Value::Null, Value::Null, BranchRule::Unknown),
        ] {
            let answer = json!({
                "branchProtectionRule": rule,
                "refUpdateRule": update,
                "rules": rules,
            });
            let target: RawTarget = serde_json::from_value(answer.clone()).unwrap();
            assert_eq!(target.branch_rule(), expected, "{answer}");
        }
    }

    #[test]
    fn only_a_clean_and_mergeable_pull_request_is_ready() {
        let other = |state: &str| MergeAnswer::Other(state.to_owned());
        for (mergeable, merge_state, expected) in [
            ("MERGEABLE", "CLEAN", MergeAnswer::Ready),
            ("mergeable", "clean", MergeAnswer::Ready),
            ("MERGEABLE", "UNKNOWN", MergeAnswer::Undecided),
            ("UNKNOWN", "CLEAN", MergeAnswer::Undecided),
            ("MERGEABLE", "BEHIND", MergeAnswer::Behind),
            ("MERGEABLE", "BLOCKED", MergeAnswer::Blocked),
            ("MERGEABLE", "DRAFT", other("draft")),
            ("MERGEABLE", "HAS_HOOKS", other("has hooks")),
            ("MERGEABLE", "UNSTABLE", other("unstable")),
            ("MERGEABLE", "New_State", other("New_State")),
            ("NEW_VALUE", "CLEAN", other("clean")),
            ("", "", other("")),
        ] {
            assert_eq!(
                merge_answer(mergeable, merge_state),
                expected,
                "{mergeable} {merge_state}"
            );
        }
    }
}
