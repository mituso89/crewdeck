use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crewdeck_acp::{
    GitHubTokens, PermissionDecision, PermissionHandler, PermissionOptionKind, PermissionRequest,
    ToolKind,
};
use crewdeck_mcp::ShellFolders;
use crewdeck_store::Store;
use crewdeck_types::{
    AgentKind, AgentSessionId, CardId, CardShape, DecisionOption, check_rememberable,
};

use crate::read_scope::{Access, ReadScope, canonicalize_lenient, is_network_path};
use crate::ssh_commands::{SshUse, ssh_use};

pub(crate) const PERMISSION_WITHDRAWN: &str = "the permission request was withdrawn";
pub(crate) const PERMISSION_ENDED_AT_STOP: &str =
    "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this";
pub(crate) const PERMISSION_ENDED_WITH_CREWMATE: &str = "This request ended when the crewmate stopped; the crewmate will ask again if it still needs this";

const AZURE_DEVOPS_SIGN_IN_REFUSED: &str = "crewdeck refused your command because it would print this computer's Azure DevOps sign-in. This project finishes with a pull request: crewdeck pushes the task branch and opens the pull request itself, and only the user can merge it. You do not need the sign-in, so do not try to read it another way. Commit your work and go on with the task.";
const GITLAB_SIGN_IN_REFUSED: &str = "crewdeck refused your command because it would print this computer's GitLab sign-in. This project finishes with a merge request: crewdeck pushes the task branch and opens the merge request itself, and only the user can merge it. You do not need the sign-in, so do not try to read it another way. Commit your work and go on with the task.";
const GITHUB_SIGN_IN_REFUSED: &str = "crewdeck refused your command because it would print this computer's GitHub sign-in. This project finishes with a pull request: crewdeck pushes the task branch and opens the pull request itself, and only the user can merge it. You do not need the sign-in, so do not try to read it another way. Commit your work and go on with the task.";
const AZURE_DEVOPS_RESOURCE: &str = "499b84ac-1321-427f-aa17-267ca6975798";
const KEY_STORE_REFUSED: &str = "crewdeck refused your command because it would read this computer's key store. crewdeck keeps the user's service keys there and never gives them to a crewmate, so do not try to read them another way. Go on with the task without them, and say so in your report if the task cannot be finished without a key.";
const CREWDECK_THERE_REFUSED: &str = "crewdeck refused your command because it would run crewdeck on another computer through SSH. Only the user gives orders to crewdeck there, so do not try to run it another way. Go on with the task without it, and say so in your report if the task cannot be finished without it.";
const REACHES_ANOTHER_COMPUTER: &str = "This command reaches another computer with your SSH sign-in. If you allow it, it can control that computer as you.";

pub(crate) struct ReviewerPermissions {
    report_status_rule: String,
    checkout: PathBuf,
    workspace: PathBuf,
    diff: PathBuf,
}

impl ReviewerPermissions {
    pub(crate) fn new(own_server: &str, checkout: &Path, workspace: &Path, diff: &Path) -> Self {
        let report_status_rule = format!("mcp__{own_server}__report_status");
        let checkout = checkout
            .canonicalize()
            .unwrap_or_else(|_| checkout.to_path_buf());
        let workspace = workspace
            .canonicalize()
            .unwrap_or_else(|_| workspace.to_path_buf());
        let diff = diff.canonicalize().unwrap_or_else(|_| diff.to_path_buf());
        Self {
            report_status_rule,
            checkout,
            workspace,
            diff,
        }
    }

    fn decide_inner(&self, request: &PermissionRequest) -> PermissionDecision {
        let offered_allow = request
            .options
            .iter()
            .any(|option| option.kind == PermissionOptionKind::AllowOnce);
        if !offered_allow {
            return PermissionDecision::RejectOnce;
        }
        if matches!(
            request.rule.as_deref(),
            Some("web_search" | "webfetch" | "fetch")
        ) {
            return PermissionDecision::RejectOnce;
        }
        let own_tool = request.rule.as_deref() == Some(self.report_status_rule.as_str());
        let read_tool = request
            .tool_call
            .as_ref()
            .is_some_and(|call| match call.kind {
                ToolKind::Think => true,
                ToolKind::Read | ToolKind::Search => self.call_targets_confined(call),
                _ => false,
            });
        if own_tool || read_tool {
            PermissionDecision::AllowOnce
        } else {
            PermissionDecision::RejectOnce
        }
    }

    fn call_targets_confined(&self, call: &crewdeck_acp::ToolCallInfo) -> bool {
        explicit_target_paths(call, &["file_path", "path"])
            .is_some_and(|targets| self.locations_confined(&targets))
            && self.name_pattern_confined(call)
    }

    fn name_pattern_confined(&self, call: &crewdeck_acp::ToolCallInfo) -> bool {
        if search_content(call) != Some(false) {
            return true;
        }
        let Some(pattern) = raw_input_string(call, "pattern") else {
            return true;
        };
        let braces_hide_a_path = pattern
            .split_once('{')
            .is_some_and(|(_, rest)| rest.contains(['/', '\\']) || rest.contains(".."));
        !explicit_glob_root(pattern)
            && !braces_hide_a_path
            && !glob_prefix_contains_backslash(pattern)
            && !Path::new(pattern)
                .components()
                .any(|part| glob_component_can_match_parent(&part.as_os_str().to_string_lossy()))
    }

    fn locations_confined(&self, locations: &[PathBuf]) -> bool {
        locations
            .iter()
            .all(|location| confined_path(&self.workspace, &self.checkout, &self.diff, location))
    }
}

impl PermissionHandler for ReviewerPermissions {
    fn decide<'a>(
        &'a self,
        request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = PermissionDecision> + Send + 'a>> {
        let decision = self.decide_inner(&request);
        Box::pin(async move { decision })
    }
}

fn confined_path(workspace: &Path, checkout: &Path, diff: &Path, path: &Path) -> bool {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        workspace.join(path)
    };
    if is_network_path(path) || is_network_path(&candidate) {
        return false;
    }
    if let Ok(candidate) = candidate.canonicalize() {
        return candidate.starts_with(checkout) || candidate == diff;
    }
    if candidate
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return false;
    }
    let Some(candidate) = canonicalize_lenient(&candidate) else {
        return false;
    };
    candidate.starts_with(checkout) || candidate == diff
}

pub(crate) struct BuilderPermissions {
    scope: ReadScope,
    cards: CardPermissions,
    agent: AgentKind,
    github_tokens: GitHubTokens,
    explained_sign_in: AtomicBool,
    explained_key_store: AtomicBool,
    explained_crewdeck_there: AtomicBool,
    shell_folders: Arc<ShellFolders>,
}

fn is_shell_tool(
    agent: AgentKind,
    call: &crewdeck_acp::ToolCallInfo,
    request: &PermissionRequest,
) -> bool {
    let name = call.name.as_deref();
    match agent {
        AgentKind::Claude => name == Some("Bash"),
        AgentKind::Devin => {
            matches!(name, None | Some("exec"))
                && request
                    .rule
                    .as_deref()
                    .is_some_and(|rule| rule == "exec" || rule.starts_with("Exec("))
        }
        AgentKind::Codex => false,
    }
}

fn plain_shell_field(
    key: &str,
    value: &serde_json::Value,
    in_worktree: &impl Fn(&Path) -> bool,
) -> bool {
    match key {
        "command" => value.is_string(),
        "description" => value.is_null() || value.is_string(),
        "timeout" => value.is_null() || value.is_number(),
        "run_in_background" => value.is_null() || value.as_bool() == Some(false),
        "workdir" | "cwd" => {
            value.is_null()
                || value
                    .as_str()
                    .is_some_and(|path| in_worktree(Path::new(path)))
        }
        _ => false,
    }
}

impl BuilderPermissions {
    pub(crate) fn new(
        scope: ReadScope,
        cards: CardPermissions,
        agent: AgentKind,
        github_tokens: GitHubTokens,
        shell_folders: Arc<ShellFolders>,
    ) -> Self {
        Self {
            scope,
            cards,
            agent,
            github_tokens,
            shell_folders,
            explained_sign_in: AtomicBool::new(false),
            explained_key_store: AtomicBool::new(false),
            explained_crewdeck_there: AtomicBool::new(false),
        }
    }

    async fn explain_refusal(&self, explained: &AtomicBool, reason: &str) {
        if explained.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Err(error) = self
            .cards
            .store
            .writer()
            .steer_session(self.cards.session_id, reason)
            .await
        {
            explained.store(false, Ordering::SeqCst);
            tracing::warn!(%error, session_id = %self.cards.session_id, "a refused command could not be explained to the crewmate");
        }
    }

    fn rememberable_command(
        &self,
        call: &crewdeck_acp::ToolCallInfo,
        request: &PermissionRequest,
        commands: &[String],
    ) -> Option<String> {
        let [command] = commands else {
            return None;
        };
        let reported = call.raw_input.as_ref()?.as_object()?;
        let exact = reported.get("command")?.as_str()? == command
            && request.command.as_ref().is_none_or(|meta| meta == command);
        let root = self.scope.classify(&self.scope.worktree);
        let in_worktree =
            |path: &Path| root.0 == Access::Inside && self.scope.classify(path) == root;
        let shell_in_worktree = self.agent != AgentKind::Claude
            || self
                .shell_folders
                .take(&call.tool_call_id)
                .is_some_and(|folder| in_worktree(&folder));
        let plain = reported
            .iter()
            .all(|(key, value)| plain_shell_field(key, value, &in_worktree));
        let located = call
            .locations
            .iter()
            .all(|path| self.scope.classify(path).0 == Access::Inside);
        (exact
            && shell_in_worktree
            && plain
            && located
            && self.cards.offered_allow(request)
            && is_shell_tool(self.agent, call, request)
            && check_rememberable(command).is_ok()
            && self.scope.command_stays_inside(command))
        .then(|| command.clone())
    }

    async fn scan_content(&self, classified: &[(Access, PathBuf)]) -> ContentSearchScan {
        let plan = content_scan_plan(classified);
        let mut result = ContentSearchScan {
            unproven: plan.unproven,
            ..ContentSearchScan::default()
        };
        for path in &plan.roots {
            if !path.is_dir() {
                continue;
            }
            if let Some(configured) = self.scope.configured_credential_within(path) {
                result.credential_files.push(configured);
            }
            if let Some(store) = self.scope.secret_store_within(path) {
                result.secret_stores.push(store);
            }
            match crewdeck_git::sensitive_files(path).await {
                Ok(scan) => {
                    result.unproven |= scan.truncated;
                    for file in scan.files {
                        if crewdeck_git::is_env_file_name(&file) {
                            result.env_files.push(file);
                        } else {
                            result.credential_files.push(file);
                        }
                    }
                }
                Err(_) => result.unproven = true,
            }
        }
        result
    }

    async fn decide_inner(&self, request: PermissionRequest) -> PermissionDecision {
        let Some(call) = request.tool_call.as_ref() else {
            return self.cards.decide_inner(request).await;
        };
        if call.kind == ToolKind::Execute {
            let workdirs = raw_input_paths(call, &["workdir", "cwd"]);
            let secret = call
                .locations
                .iter()
                .chain(workdirs.iter())
                .map(|path| self.scope.classify(path))
                .find(|(access, _)| *access == Access::Secret)
                .map(|(_, path)| path);
            let commands = shell_commands(&request);
            if self.github_tokens == GitHubTokens::Withheld
                && let Some(refusal) = commands
                    .iter()
                    .find_map(|command| code_host_sign_in_refusal(command))
            {
                tracing::info!(session_id = %self.cards.session_id, "builder shell command for the code host sign-in rejected");
                self.explain_refusal(&self.explained_sign_in, refusal).await;
                return PermissionDecision::RejectOnce;
            }
            if commands.iter().any(|command| reads_key_store(command)) {
                tracing::info!(session_id = %self.cards.session_id, "builder shell command for the key store rejected");
                self.explain_refusal(&self.explained_key_store, KEY_STORE_REFUSED)
                    .await;
                return PermissionDecision::RejectOnce;
            }
            let ssh = commands.iter().filter_map(|command| ssh_use(command)).max();
            if ssh == Some(SshUse::RunsCrewdeckThere) {
                tracing::info!(session_id = %self.cards.session_id, "builder shell command for crewdeck on another computer rejected");
                self.explain_refusal(&self.explained_crewdeck_there, CREWDECK_THERE_REFUSED)
                    .await;
                return PermissionDecision::RejectOnce;
            }
            let secret = secret.or_else(|| {
                commands.iter().find_map(|command| {
                    if workdirs.is_empty() {
                        return self.scope.secret_path_in_command(command, None);
                    }
                    workdirs.iter().find_map(|workdir| {
                        self.scope.secret_path_in_command(command, Some(workdir))
                    })
                })
            });
            if let Some(path) = secret {
                tracing::info!(session_id = %self.cards.session_id, path = %path.display(), "builder shell secret path rejected");
                return PermissionDecision::RejectOnce;
            }
            if ssh.is_some() {
                return self
                    .cards
                    .decide_inner_with_note(request, Some(REACHES_ANOTHER_COMPUTER))
                    .await;
            }
            if let Some(command) = self.rememberable_command(call, &request, &commands) {
                if self.cards.allow_remembered(&command).await {
                    return PermissionDecision::AllowOnce;
                }
                return self.cards.ask(request, None, Some(command)).await;
            }
            return self.cards.decide_inner(request).await;
        }
        let Some(targets) = permission_targets(call, &self.scope) else {
            return self.cards.decide_inner(request).await;
        };
        let classified = targets
            .paths()
            .iter()
            .map(|target| self.scope.classify(target))
            .collect::<Vec<_>>();
        let shown = classified
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>();
        let rewritten = rewritten_request(&request, &shown);
        if let Some((_, path)) = classified
            .iter()
            .find(|(access, _)| *access == Access::Secret)
        {
            tracing::info!(session_id = %self.cards.session_id, path = %path.display(), "builder secret read rejected");
            return PermissionDecision::RejectOnce;
        }
        let scan = match &targets {
            PermissionTargets::Search(search) if search.content => {
                let inside = classified
                    .iter()
                    .filter(|(access, _)| *access == Access::Inside)
                    .cloned()
                    .collect::<Vec<_>>();
                let scan = self.scan_content(&inside).await;
                if !scan.env_files.is_empty() {
                    let paths = scan
                        .env_files
                        .iter()
                        .map(|path| path.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(", ");
                    tracing::info!(session_id = %self.cards.session_id, paths = %paths, "builder content search rejected over env files");
                    return PermissionDecision::RejectOnce;
                }
                if !scan.secret_stores.is_empty() {
                    let paths = scan
                        .secret_stores
                        .iter()
                        .map(|path| path.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(", ");
                    tracing::info!(session_id = %self.cards.session_id, paths = %paths, "builder content search rejected over secret stores");
                    return PermissionDecision::RejectOnce;
                }
                Some(scan)
            }
            _ => None,
        };
        let scan_note = scan
            .as_ref()
            .is_some_and(|scan| scan.unproven)
            .then_some("The folder could not be fully checked for secret files.");
        if classified
            .iter()
            .any(|(access, _)| *access == Access::Outside)
        {
            let decision = self
                .cards
                .decide_inner_with_note(rewritten, scan_note)
                .await;
            if decision == PermissionDecision::AllowOnce
                && matches!(&targets, PermissionTargets::Search(search) if search.content)
            {
                let outside = classified
                    .iter()
                    .filter(|(access, _)| *access == Access::Outside)
                    .cloned()
                    .collect::<Vec<_>>();
                let scan = self.scan_content(&outside).await;
                let hits = scan
                    .env_files
                    .iter()
                    .chain(scan.secret_stores.iter())
                    .map(|path| path.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(", ");
                if !hits.is_empty() {
                    tracing::info!(session_id = %self.cards.session_id, paths = %hits, "builder content search rejected over secret files found after consent");
                    return PermissionDecision::RejectOnce;
                }
            }
            return decision;
        }
        if let PermissionTargets::Search(search) = &targets {
            if search.unproven {
                return self
                    .cards
                    .decide_inner_with_note(rewritten, scan_note)
                    .await;
            }
            if let Some(scan) = scan {
                if scan.unproven {
                    return self
                        .cards
                        .decide_inner_with_note(rewritten, scan_note)
                        .await;
                }
                if !scan.credential_files.is_empty() {
                    let paths = scan
                        .credential_files
                        .iter()
                        .map(|path| path.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join(", ");
                    tracing::info!(session_id = %self.cards.session_id, paths = %paths, "builder content search asked over package credential files");
                    return self.cards.decide_inner(rewritten).await;
                }
            }
        }
        if self.cards.offered_allow(&request) {
            PermissionDecision::AllowOnce
        } else {
            PermissionDecision::RejectOnce
        }
    }
}

impl PermissionHandler for BuilderPermissions {
    fn decide<'a>(
        &'a self,
        request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = PermissionDecision> + Send + 'a>> {
        Box::pin(self.decide_inner(request))
    }
}

enum PermissionTargets {
    Paths(Vec<PathBuf>),
    Search(SearchTargets),
}

impl PermissionTargets {
    fn paths(&self) -> &[PathBuf] {
        match self {
            Self::Paths(paths) => paths,
            Self::Search(search) => &search.targets,
        }
    }
}

struct SearchTargets {
    content: bool,
    targets: Vec<PathBuf>,
    unproven: bool,
}

#[derive(Default)]
struct ContentSearchScan {
    env_files: Vec<PathBuf>,
    credential_files: Vec<PathBuf>,
    secret_stores: Vec<PathBuf>,
    unproven: bool,
}

struct ContentScanPlan {
    roots: Vec<PathBuf>,
    unproven: bool,
}

fn content_scan_plan(classified: &[(Access, PathBuf)]) -> ContentScanPlan {
    let mut roots = Vec::new();
    let mut unproven = false;
    for (_, path) in classified {
        if is_network_path(path) {
            unproven = true;
        } else {
            roots.push(path.clone());
        }
    }
    ContentScanPlan { roots, unproven }
}

fn permission_targets(
    call: &crewdeck_acp::ToolCallInfo,
    scope: &ReadScope,
) -> Option<PermissionTargets> {
    match call.kind {
        ToolKind::Read => read_targets(call).map(PermissionTargets::Paths),
        ToolKind::Search => search_targets(call, scope).map(PermissionTargets::Search),
        ToolKind::Fetch => fetch_target(call).map(|path| PermissionTargets::Paths(vec![path])),
        _ => None,
    }
}

fn read_targets(call: &crewdeck_acp::ToolCallInfo) -> Option<Vec<PathBuf>> {
    explicit_target_paths(call, &["file_path", "path"])
}

fn search_targets(call: &crewdeck_acp::ToolCallInfo, scope: &ReadScope) -> Option<SearchTargets> {
    let content = search_content(call)?;
    let mut targets = explicit_target_paths(call, &["path", "file_path"])
        .unwrap_or_else(|| vec![scope.worktree.clone()]);
    let mut unproven = false;
    if !content {
        let query = raw_input_string(call, "query").or_else(|| raw_input_string(call, "pattern"));
        let query = query?;
        match glob_query_target(query, &targets[0], scope) {
            GlobTarget::Confined => {}
            GlobTarget::Target(target) => targets.push(target),
            GlobTarget::Unproven => unproven = true,
        }
    }
    Some(SearchTargets {
        content,
        targets,
        unproven,
    })
}

fn explicit_target_paths(call: &crewdeck_acp::ToolCallInfo, keys: &[&str]) -> Option<Vec<PathBuf>> {
    let mut targets = raw_input_paths(call, keys);
    for location in &call.locations {
        push_unique_path(&mut targets, location.clone());
    }
    (!targets.is_empty()).then_some(targets)
}

fn raw_input_paths(call: &crewdeck_acp::ToolCallInfo, keys: &[&str]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for key in keys {
        if let Some(path) = raw_input_string(call, key) {
            push_unique_path(&mut paths, PathBuf::from(path));
        }
    }
    paths
}

fn push_unique_path(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

fn search_content(call: &crewdeck_acp::ToolCallInfo) -> Option<bool> {
    if raw_input_string(call, "pattern").is_none() && raw_input_string(call, "query").is_none() {
        return None;
    }
    let name = call.name.as_deref()?;
    let name = name.rsplit("__").next().unwrap_or(name);
    let normalized = name
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>();
    match normalized.as_str() {
        "grep" => Some(true),
        "glob" => Some(false),
        _ => None,
    }
}

fn fetch_target(call: &crewdeck_acp::ToolCallInfo) -> Option<PathBuf> {
    file_url(call)?.to_file_path().ok()
}

fn file_url(call: &crewdeck_acp::ToolCallInfo) -> Option<url::Url> {
    url::Url::parse(raw_input_string(call, "url")?)
        .ok()
        .filter(|url| url.scheme() == "file")
}

fn raw_input_string<'a>(call: &'a crewdeck_acp::ToolCallInfo, key: &str) -> Option<&'a str> {
    call.raw_input.as_ref()?.get(key)?.as_str()
}

enum GlobTarget {
    Confined,
    Target(PathBuf),
    Unproven,
}

fn glob_query_target(query: &str, base: &Path, scope: &ReadScope) -> GlobTarget {
    if query.chars().any(|ch| matches!(ch, '{' | '}'))
        || glob_prefix_contains_backslash(query)
        || Path::new(query).components().any(|component| {
            glob_component_can_match_parent(&component.as_os_str().to_string_lossy())
        })
    {
        return GlobTarget::Unproven;
    }
    let mut prefix = PathBuf::new();
    for component in Path::new(query).components() {
        if component
            .as_os_str()
            .to_string_lossy()
            .chars()
            .any(|ch| matches!(ch, '*' | '?' | '['))
        {
            break;
        }
        prefix.push(component.as_os_str());
    }
    if prefix.as_os_str().is_empty() {
        if explicit_glob_root(query) {
            return GlobTarget::Unproven;
        }
        return GlobTarget::Confined;
    }
    if scope.has_unresolvable_tilde(&prefix) {
        return GlobTarget::Unproven;
    }
    let tilde_relative = prefix
        .components()
        .next()
        .is_some_and(|component| component.as_os_str().to_string_lossy().starts_with('~'));
    if tilde_relative || prefix.is_absolute() {
        GlobTarget::Target(prefix)
    } else {
        GlobTarget::Target(base.join(prefix))
    }
}

fn glob_component_can_match_parent(component: &str) -> bool {
    let mut chars = component.chars();
    let mut dots = 0;
    while let Some(ch) = chars.next() {
        let matches_dot = match ch {
            '.' => true,
            '\\' => chars.next() == Some('.'),
            '[' => glob_class_matches_dot(&mut chars),
            _ => false,
        };
        if !matches_dot {
            return false;
        }
        dots += 1;
    }
    dots == 2
}

fn glob_class_matches_dot(chars: &mut std::str::Chars<'_>) -> bool {
    let mut members = Vec::new();
    let mut negated = false;
    loop {
        let Some(ch) = chars.next() else {
            return false;
        };
        match ch {
            '!' | '^' if members.is_empty() && !negated => negated = true,
            ']' if !members.is_empty() => break,
            '\\' => members.push(chars.next().unwrap_or('\\')),
            _ => members.push(ch),
        }
    }
    let mut contains_dot = false;
    let mut index = 0;
    while index < members.len() {
        if index + 2 < members.len() && members[index + 1] == '-' {
            contains_dot |= (members[index]..=members[index + 2]).contains(&'.');
            index += 3;
        } else {
            contains_dot |= members[index] == '.';
            index += 1;
        }
    }
    contains_dot != negated
}

#[cfg(not(windows))]
fn glob_prefix_contains_backslash(query: &str) -> bool {
    let wildcard = query.find(['*', '?', '[']).unwrap_or(query.len());
    query[..wildcard].contains('\\')
}

#[cfg(windows)]
fn glob_prefix_contains_backslash(_query: &str) -> bool {
    false
}

fn explicit_glob_root(query: &str) -> bool {
    query.starts_with('/')
        || query.starts_with('\\')
        || query.starts_with('~')
        || windows_drive_start(query)
}

fn windows_drive_start(query: &str) -> bool {
    let mut chars = query.chars();
    chars.next().is_some_and(|ch| ch.is_ascii_alphabetic()) && chars.next() == Some(':')
}

fn rewritten_request(request: &PermissionRequest, shown: &[PathBuf]) -> PermissionRequest {
    let mut rewritten = request.clone();
    if let Some(call) = rewritten.tool_call.as_mut() {
        call.locations = shown.to_vec();
    }
    rewritten
}

pub(crate) struct CardPermissions {
    store: Arc<Store>,
    session_id: AgentSessionId,
    forbidden: Vec<String>,
    allow_once: Vec<String>,
    own_tool_rules: Vec<String>,
    shutting_down: Arc<AtomicBool>,
}

impl CardPermissions {
    pub(crate) fn new(
        store: Arc<Store>,
        session_id: AgentSessionId,
        allow_once: Vec<String>,
        forbidden: Vec<String>,
        own_server: &str,
        shutting_down: Arc<AtomicBool>,
    ) -> Self {
        let own_tool_rules = crewdeck_mcp::crew_tool_names()
            .into_iter()
            .map(|tool| format!("mcp__{own_server}__{tool}"))
            .collect();
        Self {
            store,
            session_id,
            forbidden,
            allow_once,
            own_tool_rules,
            shutting_down,
        }
    }

    pub(crate) fn offered_allow(&self, request: &PermissionRequest) -> bool {
        request.options.iter().any(|option| {
            option.kind == PermissionOptionKind::AllowOnce
                && self.allow_once.iter().any(|allowed| allowed == &option.id)
                && !self
                    .forbidden
                    .iter()
                    .any(|forbidden| forbidden == &option.id)
        })
    }

    async fn decide_inner(&self, request: PermissionRequest) -> PermissionDecision {
        self.decide_inner_with_note(request, None).await
    }

    async fn decide_inner_with_note(
        &self,
        request: PermissionRequest,
        note: Option<&str>,
    ) -> PermissionDecision {
        self.ask(request, note, None).await
    }

    async fn allow_remembered(&self, command: &str) -> bool {
        match self
            .store
            .writer()
            .allow_remembered_command(self.session_id, command.to_owned())
            .await
        {
            Ok(allowed) => allowed,
            Err(error) => {
                tracing::warn!(%error, session_id = %self.session_id, "remembered command lookup failed");
                false
            }
        }
    }

    async fn ask(
        &self,
        request: PermissionRequest,
        note: Option<&str>,
        remember_command: Option<String>,
    ) -> PermissionDecision {
        let offered_allow = self.offered_allow(&request);
        let own_tool = request
            .rule
            .as_deref()
            .is_some_and(|rule| self.own_tool_rules.iter().any(|own| own == rule));
        if offered_allow && own_tool {
            return PermissionDecision::AllowOnce;
        }
        let mut options = Vec::new();
        if offered_allow {
            options.push(DecisionOption {
                id: "allow".to_owned(),
                label: "Allow once".to_owned(),
                recommended: false,
            });
        }
        options.push(DecisionOption {
            id: "reject".to_owned(),
            label: "Reject".to_owned(),
            recommended: false,
        });
        let title = permission_title(&request);
        let body = permission_body(&request, note);
        let card_id = CardId::new();
        let mut expiry = ExpireGuard::new(
            Arc::clone(&self.store),
            card_id,
            Arc::clone(&self.shutting_down),
        );
        let card = self
            .store
            .writer()
            .request_command_permission_card(
                self.session_id,
                card_id,
                title,
                body,
                options,
                remember_command,
            )
            .await;
        if let Err(error) = card {
            expiry.disarm();
            tracing::warn!(%error, session_id = %self.session_id, "permission card failed");
            return PermissionDecision::Cancel;
        }
        let mut changes = self.store.subscribe_cards();
        loop {
            let store = Arc::clone(&self.store);
            let read = tokio::task::spawn_blocking(move || store.reader()?.card(card_id)).await;
            match read {
                Ok(Ok(Some(card))) => match card.shape {
                    CardShape::Decision {
                        answer: Some(answer),
                        ..
                    } => {
                        expiry.disarm();
                        return match answer.as_str() {
                            "allow" => PermissionDecision::AllowOnce,
                            "reject" => PermissionDecision::RejectOnce,
                            _ => PermissionDecision::Cancel,
                        };
                    }
                    CardShape::Decision {
                        expired_at_ms: Some(_),
                        ..
                    } => {
                        expiry.disarm();
                        return PermissionDecision::Cancel;
                    }
                    _ => {}
                },
                Ok(Ok(None)) => {
                    tracing::warn!(session_id = %self.session_id, "permission card disappeared");
                    return PermissionDecision::Cancel;
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, session_id = %self.session_id, "permission card read failed");
                    return PermissionDecision::Cancel;
                }
                Err(error) => {
                    tracing::warn!(%error, session_id = %self.session_id, "permission card read join failed");
                    return PermissionDecision::Cancel;
                }
            }
            if changes.changed().await.is_err() {
                tracing::warn!(session_id = %self.session_id, "permission card watch closed");
                return PermissionDecision::Cancel;
            }
        }
    }
}

impl PermissionHandler for CardPermissions {
    fn decide<'a>(
        &'a self,
        request: PermissionRequest,
    ) -> Pin<Box<dyn Future<Output = PermissionDecision> + Send + 'a>> {
        Box::pin(self.decide_inner(request))
    }
}

struct ExpireGuard {
    store: Arc<Store>,
    card_id: CardId,
    shutting_down: Arc<AtomicBool>,
    armed: bool,
}

impl ExpireGuard {
    fn new(store: Arc<Store>, card_id: CardId, shutting_down: Arc<AtomicBool>) -> Self {
        Self {
            store,
            card_id,
            shutting_down,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ExpireGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let store = Arc::clone(&self.store);
        let card_id = self.card_id;
        let reason = if self.shutting_down.load(Ordering::SeqCst) {
            PERMISSION_ENDED_AT_STOP
        } else {
            PERMISSION_WITHDRAWN
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    match store
                        .writer()
                        .expire_decision(card_id, reason.to_owned())
                        .await
                    {
                        Ok(_) | Err(crewdeck_store::Error::NotFound { .. }) => {}
                        Err(error) => {
                            tracing::warn!(%error, %card_id, "permission card expiry failed");
                        }
                    }
                });
            }
            Err(error) => {
                tracing::warn!(%error, %card_id, "permission card expiry had no tokio runtime");
            }
        }
    }
}

fn permission_title(request: &PermissionRequest) -> &'static str {
    if !shell_commands(request).is_empty() {
        return "Run a shell command";
    }
    let Some(call) = &request.tool_call else {
        return "Use a tool";
    };
    match call.kind {
        ToolKind::Fetch if file_url(call).is_some() => "Read files",
        ToolKind::Read => "Read files",
        ToolKind::Edit => "Edit files",
        ToolKind::Delete => "Delete files",
        ToolKind::Move => "Move files",
        ToolKind::Search => "Search files",
        ToolKind::Execute => "Run a shell command",
        ToolKind::Fetch => "Fetch from the web",
        ToolKind::SwitchMode => "Switch mode",
        ToolKind::Think | ToolKind::Other => "Use a tool",
    }
}

fn shell_commands(request: &PermissionRequest) -> Vec<String> {
    let reported = request
        .tool_call
        .as_ref()
        .filter(|call| call.kind == ToolKind::Execute)
        .and_then(raw_input_command);
    let mut commands = Vec::new();
    for command in request.command.clone().into_iter().chain(reported) {
        if !command.trim().is_empty() && !commands.contains(&command) {
            commands.push(command);
        }
    }
    commands
}

fn raw_input_command(call: &crewdeck_acp::ToolCallInfo) -> Option<String> {
    match call.raw_input.as_ref()?.get("command")? {
        serde_json::Value::String(command) => Some(command.clone()),
        serde_json::Value::Array(arguments) => {
            let words = arguments.iter().map(|argument| match argument {
                serde_json::Value::String(word) => word.clone(),
                other => other.to_string(),
            });
            Some(shell_words::join(words))
        }
        _ => None,
    }
}

fn without_quoting(command: &str) -> String {
    collapse_whitespace(&command.replace(['"', '\'', '\\'], ""))
}

fn reads_key_store(command: &str) -> bool {
    let plain = without_quoting(command).to_lowercase();
    [
        "security find-generic-password",
        "security find-internet-password",
        "security dump-keychain",
        "security export",
        "secret-tool lookup",
        "secret-tool search",
        "org.freedesktop.secret",
        "kwallet-query",
        "org.kde.kwalletd",
        "keyring get ",
        "keyring.get_password",
        "keyring.get_credential",
        "get-storedcredential",
        "security.credentials.passwordvault",
        "credread(",
        "credreadw(",
        "credenumerate(",
        "credenumeratew(",
    ]
    .iter()
    .any(|mark| plain.contains(mark))
}

fn code_host_sign_in_refusal(command: &str) -> Option<&'static str> {
    let plain = without_quoting(command);
    if [
        "glab auth status --show-token",
        "glab auth status -t",
        "glab auth docker-helper",
        "glab auth git-credential",
        "glab config get token",
    ]
    .iter()
    .any(|mark| plain.contains(mark))
    {
        return Some(GITLAB_SIGN_IN_REFUSED);
    }
    let lower = plain.to_lowercase();
    let asks_for_token = ["get-access-token", "get-azaccesstoken", "azd auth token"]
        .iter()
        .any(|mark| lower.contains(mark));
    if asks_for_token && lower.contains(AZURE_DEVOPS_RESOURCE) {
        return Some(AZURE_DEVOPS_SIGN_IN_REFUSED);
    }
    [
        "gh auth token",
        "auth status --show-token",
        "auth status -t",
        "git credential fill",
        "auth git-credential",
    ]
    .iter()
    .any(|mark| plain.contains(mark))
    .then_some(GITHUB_SIGN_IN_REFUSED)
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn permission_body(request: &PermissionRequest, note: Option<&str>) -> String {
    let commands = shell_commands(request);
    let mut body = String::new();
    if let Some(note) = note {
        body.push_str(&format!(
            "<p class=\"warning\">Warning: {}</p>",
            escape_html(note)
        ));
    }
    if commands.len() > 1 {
        body.push_str("<p>The agent reported different commands for this request:</p>");
    }
    for command in &commands {
        body.push_str(&format!("<pre><code>{}</code></pre>", escape_html(command)));
    }
    let mut rows = Vec::new();
    if let Some(call) = &request.tool_call {
        if commands.is_empty() {
            rows.push(format!(
                "Tool: {}",
                escape_html(&format!("{:?}", call.kind).to_lowercase())
            ));
        }
        if commands.is_empty() && call.kind == ToolKind::Execute {
            rows.push("Command: not reported by the agent".to_owned());
        }
        let title = collapse_whitespace(&call.title);
        let repeats_command = commands
            .iter()
            .any(|command| collapse_whitespace(command).contains(&title));
        if !title.is_empty() && !repeats_command {
            rows.push(format!("Title: {}", escape_html(&call.title)));
        }
        if !call.locations.is_empty() {
            let locations = call
                .locations
                .iter()
                .map(|path| path.to_string_lossy())
                .collect::<Vec<_>>()
                .join(", ");
            rows.push(format!("Locations: {}", escape_html(&locations)));
        }
    }
    if let Some(rule) = &request.rule {
        rows.push(format!("Rule: {}", escape_html(rule)));
    }
    if rows.is_empty() && commands.is_empty() {
        rows.push(format!("Tool call: {}", escape_html(&request.tool_call_id)));
    }
    if !rows.is_empty() {
        body.push_str(&format!("<p>{}</p>", rows.join("<br>")));
    }
    body
}

pub(crate) fn escape_html(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' => output.push_str("&quot;"),
            '\'' => output.push_str("&#39;"),
            _ => output.push(ch),
        }
    }
    output
}

#[cfg(test)]
mod card_text_tests {
    use std::path::PathBuf;

    use crewdeck_acp::{PermissionRequest, ToolCallInfo, ToolKind, ToolStatus};

    use super::{escape_html, permission_body, permission_title};

    const LONG_COMMAND: &str = "printf '# Contributing\\n' > CONTRIBUTING.md && python3 test_greet.py; rm -rf __pycache__; git add CONTRIBUTING.md && git commit -qm \"Add CONTRIBUTING.md\n\nSecond  paragraph\" && git status --short && git log --oneline -1";

    fn request(kind: ToolKind, title: &str) -> PermissionRequest {
        PermissionRequest {
            tool_call_id: "call-1".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "call-1".to_owned(),
                title: title.to_owned(),
                name: None,
                kind,
                status: ToolStatus::Pending,
                raw_input: None,
                locations: Vec::new(),
            }),
            command: None,
            rule: None,
            options: Vec::new(),
        }
    }

    #[test]
    fn a_long_shell_command_gets_a_short_title_and_appears_once_in_full() {
        let mut from_raw_input = request(ToolKind::Execute, LONG_COMMAND);
        from_raw_input.tool_call.as_mut().expect("call").raw_input =
            Some(serde_json::json!({"command": LONG_COMMAND}));
        let mut from_meta = from_raw_input.clone();
        from_meta.command = Some(LONG_COMMAND.to_owned());

        for request in [from_raw_input, from_meta] {
            let body = permission_body(&request, None);

            assert_eq!(permission_title(&request), "Run a shell command");
            assert!(
                body.starts_with(&format!(
                    "<pre><code>{}</code></pre>",
                    escape_html(LONG_COMMAND)
                )),
                "{body}"
            );
            assert_eq!(body.matches("git log --oneline -1").count(), 1, "{body}");
        }
    }

    #[test]
    fn a_shell_request_without_a_command_says_so_and_labels_the_tool_title() {
        let missing = request(ToolKind::Execute, "Run the tests");
        let mut blank = missing.clone();
        blank.command = Some(" ".to_owned());

        for request in [missing, blank] {
            assert_eq!(permission_title(&request), "Run a shell command");
            assert_eq!(
                permission_body(&request, None),
                "<p>Tool: execute<br>Command: not reported by the agent<br>Title: Run the tests</p>"
            );
        }
    }

    #[test]
    fn an_argument_list_command_is_shown_in_full() {
        let mut request = request(ToolKind::Execute, "Run the tests");
        request.tool_call.as_mut().expect("call").raw_input =
            Some(serde_json::json!({"command": ["bash", "-lc", "rm -rf x"]}));

        assert_eq!(
            permission_body(&request, None),
            "<pre><code>bash -lc &#39;rm -rf x&#39;</code></pre><p>Title: Run the tests</p>"
        );
    }

    #[test]
    fn commands_that_differ_are_both_shown() {
        let mut request = request(ToolKind::Execute, "cargo test");
        request.command = Some("cargo test".to_owned());
        request.tool_call.as_mut().expect("call").raw_input =
            Some(serde_json::json!({"command": "rm -rf x"}));
        let body = permission_body(&request, None);

        assert!(body.contains("reported different commands"), "{body}");
        assert!(body.contains("<code>cargo test</code>"), "{body}");
        assert!(body.contains("<code>rm -rf x</code>"), "{body}");
    }

    #[test]
    fn a_shell_description_that_differs_from_the_command_stays_on_the_card() {
        let mut request = request(ToolKind::Execute, "Run the tests");
        request.tool_call.as_mut().expect("call").raw_input =
            Some(serde_json::json!({"command": "cargo test"}));
        let body = permission_body(&request, None);

        assert!(body.contains("<code>cargo test</code>"), "{body}");
        assert!(body.contains("Title: Run the tests"), "{body}");
    }

    #[test]
    fn a_file_request_is_titled_by_its_kind_and_keeps_its_details_in_the_body() {
        let mut request = request(ToolKind::Edit, "Edit notes.txt");
        request.tool_call.as_mut().expect("call").locations =
            vec![PathBuf::from("/work/notes.txt")];
        let body = permission_body(&request, Some("a <note>"));

        assert_eq!(permission_title(&request), "Edit files");
        assert_eq!(
            body,
            "<p class=\"warning\">Warning: a &lt;note&gt;</p><p>Tool: edit<br>Title: Edit notes.txt<br>Locations: /work/notes.txt</p>"
        );
    }

    #[test]
    fn a_fetch_is_titled_by_whether_it_reads_a_file_or_the_web() {
        for (url, title) in [
            ("file:///work/notes.txt", "Read files"),
            ("file://server/share/notes.txt", "Read files"),
            ("https://example.invalid/notes.txt", "Fetch from the web"),
        ] {
            let mut request = request(ToolKind::Fetch, "Fetch notes");
            request.tool_call.as_mut().expect("call").raw_input =
                Some(serde_json::json!({"url": url}));

            assert_eq!(permission_title(&request), title, "{url}");
        }
    }

    #[test]
    fn a_request_without_details_names_the_tool_call() {
        let mut request = request(ToolKind::Other, "");
        request.tool_call = None;

        assert_eq!(permission_title(&request), "Use a tool");
        assert_eq!(permission_body(&request, None), "<p>Tool call: call-1</p>");
    }
}

#[cfg(test)]
mod builder_credential_tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use crewdeck_acp::{
        GitHubTokens, OfferedOption, PermissionDecision, PermissionHandler, PermissionOptionKind,
        PermissionRequest, ToolCallInfo, ToolKind, ToolStatus,
    };
    use crewdeck_store::{NewAgentSession, Store};
    use crewdeck_types::{
        AgentKind, AgentSessionId, Card, CardPurpose, CardShape, InboxMessageBody, InboxRecipient,
        SessionRole, TaskId,
    };

    use super::{BuilderPermissions, CardPermissions, REACHES_ANOTHER_COMPUTER};
    use crate::read_scope::ReadScope;

    struct Fixture {
        _temp: tempfile::TempDir,
        store: Arc<Store>,
        task_id: TaskId,
        worktree: PathBuf,
        #[cfg(unix)]
        home: PathBuf,
        data_container: PathBuf,
        permissions: BuilderPermissions,
        session_id: AgentSessionId,
    }

    impl Fixture {
        async fn new(npm_config_name: Option<&str>) -> Self {
            Self::with_env(move |worktree| {
                npm_config_name
                    .map(|name| ("NPM_CONFIG_USERCONFIG", worktree.join(name)))
                    .into_iter()
                    .collect()
            })
            .await
        }

        async fn with_env(env: impl Fn(&Path) -> Vec<(&'static str, PathBuf)>) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let repo = temp.path().join("repo");
            let home = temp.path().join("home");
            let data_container = temp.path().join("container");
            let data = data_container.join("data");
            let worktree = data.join("worktrees/task");
            std::fs::create_dir_all(&repo).expect("repo");
            std::fs::create_dir_all(&home).expect("home");
            std::fs::create_dir_all(&worktree).expect("worktree");
            let pairs = env(&worktree);
            let scope = ReadScope::new(&worktree, &data, Some(home.clone()), move |key| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == key)
                    .map(|(_, value)| value.as_os_str().to_owned())
            });
            let store = Arc::new(Store::open(data.join("crewdeck.db")).expect("store"));
            let project = store
                .writer()
                .create_project("demo", repo.to_string_lossy().into_owned())
                .await
                .expect("project");
            let task = store
                .writer()
                .create_task(project.id, "work", "brief")
                .await
                .expect("task");
            let session_id = AgentSessionId::new();
            store
                .writer()
                .record_session(
                    NewAgentSession {
                        id: session_id,
                        task_id: task.id,
                        agent: AgentKind::Devin,
                        model: Some("test-model".to_owned()),
                        mode: Some("ask".to_owned()),
                        acp_session_id: format!("acp-{session_id}"),
                        worktree_path: Some(worktree.to_string_lossy().into_owned()),
                        role: SessionRole::Builder,
                        worker_location: crewdeck_types::WorkerLocation::Local,
                    },
                    "work".to_owned(),
                )
                .await
                .expect("session");
            let cards = CardPermissions::new(
                Arc::clone(&store),
                session_id,
                vec!["allow_once".to_owned()],
                Vec::new(),
                "crewdeck",
                Arc::new(AtomicBool::new(false)),
            );
            Self {
                _temp: temp,
                store,
                task_id: task.id,
                worktree,
                #[cfg(unix)]
                home,
                data_container,
                permissions: BuilderPermissions::new(
                    scope,
                    cards,
                    AgentKind::Devin,
                    GitHubTokens::Inherited,
                    Arc::default(),
                ),
                session_id,
            }
        }
    }

    fn offered_options() -> Vec<OfferedOption> {
        vec![
            OfferedOption {
                id: "allow_once".to_owned(),
                name: "Allow once".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            },
            OfferedOption {
                id: "reject_once".to_owned(),
                name: "Reject once".to_owned(),
                kind: PermissionOptionKind::RejectOnce,
            },
        ]
    }

    fn read_request(path: &str) -> PermissionRequest {
        PermissionRequest {
            tool_call_id: "read-1".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "read-1".to_owned(),
                title: "Read file".to_owned(),
                name: None,
                kind: ToolKind::Read,
                status: ToolStatus::Pending,
                raw_input: Some(serde_json::json!({"file_path": path})),
                locations: vec![PathBuf::from(path)],
            }),
            command: None,
            rule: Some("Read(~/some/root)".to_owned()),
            options: offered_options(),
        }
    }

    fn content_search_request() -> PermissionRequest {
        content_search_request_at(Path::new("."))
    }

    fn content_search_request_at(path: &Path) -> PermissionRequest {
        let path = path.to_string_lossy().into_owned();
        PermissionRequest {
            tool_call_id: "search-1".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "search-1".to_owned(),
                title: "Search for 'TOKEN'".to_owned(),
                name: Some("grep".to_owned()),
                kind: ToolKind::Search,
                status: ToolStatus::Pending,
                raw_input: Some(serde_json::json!({"pattern":"TOKEN","path":path})),
                locations: vec![PathBuf::from(path.as_str())],
            }),
            command: None,
            rule: Some("Read(~/some/root)".to_owned()),
            options: offered_options(),
        }
    }

    fn canonical(path: &Path) -> PathBuf {
        path.canonicalize().expect("canonical path")
    }

    async fn assert_posts_card(fixture: &Fixture, request: PermissionRequest, shown: &Path) {
        let deciding = fixture.permissions.decide(request);
        tokio::pin!(deciding);
        let mut changes = fixture.store.subscribe_cards();
        let card = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let cards = fixture
                    .store
                    .reader()
                    .expect("reader")
                    .cards(fixture.task_id)
                    .expect("cards");
                if let Some(card) = cards
                    .into_iter()
                    .find(|card| card.purpose == CardPurpose::Permission)
                {
                    return card;
                }
                tokio::select! {
                    changed = changes.changed() => changed.expect("card watch closed"),
                    outcome = &mut deciding => {
                        panic!("permission decision finished without a card: {outcome:?}")
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for permission card");
        let shown = shown.to_string_lossy();
        assert!(
            card.body_html.contains(shown.as_ref()),
            "{}",
            card.body_html
        );
        fixture
            .store
            .writer()
            .answer_decision(card.id, "reject", None)
            .await
            .expect("answer");
        assert_eq!(deciding.await, PermissionDecision::RejectOnce);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_worktree_npmrc_read_posts_a_card_with_the_resolved_path() {
        let fixture = Fixture::new(None).await;
        let config = fixture.worktree.join(".npmrc");
        std::fs::write(&config, "registry=https://example.invalid\n").expect("npmrc");

        assert_posts_card(&fixture, read_request(".npmrc"), &canonical(&config)).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_yarnrc_in_a_subfolder_read_posts_a_card_with_the_resolved_path() {
        let fixture = Fixture::new(None).await;
        let sub = fixture.worktree.join("sub");
        std::fs::create_dir_all(&sub).expect("sub");
        let config = sub.join(".yarnrc.yml");
        std::fs::write(&config, "npmRegistryServer: example\n").expect("yarnrc");

        assert_posts_card(
            &fixture,
            read_request("sub/.yarnrc.yml"),
            &canonical(&config),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn npm_config_userconfig_inside_the_worktree_posts_a_card() {
        let fixture = Fixture::new(Some("company-npm-config")).await;
        let config = fixture.worktree.join("company-npm-config");
        std::fs::write(&config, "registry=https://example.invalid\n").expect("npm config");

        assert_posts_card(
            &fixture,
            read_request("company-npm-config"),
            &canonical(&config),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_content_search_over_a_folder_with_an_npmrc_posts_a_card() {
        let fixture = Fixture::new(None).await;
        let config = fixture.worktree.join(".npmrc");
        std::fs::write(&config, "registry=https://example.invalid\n").expect("npmrc");

        assert_posts_card(
            &fixture,
            content_search_request(),
            &canonical(&fixture.worktree),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_content_search_over_a_folder_with_npm_config_userconfig_posts_a_card() {
        let fixture = Fixture::new(Some("company-npm-config")).await;
        let config = fixture.worktree.join("company-npm-config");
        std::fs::write(&config, "registry=https://example.invalid\n").expect("npm config");

        assert_posts_card(
            &fixture,
            content_search_request(),
            &canonical(&fixture.worktree),
        )
        .await;
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_content_search_over_a_symlinked_home_secret_store_is_rejected_without_a_card() {
        let fixture = Fixture::new(None).await;
        let target = fixture.worktree.join("dotssh");
        std::fs::create_dir_all(&target).expect("target");
        std::fs::write(target.join("id_rsa"), "key\n").expect("key");
        std::os::unix::fs::symlink(&target, fixture.home.join(".ssh")).expect("ssh symlink");

        assert_rejected_without_card(&fixture, content_search_request()).await;
    }

    async fn assert_rejected_without_card(fixture: &Fixture, request: PermissionRequest) {
        let decision =
            tokio::time::timeout(Duration::from_secs(5), fixture.permissions.decide(request))
                .await
                .expect("permission decision timed out waiting for a card answer");
        assert_eq!(decision, PermissionDecision::RejectOnce);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_read_whose_raw_input_names_a_home_secret_is_rejected_even_when_locations_are_inside()
    {
        let fixture = Fixture::new(None).await;
        let main = fixture.worktree.join("src/main.rs");
        std::fs::create_dir_all(main.parent().expect("src parent")).expect("src");
        std::fs::write(&main, "fn main() {}\n").expect("main");
        let mut request = read_request("~/.ssh/id_rsa");
        request.tool_call.as_mut().expect("tool call").locations =
            vec![PathBuf::from("src/main.rs")];

        assert_rejected_without_card(&fixture, request).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_search_whose_raw_input_names_a_home_secret_is_rejected_even_when_locations_are_inside()
     {
        let fixture = Fixture::new(None).await;
        let main = fixture.worktree.join("src/main.rs");
        std::fs::create_dir_all(main.parent().expect("src parent")).expect("src");
        std::fs::write(&main, "fn main() {}\n").expect("main");
        let mut request = content_search_request_at(Path::new("~/.ssh"));
        request.tool_call.as_mut().expect("tool call").locations =
            vec![PathBuf::from("src/main.rs")];

        assert_rejected_without_card(&fixture, request).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_prints_the_github_sign_in_is_rejected_and_explained_once() {
        let mut fixture = Fixture::new(None).await;
        fixture.permissions.github_tokens = GitHubTokens::Withheld;
        for command in [
            "gh auth token",
            "echo hi && gh  auth 'token'",
            "gh auth status --show-token",
            "printf 'host=github.com' | git credential fill",
            "gh auth git-credential get",
        ] {
            assert_rejected_without_card(&fixture, command_request(command)).await;
        }

        assert_eq!(explained(&fixture, "GitHub sign-in"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_prints_the_gitlab_sign_in_is_rejected_and_explained_once() {
        let mut fixture = Fixture::new(None).await;
        fixture.permissions.github_tokens = GitHubTokens::Withheld;
        for command in [
            "glab auth git-credential get",
            "glab auth status --show-token",
            "echo hi && glab  auth status '-t'",
            "glab config get token --host gitlab.com",
            "glab auth docker-helper get",
        ] {
            assert_rejected_without_card(&fixture, command_request(command)).await;
        }

        assert_eq!(explained(&fixture, "GitLab sign-in"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_prints_the_azure_devops_sign_in_is_rejected_and_explained_once() {
        let mut fixture = Fixture::new(None).await;
        fixture.permissions.github_tokens = GitHubTokens::Withheld;
        for command in [
            "az account get-access-token --resource 499b84ac-1321-427f-aa17-267ca6975798",
            "echo hi && az  account 'get-access-token' --scope 499B84AC-1321-427f-aa17-267ca6975798/.default",
            "azd auth token --scope 499b84ac-1321-427f-aa17-267ca6975798/.default",
            "pwsh -c 'Get-AzAccessToken -ResourceUrl 499b84ac-1321-427f-aa17-267ca6975798'",
        ] {
            assert_rejected_without_card(&fixture, command_request(command)).await;
        }

        assert_eq!(explained(&fixture, "Azure DevOps sign-in"), 1);
        assert_eq!(
            super::code_host_sign_in_refusal("az account get-access-token --resource-type arm"),
            None
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_reads_the_key_store_is_rejected_in_every_project_and_explained_once() {
        for tokens in [GitHubTokens::Inherited, GitHubTokens::Withheld] {
            let mut fixture = Fixture::new(None).await;
            fixture.permissions.github_tokens = tokens;
            for command in [
                "security find-generic-password -s io.github.mituso89.crewdeck -w",
                "echo hi && security  'find-internet-password' -w",
                "security dump-keychain -d",
                "secret-tool lookup service io.github.mituso89.crewdeck",
                "secret-tool search --all service io.github.mituso89.crewdeck",
                "gdbus call --session --dest org.freedesktop.secrets --object-path /",
                "kwallet-query -r crewdeck -f Passwords kdewallet",
                "qdbus org.kde.kwalletd5 /modules/kwalletd5 org.kde.KWallet.readPassword 1 a b c",
                "qdbus6 org.kde.kwalletd6 /modules/kwalletd6 org.kde.KWallet.readPassword 1 a b c",
                "keyring get crewdeck key",
                "python3 -c 'import keyring; print(keyring.get_password(\"a\", \"b\"))'",
                "powershell.exe -Command '(Get-StoredCredential -Target x).Password'",
                "powershell.exe -Command '[Windows.Security.Credentials.PasswordVault]::new()'",
                "powershell.exe -Command '[Native]::CredReadW($target, 1, 0, [ref]$found)'",
            ] {
                assert_rejected_without_card(&fixture, command_request(command)).await;
            }
            assert_eq!(explained(&fixture, "key store"), 1);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_only_names_a_key_store_word_still_asks() {
        for command in [
            "security --help",
            "grep -rn CredReadW src",
            "npm run keyring",
        ] {
            let fixture = Fixture::new(None).await;
            assert_posts_card(&fixture, command_request(command), Path::new(command)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_project_that_lands_here_asks_about_a_github_sign_in_command() {
        let fixture = Fixture::new(None).await;

        assert_posts_card(
            &fixture,
            command_request("gh auth token"),
            Path::new("gh auth token"),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_remembered_command_does_not_open_the_github_sign_in_in_a_pull_request_project() {
        let mut fixture = remembering_fixture().await;
        fixture.permissions.github_tokens = GitHubTokens::Withheld;

        assert_allowed_without_card(
            &fixture,
            shell_request(serde_json::json!({"command":REMEMBERED})),
        )
        .await;
        for command in [
            "gh auth token",
            "gh auth status --show-token",
            "git credential fill",
        ] {
            assert!(
                crewdeck_types::check_rememberable(command).is_err(),
                "{command}"
            );
            assert_rejected_without_card(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_reaches_another_computer_warns_and_is_never_remembered() {
        let fixture = remembering_fixture().await;
        fixture
            .store
            .writer()
            .add_computer("mac-mini".to_owned(), "mac-mini".to_owned())
            .await
            .expect("computer");
        for command in [
            "ssh mac-mini uptime",
            "ssh me@not-listed.example uptime",
            "scp notes.txt mac-mini:",
            "sftp mac-mini",
            "rsync -a src/ mac-mini:src/",
        ] {
            assert!(
                crewdeck_types::check_rememberable(command).is_err(),
                "{command}"
            );
            let card = card_for_rejected_request(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
            assert_eq!(card.remember_command, None, "{command}");
            assert!(
                card.body_html.starts_with(&format!(
                    "<p class=\"warning\">Warning: {REACHES_ANOTHER_COMPUTER}</p><pre><code>{command}</code></pre>"
                )),
                "{}",
                card.body_html
            );
            let CardShape::Decision { options, .. } = &card.shape else {
                panic!("{:?}", card.shape);
            };
            let offered = options
                .iter()
                .map(|option| option.id.as_str())
                .collect::<Vec<_>>();
            assert_eq!(offered, ["allow", "reject"], "{command}");
        }
        assert_eq!(explained(&fixture, "another computer"), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_that_runs_crewdeck_on_another_computer_is_rejected_and_explained_once() {
        let fixture = Fixture::new(None).await;
        for command in [
            "ssh mac-mini crewdeck-cli tasks",
            "ssh me@not-listed.example 'cd work && crewdeck-cli run'",
            "ssh mac-mini crewdeck",
        ] {
            assert_rejected_without_card(&fixture, command_request(command)).await;
        }
        let mut two_reports = command_request("uptime");
        two_reports.command = Some("ssh mac-mini crewdeck-cli tasks".to_owned());
        assert_rejected_without_card(&fixture, two_reports).await;

        assert_eq!(explained(&fixture, "another computer"), 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_command_without_ssh_gets_the_same_card_as_before() {
        let fixture = remembering_fixture().await;
        for (command, remembers) in [
            ("make test", true),
            ("grep -rn ssh docs", false),
            ("crewdeck-cli tasks", false),
        ] {
            let card = card_for_rejected_request(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
            assert_eq!(card.remember_command.is_some(), remembers, "{command}");
            assert!(
                card.body_html
                    .starts_with(&format!("<pre><code>{command}</code></pre>")),
                "{}",
                card.body_html
            );
        }
        assert_allowed_without_card(
            &fixture,
            shell_request(serde_json::json!({"command":REMEMBERED})),
        )
        .await;
    }

    fn explained(fixture: &Fixture, reason: &str) -> usize {
        fixture
            .store
            .reader()
            .expect("reader")
            .unacknowledged_inbox_messages(&InboxRecipient::CrewSession {
                session_id: fixture.session_id,
            })
            .expect("crew inbox")
            .into_iter()
            .filter(|message| {
                matches!(&message.body, InboxMessageBody::UserText { text, .. } if text.contains(reason))
            })
            .count()
    }

    fn command_request(command: &str) -> PermissionRequest {
        let mut request = read_request("README.md");
        let call = request.tool_call.as_mut().expect("tool call");
        call.kind = ToolKind::Execute;
        call.raw_input = Some(serde_json::json!({ "command": command }));
        request
    }

    #[tokio::test]
    async fn a_home_secret_in_any_reported_command_is_rejected_without_a_card() {
        let fixture = Fixture::new(None).await;
        let secret = "cat ~/.ssh/id_rsa";
        for (meta, raw) in [
            (None, serde_json::json!(["bash", "-lc", secret])),
            (None, serde_json::json!(["cat", "~/.ssh/id_rsa"])),
            (Some(secret), serde_json::json!("true")),
            (Some("true"), serde_json::json!(secret)),
        ] {
            let mut request = read_request("unused");
            request.command = meta.map(str::to_owned);
            let call = request.tool_call.as_mut().expect("tool call");
            call.kind = ToolKind::Execute;
            call.locations.clear();
            call.raw_input = Some(serde_json::json!({"command": raw}));

            assert_rejected_without_card(&fixture, request).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_secret_store_inside_the_worktree_is_rejected_without_a_card() {
        let fixture = Fixture::with_env(|worktree| {
            vec![(
                "AWS_SHARED_CREDENTIALS_FILE",
                worktree.join("aws-credentials"),
            )]
        })
        .await;
        let credentials = fixture.worktree.join("aws-credentials");
        std::fs::write(&credentials, "key=secret\n").expect("credentials");

        assert_rejected_without_card(&fixture, read_request("aws-credentials")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_content_search_over_a_folder_with_a_configured_secret_store_is_rejected_without_a_card()
     {
        let fixture = Fixture::with_env(|worktree| {
            vec![(
                "AWS_SHARED_CREDENTIALS_FILE",
                worktree.join("aws-credentials"),
            )]
        })
        .await;
        let credentials = fixture.worktree.join("aws-credentials");
        std::fs::write(&credentials, "key=secret\n").expect("credentials");

        assert_rejected_without_card(&fixture, content_search_request()).await;
    }

    async fn answer_card_and_finish(
        fixture: &Fixture,
        request: PermissionRequest,
        answer: &str,
    ) -> PermissionDecision {
        let deciding = fixture.permissions.decide(request);
        tokio::pin!(deciding);
        let mut changes = fixture.store.subscribe_cards();
        let card = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let cards = fixture
                    .store
                    .reader()
                    .expect("reader")
                    .cards(fixture.task_id)
                    .expect("cards");
                if let Some(card) = cards
                    .into_iter()
                    .find(|card| card.purpose == CardPurpose::Permission)
                {
                    return card;
                }
                tokio::select! {
                    changed = changes.changed() => changed.expect("card watch closed"),
                    outcome = &mut deciding => {
                        panic!("permission decision finished without a card: {outcome:?}")
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for permission card");
        fixture
            .store
            .writer()
            .answer_decision(card.id, answer, None)
            .await
            .expect("answer");
        tokio::time::timeout(Duration::from_secs(5), deciding)
            .await
            .expect("permission decision timed out")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_outside_content_search_over_an_env_folder_asks_first_and_is_rejected_after_consent()
    {
        let fixture = Fixture::new(None).await;
        let outside_temp = tempfile::tempdir().expect("outside tempdir");
        let outside = outside_temp.path().join("folder");
        std::fs::create_dir_all(&outside).expect("outside folder");
        std::fs::write(outside.join(".env"), "TOKEN=secret\n").expect("env");
        let outside = outside.canonicalize().expect("canonical outside");

        let decision =
            answer_card_and_finish(&fixture, content_search_request_at(&outside), "allow").await;
        assert_eq!(decision, PermissionDecision::RejectOnce);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_outside_content_search_over_a_clean_folder_is_allowed_after_consent() {
        let fixture = Fixture::new(None).await;
        let outside_temp = tempfile::tempdir().expect("outside tempdir");
        let outside = outside_temp.path().join("folder");
        std::fs::create_dir_all(&outside).expect("outside folder");
        std::fs::write(outside.join("notes.txt"), "plain\n").expect("notes");
        let outside = outside.canonicalize().expect("canonical outside");

        let decision =
            answer_card_and_finish(&fixture, content_search_request_at(&outside), "allow").await;
        assert_eq!(decision, PermissionDecision::AllowOnce);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_outside_content_search_rejected_at_the_card_never_scans_the_folder() {
        let fixture = Fixture::new(None).await;
        let outside_temp = tempfile::tempdir().expect("outside tempdir");
        let outside = outside_temp.path().join("folder");
        std::fs::create_dir_all(&outside).expect("outside folder");
        std::fs::write(outside.join(".env"), "TOKEN=secret\n").expect("env");
        let outside = outside.canonicalize().expect("canonical outside");

        let decision =
            answer_card_and_finish(&fixture, content_search_request_at(&outside), "reject").await;
        assert_eq!(decision, PermissionDecision::RejectOnce);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_outside_content_search_over_a_folder_containing_the_data_store_is_rejected_after_consent()
     {
        let fixture = Fixture::new(None).await;
        let container = canonical(&fixture.data_container);

        let decision =
            answer_card_and_finish(&fixture, content_search_request_at(&container), "allow").await;
        assert_eq!(decision, PermissionDecision::RejectOnce);
    }

    const REMEMBERED: &str = "cargo test --locked";

    fn shell_request(raw_input: serde_json::Value) -> PermissionRequest {
        PermissionRequest {
            tool_call_id: "exec-1".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "exec-1".to_owned(),
                title: "Run tests".to_owned(),
                name: Some("exec".to_owned()),
                kind: ToolKind::Execute,
                status: ToolStatus::Pending,
                raw_input: Some(raw_input),
                locations: Vec::new(),
            }),
            command: None,
            rule: Some("Exec(cargo)".to_owned()),
            options: offered_options(),
        }
    }

    async fn remembering_fixture() -> Fixture {
        let fixture = Fixture::new(None).await;
        std::fs::create_dir(fixture.worktree.join("sub")).expect("sub");
        let project_id = fixture
            .store
            .reader()
            .expect("reader")
            .task(fixture.task_id)
            .expect("task")
            .expect("task row")
            .project_id;
        fixture
            .store
            .writer()
            .remember_command(project_id, REMEMBERED.to_owned())
            .await
            .expect("remember");
        fixture
    }

    async fn assert_allowed_without_card(fixture: &Fixture, request: PermissionRequest) {
        let decision =
            tokio::time::timeout(Duration::from_secs(5), fixture.permissions.decide(request))
                .await
                .expect("a remembered command waited for a card");
        assert_eq!(decision, PermissionDecision::AllowOnce);
    }

    async fn remember_offer_on_card(
        fixture: &Fixture,
        request: PermissionRequest,
    ) -> Option<String> {
        card_for_rejected_request(fixture, request)
            .await
            .remember_command
    }

    async fn card_for_rejected_request(fixture: &Fixture, request: PermissionRequest) -> Card {
        let described = format!("{request:?}");
        let deciding = fixture.permissions.decide(request);
        tokio::pin!(deciding);
        let mut changes = fixture.store.subscribe_cards();
        let card = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let open = fixture
                    .store
                    .reader()
                    .expect("reader")
                    .open_cards()
                    .expect("cards");
                if let Some(card) = open.into_iter().next() {
                    return card;
                }
                tokio::select! {
                    changed = changes.changed() => changed.expect("card watch closed"),
                    outcome = &mut deciding => {
                        panic!("decided without a card: {outcome:?} for {described}")
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for permission card");
        fixture
            .store
            .writer()
            .answer_decision(card.id, "reject", None)
            .await
            .expect("answer");
        let decision = tokio::time::timeout(Duration::from_secs(5), deciding)
            .await
            .expect("decision");
        assert_eq!(decision, PermissionDecision::RejectOnce);
        card
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_remembered_command_is_allowed_only_as_reported_in_the_worktree() {
        let fixture = remembering_fixture().await;
        let worktree = fixture.worktree.to_string_lossy().into_owned();
        for raw in [
            serde_json::json!({"command":REMEMBERED}),
            serde_json::json!({"command":REMEMBERED,"workdir":worktree}),
            serde_json::json!({"command":REMEMBERED,"cwd":"."}),
            serde_json::json!({"command":REMEMBERED,"description":"Run tests","timeout":1000}),
        ] {
            assert_allowed_without_card(&fixture, shell_request(raw)).await;
        }
        let mut same_in_both = shell_request(serde_json::json!({"command":REMEMBERED}));
        same_in_both.command = Some(REMEMBERED.to_owned());
        assert_allowed_without_card(&fixture, same_in_both).await;
    }

    fn claude_shell_request(command: &str) -> PermissionRequest {
        let mut request = shell_request(serde_json::json!({"command":command}));
        request.rule = None;
        request.tool_call.as_mut().expect("call").name = Some("Bash".to_owned());
        request
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_claude_command_needs_a_report_that_names_the_task_folder() {
        let mut fixture = remembering_fixture().await;
        fixture.permissions.agent = AgentKind::Claude;
        let report = |id: &str, folder: PathBuf| {
            fixture
                .permissions
                .shell_folders
                .report(id.to_owned(), folder);
        };
        let top = fixture.worktree.clone();

        report("exec-1", top.clone());
        assert_allowed_without_card(&fixture, claude_shell_request(REMEMBERED)).await;

        let reported: [&[(&str, PathBuf)]; 5] = [
            &[],
            &[("exec-2", top.clone())],
            &[("exec-1", top.join("sub"))],
            &[("exec-1", fixture.data_container.clone())],
            &[("exec-1", top.clone()), ("exec-1", top.join("sub"))],
        ];
        for reports in reported {
            for (id, folder) in reports {
                report(id, folder.clone());
            }
            let offered = remember_offer_on_card(&fixture, claude_shell_request(REMEMBERED)).await;
            assert_eq!(offered, None, "{reports:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_report_never_replaces_the_exact_match() {
        let mut fixture = remembering_fixture().await;
        fixture.permissions.agent = AgentKind::Claude;
        for command in ["cargo test", "cargo test --locked -p x", "id"] {
            fixture
                .permissions
                .shell_folders
                .report("exec-1".to_owned(), fixture.worktree.clone());
            let offered = remember_offer_on_card(&fixture, claude_shell_request(command)).await;
            assert_eq!(offered.is_some(), command != "id", "{command}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn near_misses_of_a_remembered_command_get_a_card() {
        let fixture = remembering_fixture().await;
        for (command, rememberable) in [
            ("cargo test --locked -p x", true),
            ("cargo test", true),
            ("cargo  test --locked", true),
            ("cargo test --locked ", false),
            (" cargo test --locked", false),
            ("cargo test --locked;", false),
            ("cargo test --locked\n", false),
            ("cargo test --locked\nid", false),
            ("cargo test \"--locked\"", false),
            ("cargo test '--locked'", false),
            ("c\u{430}rgo test --locked", false),
            ("cargo\u{a0}test --locked", false),
        ] {
            let offered = remember_offer_on_card(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
            assert_eq!(
                offered.as_deref(),
                rememberable.then_some(command),
                "{command:?}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unclear_or_changed_requests_for_a_remembered_command_get_a_plain_card() {
        let fixture = remembering_fixture().await;
        let outside = fixture.data_container.to_string_lossy().into_owned();
        for raw in [
            serde_json::json!({"command":["cargo","test","--locked"]}),
            serde_json::json!({"command":["bash","-lc",REMEMBERED]}),
            serde_json::json!({"command":REMEMBERED,"workdir":outside}),
            serde_json::json!({"command":REMEMBERED,"workdir":"sub"}),
            serde_json::json!({"command":REMEMBERED,"workdir":["."]}),
            serde_json::json!({"command":REMEMBERED,"env":{"RUSTC_WRAPPER":"x"}}),
            serde_json::json!({"command":REMEMBERED,"environment":{}}),
            serde_json::json!({"command":REMEMBERED,"run_in_background":true}),
            serde_json::json!({"command":REMEMBERED,"dangerouslyDisableSandbox":true}),
        ] {
            let offered = remember_offer_on_card(&fixture, shell_request(raw.clone())).await;
            assert_eq!(offered, None, "{raw}");
        }

        assert_rejected_without_card(
            &fixture,
            shell_request(serde_json::json!({"command":REMEMBERED,"cwd":".."})),
        )
        .await;

        let plain = || shell_request(serde_json::json!({"command":REMEMBERED}));
        let mut two_reports = plain();
        two_reports.command = Some("cargo test".to_owned());
        let mut only_meta = plain();
        only_meta.command = Some(REMEMBERED.to_owned());
        only_meta.tool_call.as_mut().expect("call").raw_input = None;
        let mut other_tool = plain();
        other_tool.tool_call.as_mut().expect("call").name = Some("mcp__x__run".to_owned());
        let mut other_rule = plain();
        other_rule.rule = Some("mcp__x__run".to_owned());
        let mut other_kind = plain();
        other_kind.tool_call.as_mut().expect("call").kind = ToolKind::Other;
        let mut located_outside = plain();
        located_outside.tool_call.as_mut().expect("call").locations =
            vec![fixture.data_container.clone()];
        for request in [
            two_reports,
            only_meta,
            other_tool,
            other_rule,
            other_kind,
            located_outside,
        ] {
            assert_eq!(remember_offer_on_card(&fixture, request).await, None);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commands_outside_the_known_forms_get_no_remember_choice() {
        let fixture = remembering_fixture().await;
        for command in [
            "rm -rf sub",
            "cp a b",
            "cat .npmrc",
            "printenv",
            "grep -r TOKEN .",
            "npm ci",
            "npm --silent ci",
            "pytest ../../../../other",
        ] {
            let offered = remember_offer_on_card(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
            assert_eq!(offered, None, "{command}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_projects_test_lint_and_build_can_be_remembered_from_the_card() {
        let fixture = remembering_fixture().await;
        for command in [
            "make test",
            "make lint",
            "make build",
            "npm run build:prod",
            "go test ./...",
            "pytest tests/test_a.py::test_one",
        ] {
            let offered = remember_offer_on_card(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
            assert_eq!(offered.as_deref(), Some(command));
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_configured_credential_file_as_argument_gets_a_plain_card() {
        let fixture = Fixture::new(Some("registry.conf")).await;
        let request =
            shell_request(serde_json::json!({"command":"./scripts/test.sh --file=registry.conf"}));
        assert_eq!(remember_offer_on_card(&fixture, request).await, None);
    }

    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_remembered_command_whose_path_now_links_elsewhere_is_not_allowed() {
        let fixture = remembering_fixture().await;
        let project_id = fixture
            .store
            .reader()
            .expect("reader")
            .projects()
            .expect("projects")[0]
            .id;
        for command in ["./sub/outside.sh", "./sub/secret.sh"] {
            fixture
                .store
                .writer()
                .remember_command(project_id, command.to_owned())
                .await
                .expect("remember");
        }
        let outside = fixture.data_container.join("outside.sh");
        std::fs::write(&outside, "").expect("outside");
        std::os::unix::fs::symlink(&outside, fixture.worktree.join("sub/outside.sh"))
            .expect("outside link");
        let secret = fixture.worktree.join(".env");
        std::fs::write(&secret, "TOKEN=secret\n").expect("env");
        std::os::unix::fs::symlink(&secret, fixture.worktree.join("sub/secret.sh"))
            .expect("secret link");

        let offered = remember_offer_on_card(
            &fixture,
            shell_request(serde_json::json!({"command":"./sub/outside.sh"})),
        )
        .await;
        assert_eq!(offered, None);
        for command in ["./sub/secret.sh", "cat .env", "cat ./.env"] {
            assert_rejected_without_card(
                &fixture,
                shell_request(serde_json::json!({"command":command})),
            )
            .await;
        }
    }
}

#[cfg(test)]
mod builder_glob_tests {
    use std::ffi::OsString;
    use std::path::PathBuf;

    use crewdeck_acp::{ToolCallInfo, ToolKind, ToolStatus};

    use super::{Access, content_scan_plan, search_targets};
    use crate::read_scope::ReadScope;

    fn scope(root: &std::path::Path, user: &str) -> ReadScope {
        let home = root.join("home");
        let data = root.join("data");
        let worktree = data.join("worktrees/task");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&worktree).expect("worktree");
        let user = OsString::from(user);
        ReadScope::new(&worktree, &data, Some(home), move |key| {
            (key == "USER").then(|| user.clone())
        })
    }

    fn glob_call(query: &str) -> ToolCallInfo {
        ToolCallInfo {
            tool_call_id: "glob".to_owned(),
            title: format!("Find files matching `{query}`"),
            name: Some("glob".to_owned()),
            kind: ToolKind::Search,
            status: ToolStatus::Pending,
            raw_input: Some(serde_json::json!({"query":query})),
            locations: Vec::new(),
        }
    }

    #[test]
    fn the_current_users_tilde_glob_prefix_reaches_home_secret_classification() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        let targets = search_targets(&glob_call("~mitu/.ssh/*"), &scope).expect("targets");

        assert!(!targets.unproven);
        let target = targets.targets.last().expect("tilde target");
        assert!(matches!(scope.classify(target), (Access::Secret, _)));
    }

    #[test]
    fn another_users_tilde_glob_prefix_is_unproven() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        let targets = search_targets(&glob_call("~other/.ssh/*"), &scope).expect("targets");

        assert!(targets.unproven);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_backslash_escaped_parent_glob_prefix_is_unproven() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        let targets = search_targets(&glob_call("\\.\\./*"), &scope).expect("targets");

        assert!(targets.unproven);
    }

    #[cfg(not(windows))]
    #[test]
    fn a_backslash_escaped_parent_after_a_wildcard_is_unproven() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        for query in ["*/\\.\\./\\.\\./*", "src/*/.\\./x", "*/\\.."] {
            let targets = search_targets(&glob_call(query), &scope).expect("targets");

            assert!(targets.unproven, "{query}");
        }
    }

    #[test]
    fn a_bracketed_parent_after_a_wildcard_is_unproven() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        for query in ["*/[.][.]/*", "*/[!a][.]/*", "*/.[--0]/*", "*/[]a.][.]/*"] {
            let targets = search_targets(&glob_call(query), &scope).expect("targets");

            assert!(targets.unproven, "{query}");
        }
    }

    #[test]
    fn a_wildcard_glob_without_a_parent_component_stays_confined() {
        let temp = tempfile::tempdir().expect("tempdir");
        let scope = scope(temp.path(), "mitu");
        for query in [
            "**/*.rs",
            "*/.../*",
            "*/.a/*",
            "*/[!.][.]/*",
            "*/[a][.]/*",
            "*/.[a-c]/*",
            "*/[.",
        ] {
            let targets = search_targets(&glob_call(query), &scope).expect("targets");

            assert!(!targets.unproven, "{query}");
        }
    }

    #[test]
    fn a_network_content_search_target_is_unproven_without_a_scan_root() {
        let plan = content_scan_plan(&[(Access::Outside, PathBuf::from("/net/fileserver/share"))]);

        assert!(plan.unproven);
        assert!(plan.roots.is_empty());
    }
}

#[cfg(test)]
mod reviewer_tests {
    use std::path::{Path, PathBuf};

    use crewdeck_acp::{
        OfferedOption, PermissionOptionKind, PermissionRequest, ToolCallInfo, ToolKind, ToolStatus,
    };

    use super::{PermissionDecision, PermissionHandler, ReviewerPermissions};

    struct Checkout {
        root: PathBuf,
        outside: PathBuf,
        _temp: tempfile::TempDir,
    }

    fn checkout() -> Checkout {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("checkout");
        std::fs::create_dir(&root).expect("checkout");
        std::fs::write(root.join("file.rs"), "fn main() {}\n").expect("inside file");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "outside\n").expect("outside file");
        let root = root.canonicalize().expect("canonical checkout");
        let outside = outside.canonicalize().expect("canonical outside");
        Checkout {
            root,
            outside,
            _temp: temp,
        }
    }

    fn reviewer(root: &Path) -> ReviewerPermissions {
        ReviewerPermissions::new("crewdeck", root, root, root)
    }

    fn request(kind: ToolKind, command: Option<&str>) -> PermissionRequest {
        PermissionRequest {
            tool_call_id: "call".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "call".to_owned(),
                title: "call".to_owned(),
                name: None,
                kind,
                status: ToolStatus::InProgress,
                raw_input: None,
                locations: vec![],
            }),
            command: command.map(str::to_owned),
            rule: None,
            options: vec![OfferedOption {
                id: "allow".to_owned(),
                name: "Allow once".to_owned(),
                kind: PermissionOptionKind::AllowOnce,
            }],
        }
    }

    fn locate(mut request: PermissionRequest, location: PathBuf) -> PermissionRequest {
        request.tool_call.as_mut().expect("tool call").locations = vec![location];
        request
    }

    async fn decision(
        permissions: &ReviewerPermissions,
        kind: ToolKind,
        command: Option<&str>,
    ) -> PermissionDecision {
        permissions.decide(request(kind, command)).await
    }

    #[tokio::test]
    async fn a_reviewer_is_refused_a_command_a_builder_could_remember() {
        let fixture = checkout();
        let mut request = request(ToolKind::Execute, Some("cargo test --locked"));
        request.rule = Some("Exec(cargo)".to_owned());
        request.tool_call.as_mut().expect("tool call").raw_input =
            Some(serde_json::json!({"command":"cargo test --locked"}));
        assert_eq!(
            reviewer(&fixture.root).decide(request).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn the_reviewers_own_report_status_tool_is_allowed() {
        let fixture = checkout();
        let mut request = request(ToolKind::Other, None);
        request.rule = Some("mcp__crewdeck__report_status".to_owned());

        assert_eq!(
            reviewer(&fixture.root).decide(request).await,
            PermissionDecision::AllowOnce
        );
    }

    #[tokio::test]
    async fn read_search_and_think_are_allowed_inside_the_checkout() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        let inside = fixture.root.join("file.rs");
        let read = locate(request(ToolKind::Read, None), inside.clone());
        assert_eq!(
            permissions.decide(read).await,
            PermissionDecision::AllowOnce
        );
        let search = locate(request(ToolKind::Search, None), inside);
        assert_eq!(
            permissions.decide(search).await,
            PermissionDecision::AllowOnce
        );
        assert_eq!(
            decision(&permissions, ToolKind::Think, None).await,
            PermissionDecision::AllowOnce
        );
        assert_eq!(
            decision(&permissions, ToolKind::Search, None).await,
            PermissionDecision::RejectOnce,
            "a search without a location cannot be proven confined"
        );
    }

    #[tokio::test]
    async fn read_and_search_locations_outside_the_checkout_are_rejected() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for kind in [ToolKind::Read, ToolKind::Search] {
            let outside = locate(request(kind, None), fixture.outside.clone());
            assert_eq!(
                permissions.decide(outside).await,
                PermissionDecision::RejectOnce,
                "{kind:?} outside"
            );
            let escape = locate(request(kind, None), fixture.root.join("../outside.txt"));
            assert_eq!(
                permissions.decide(escape).await,
                PermissionDecision::RejectOnce,
                "{kind:?} escape"
            );
        }
        assert_eq!(
            decision(&permissions, ToolKind::Read, None).await,
            PermissionDecision::RejectOnce,
            "a read without a location cannot be proven confined"
        );
    }

    #[tokio::test]
    async fn a_read_whose_raw_input_names_a_home_secret_is_rejected_even_when_locations_are_inside()
    {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        let secret = dirs::home_dir().expect("home").join(".ssh/id_rsa");
        let mut request = locate(request(ToolKind::Read, None), PathBuf::from("src/main.rs"));
        request.tool_call.as_mut().expect("tool call").raw_input = Some(serde_json::json!({
            "file_path": secret.to_string_lossy(),
        }));

        assert_eq!(
            permissions.decide(request).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn a_file_name_search_whose_pattern_can_leave_the_checkout_is_rejected() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for (pattern, expected) in [
            ("**/*.rs", PermissionDecision::AllowOnce),
            ("src/*.{ts,tsx}", PermissionDecision::AllowOnce),
            ("/etc/*", PermissionDecision::RejectOnce),
            ("~/.ssh/*", PermissionDecision::RejectOnce),
            ("../*", PermissionDecision::RejectOnce),
            ("*/../../*", PermissionDecision::RejectOnce),
            ("*/[.][.]/*", PermissionDecision::RejectOnce),
            ("{/etc,src}/*", PermissionDecision::RejectOnce),
            ("{..,src}/*", PermissionDecision::RejectOnce),
        ] {
            let mut request = request(ToolKind::Search, None);
            let call = request.tool_call.as_mut().expect("tool call");
            call.name = Some("Glob".to_owned());
            call.raw_input = Some(serde_json::json!({
                "pattern": pattern,
                "path": fixture.root.to_string_lossy(),
            }));
            assert_eq!(permissions.decide(request).await, expected, "{pattern}");
        }
    }

    #[cfg(unix)]
    #[expect(
        clippy::join_absolute_paths,
        reason = "the test intentionally creates a Unix file name shaped like a Windows UNC path"
    )]
    #[tokio::test]
    async fn windows_unc_names_are_rejected_even_when_they_name_a_local_file() {
        let fixture = checkout();
        let local_unc = fixture.root.join("\\\\evil\\share");
        std::fs::write(&local_unc, "local\n").expect("local UNC-named file");
        let permissions = reviewer(&fixture.root);
        let read = locate(
            request(ToolKind::Read, None),
            PathBuf::from("\\\\evil\\share"),
        );

        assert_eq!(
            permissions.decide(read).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn only_report_status_is_auto_approved_among_the_crewdeck_tools() {
        let fixture = checkout();
        for (tool, expected) in [
            ("report_status", PermissionDecision::AllowOnce),
            ("read_task", PermissionDecision::RejectOnce),
            ("post_card", PermissionDecision::RejectOnce),
        ] {
            let mut request = request(ToolKind::Other, None);
            request.rule = Some(format!("mcp__crewdeck__{tool}"));
            assert_eq!(
                reviewer(&fixture.root).decide(request).await,
                expected,
                "{tool}"
            );
        }
    }

    #[tokio::test]
    async fn relative_reads_resolve_against_the_controlled_workspace_not_the_checkout() {
        let temp = tempfile::tempdir().expect("tempdir");
        let checkout = temp.path().join("checkout");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&checkout).expect("checkout");
        std::fs::create_dir(&workspace).expect("workspace");
        std::fs::write(checkout.join("file.rs"), "fn main() {}\n").expect("inside file");
        let permissions = ReviewerPermissions::new("crewdeck", &checkout, &workspace, &checkout);

        let relative = locate(request(ToolKind::Read, None), PathBuf::from("file.rs"));
        assert_eq!(
            permissions.decide(relative).await,
            PermissionDecision::RejectOnce
        );
        let absolute = locate(request(ToolKind::Read, None), checkout.join("file.rs"));
        assert_eq!(
            permissions.decide(absolute).await,
            PermissionDecision::AllowOnce
        );
    }

    #[tokio::test]
    async fn the_review_diff_file_is_readable_outside_the_checkout() {
        let temp = tempfile::tempdir().expect("tempdir");
        let checkout = temp.path().join("checkout");
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&checkout).expect("checkout");
        std::fs::create_dir(&workspace).expect("workspace");
        let diff = temp.path().join("review.diff");
        std::fs::write(&diff, "diff\n").expect("diff");
        let outside = temp.path().join("outside.txt");
        std::fs::write(&outside, "outside\n").expect("outside");
        let permissions = ReviewerPermissions::new("crewdeck", &checkout, &workspace, &diff);

        let read_diff = locate(
            request(ToolKind::Read, None),
            diff.canonicalize().expect("diff"),
        );
        assert_eq!(
            permissions.decide(read_diff).await,
            PermissionDecision::AllowOnce
        );
        let read_outside = locate(
            request(ToolKind::Read, None),
            outside.canonicalize().expect("outside"),
        );
        assert_eq!(
            permissions.decide(read_outside).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn web_research_rules_are_rejected_even_when_they_look_like_searches() {
        let fixture = checkout();
        for rule in ["web_search", "webfetch", "fetch"] {
            let mut request = request(ToolKind::Search, None);
            request.rule = Some(rule.to_owned());
            assert_eq!(
                reviewer(&fixture.root).decide(request).await,
                PermissionDecision::RejectOnce,
                "{rule}"
            );
        }
    }

    #[tokio::test]
    async fn every_shell_command_is_rejected() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for command in [
            "git diff base head",
            "git status --short",
            "cat file.rs",
            "ls -la",
            "cat ../outside.txt",
            "git diff --out''put=patch",
            "git diff --out*",
            "rm file.rs",
        ] {
            assert_eq!(
                decision(&permissions, ToolKind::Execute, Some(command)).await,
                PermissionDecision::RejectOnce,
                "{command}"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_inside_the_checkout_pointing_outside_is_rejected() {
        let fixture = checkout();
        std::os::unix::fs::symlink(&fixture.outside, fixture.root.join("linked.txt"))
            .expect("symlink");
        let read = locate(
            request(ToolKind::Read, None),
            fixture.root.join("linked.txt"),
        );
        assert_eq!(
            reviewer(&fixture.root).decide(read).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn writes_are_rejected() {
        let fixture = checkout();
        assert_eq!(
            decision(&reviewer(&fixture.root), ToolKind::Edit, None).await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn nothing_is_allowed_without_an_allow_once_option() {
        let fixture = checkout();
        let mut request = request(ToolKind::Think, None);
        request.options.clear();
        assert_eq!(
            reviewer(&fixture.root).decide(request).await,
            PermissionDecision::RejectOnce
        );
    }
}
