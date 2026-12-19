use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crewdeck_acp::{
    PermissionDecision, PermissionHandler, PermissionOptionKind, PermissionRequest, ToolKind,
};
use crewdeck_store::Store;
use crewdeck_types::{AgentSessionId, CardId, CardShape, DecisionOption};

pub(crate) const PERMISSION_WITHDRAWN: &str = "the permission request was withdrawn";
pub(crate) const PERMISSION_ENDED_AT_STOP: &str =
    "This request ended when crewdeck stopped; the crewmate will ask again if it still needs this";
pub(crate) const PERMISSION_ENDED_WITH_CREWMATE: &str = "This request ended when the crewmate stopped; the crewmate will ask again if it still needs this";

pub(crate) struct ReviewerPermissions {
    own_tool_rules: Vec<String>,
    checkout: PathBuf,
}

impl ReviewerPermissions {
    pub(crate) fn new(own_server: &str, checkout: &Path) -> Self {
        let own_tool_rules = crewdeck_mcp::crew_tool_names()
            .into_iter()
            .map(|tool| format!("mcp__{own_server}__{tool}"))
            .collect();
        let checkout = checkout
            .canonicalize()
            .unwrap_or_else(|_| checkout.to_path_buf());
        Self {
            own_tool_rules,
            checkout,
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
        let own_tool = request
            .rule
            .as_deref()
            .is_some_and(|rule| self.own_tool_rules.iter().any(|own| own == rule));
        let read_tool = request
            .tool_call
            .as_ref()
            .is_some_and(|call| match call.kind {
                ToolKind::Think => true,
                ToolKind::Read => {
                    !call.locations.is_empty() && self.locations_confined(&call.locations)
                }
                ToolKind::Search => self.locations_confined(&call.locations),
                _ => false,
            });
        if own_tool || read_tool || read_only_execute(request, &self.checkout) {
            PermissionDecision::AllowOnce
        } else {
            PermissionDecision::RejectOnce
        }
    }

    fn locations_confined(&self, locations: &[PathBuf]) -> bool {
        locations
            .iter()
            .all(|location| confined_path(&self.checkout, location))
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

fn confined_path(checkout: &Path, path: &Path) -> bool {
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        checkout.join(path)
    };
    if let Ok(candidate) = candidate.canonicalize() {
        return candidate.starts_with(checkout);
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
    candidate.starts_with(checkout)
}

fn canonicalize_lenient(path: &Path) -> Option<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        if let Ok(mut canonical) = existing.canonicalize() {
            for part in missing.iter().rev() {
                canonical.push(part);
            }
            return Some(canonical);
        }
        missing.push(existing.file_name()?.to_os_string());
        if !existing.pop() {
            return None;
        }
    }
}

fn read_only_execute(request: &PermissionRequest, checkout: &Path) -> bool {
    if !request
        .tool_call
        .as_ref()
        .is_some_and(|call| call.kind == ToolKind::Execute)
    {
        return false;
    }
    let Some(command) = request.command.as_deref() else {
        return false;
    };
    if command.chars().any(|ch| {
        matches!(
            ch,
            ';' | '|'
                | '&'
                | '<'
                | '>'
                | '$'
                | '\\'
                | '`'
                | '('
                | ')'
                | '{'
                | '}'
                | '\n'
                | '\r'
                | '\''
                | '"'
                | '*'
                | '?'
                | '['
                | ']'
                | '~'
                | '!'
                | '#'
                | '%'
                | '^'
        )
    }) {
        return false;
    }
    let parts = command.split_whitespace().collect::<Vec<_>>();
    let Some(program) = parts.first() else {
        return false;
    };
    if matches!(*program, "ls" | "cat" | "head" | "tail" | "wc") {
        return simple_read_command(program, &parts[1..], checkout);
    }
    if *program != "git" {
        return false;
    }
    let Some(subcommand) = parts.get(1) else {
        return false;
    };
    if !matches!(
        *subcommand,
        "diff"
            | "log"
            | "show"
            | "status"
            | "blame"
            | "ls-files"
            | "rev-parse"
            | "merge-base"
            | "cat-file"
            | "grep"
    ) {
        return false;
    }
    !parts.iter().skip(2).any(|part| {
        part.starts_with("--output")
            || part.starts_with("-O")
            || part.starts_with("--open-files-in-pager")
            || part.starts_with("--ext-diff")
            || part.starts_with("--textconv")
            || part.starts_with("--filters")
    }) && git_args_confined(&parts[2..], checkout)
}

fn simple_read_command(program: &str, args: &[&str], checkout: &Path) -> bool {
    let mut skip_value = false;
    let mut operands_only = false;
    for arg in args {
        if skip_value {
            skip_value = false;
            continue;
        }
        if !operands_only && *arg == "--" {
            operands_only = true;
            continue;
        }
        if !operands_only && arg.starts_with('-') {
            if matches!(program, "head" | "tail")
                && matches!(*arg, "-n" | "--lines" | "-c" | "--bytes")
            {
                skip_value = true;
            }
            if program == "wc" && arg.starts_with("--files0-from") {
                return false;
            }
            continue;
        }
        if !confined_path(checkout, Path::new(arg)) {
            return false;
        }
    }
    true
}

fn git_args_confined(args: &[&str], checkout: &Path) -> bool {
    let mut paths_only = false;
    for arg in args {
        if !paths_only && *arg == "--" {
            paths_only = true;
            continue;
        }
        if paths_only {
            if !confined_path(checkout, Path::new(arg)) {
                return false;
            }
            continue;
        }
        if arg.starts_with('-') {
            if let Some((_, value)) = arg.split_once('=')
                && !git_operand_confined(value, checkout)
            {
                return false;
            }
            continue;
        }
        if !git_operand_confined(arg, checkout) {
            return false;
        }
    }
    true
}

fn git_operand_confined(operand: &str, checkout: &Path) -> bool {
    if operand.is_empty() {
        return false;
    }
    let path = Path::new(operand);
    let present = checkout.join(path).symlink_metadata().is_ok();
    if path.is_absolute() || operand.starts_with('.') || operand.contains('/') || present {
        return confined_path(checkout, path);
    }
    true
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

    async fn decide_inner(&self, request: PermissionRequest) -> PermissionDecision {
        let offered_allow = request.options.iter().any(|option| {
            option.kind == PermissionOptionKind::AllowOnce
                && self.allow_once.iter().any(|allowed| allowed == &option.id)
                && !self
                    .forbidden
                    .iter()
                    .any(|forbidden| forbidden == &option.id)
        });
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
        let body = permission_body(&request);
        let card_id = CardId::new();
        let mut expiry = ExpireGuard::new(
            Arc::clone(&self.store),
            card_id,
            Arc::clone(&self.shutting_down),
        );
        let card = self
            .store
            .writer()
            .request_permission_card(self.session_id, card_id, title, body, options)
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

fn permission_title(request: &PermissionRequest) -> String {
    let detail = request
        .command
        .as_deref()
        .or_else(|| request.tool_call.as_ref().map(|call| call.title.as_str()))
        .unwrap_or(request.tool_call_id.as_str());
    let title = format!("Permission: {}", single_line(detail, 200));
    single_line(&title, 200)
}

fn single_line(input: &str, max_chars: usize) -> String {
    let cleaned: String = input
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_chars).collect()
}

fn permission_body(request: &PermissionRequest) -> String {
    let mut rows = Vec::new();
    if let Some(call) = &request.tool_call {
        rows.push(format!(
            "Tool: {}",
            escape_html(&format!("{:?}", call.kind).to_lowercase())
        ));
        rows.push(format!("Title: {}", escape_html(&call.title)));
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
    if let Some(command) = &request.command {
        rows.push(format!("Command: {}", escape_html(command)));
    }
    if let Some(rule) = &request.rule {
        rows.push(format!("Rule: {}", escape_html(rule)));
    }
    if rows.is_empty() {
        rows.push(format!("Tool call: {}", escape_html(&request.tool_call_id)));
    }
    format!(
        "<dl><dt>Permission request</dt><dd>{}</dd></dl>",
        rows.join("<br>")
    )
}

fn escape_html(input: &str) -> String {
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
        ReviewerPermissions::new("crewdeck", root)
    }

    fn request(kind: ToolKind, command: Option<&str>) -> PermissionRequest {
        PermissionRequest {
            tool_call_id: "call".to_owned(),
            tool_call: Some(ToolCallInfo {
                tool_call_id: "call".to_owned(),
                title: "call".to_owned(),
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
            PermissionDecision::AllowOnce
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
    async fn crewdeck_tools_are_allowed() {
        let fixture = checkout();
        let mut request = request(ToolKind::Other, None);
        request.rule = Some("mcp__crewdeck__report_status".to_owned());
        assert_eq!(
            reviewer(&fixture.root).decide(request).await,
            PermissionDecision::AllowOnce
        );
    }

    #[tokio::test]
    async fn read_only_git_commands_are_allowed() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for command in [
            "git diff base head",
            "git log --oneline",
            "git show head",
            "git status --short",
            "git blame file.rs",
            "git diff base head -- file.rs",
            "git diff base head -- deleted.rs",
            "git diff origin/main...head",
            "git show base:src/deleted.rs",
            "git ls-files",
            "git rev-parse HEAD",
            "git merge-base a b",
            "git cat-file -p HEAD",
            "git grep needle",
        ] {
            assert_eq!(
                decision(&permissions, ToolKind::Execute, Some(command)).await,
                PermissionDecision::AllowOnce,
                "{command}"
            );
        }
    }

    #[tokio::test]
    async fn simple_read_commands_are_allowed_inside_the_checkout() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for command in [
            "ls -la",
            "cat file.rs",
            "head -20 file.rs",
            "head -n 1 file.rs",
            "tail file.rs",
            "tail --lines 1 file.rs",
            "wc -l file.rs",
        ] {
            assert_eq!(
                decision(&permissions, ToolKind::Execute, Some(command)).await,
                PermissionDecision::AllowOnce,
                "{command}"
            );
        }
    }

    #[tokio::test]
    async fn shell_reads_outside_the_checkout_are_rejected() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for command in [
            "cat ../outside.txt",
            "head ../outside.txt",
            "wc -l ../outside.txt",
            "ls ..",
        ] {
            assert_eq!(
                decision(&permissions, ToolKind::Execute, Some(command)).await,
                PermissionDecision::RejectOnce,
                "{command}"
            );
        }
        let absolute = format!("cat {}", fixture.outside.display());
        assert_eq!(
            decision(&permissions, ToolKind::Execute, Some(&absolute)).await,
            PermissionDecision::RejectOnce
        );
    }

    #[cfg(unix)]
    fn link_file(original: &Path, link: &Path) {
        std::os::unix::fs::symlink(original, link).expect("symlink");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_inside_the_checkout_pointing_outside_is_rejected() {
        let fixture = checkout();
        link_file(&fixture.outside, &fixture.root.join("linked.txt"));
        let permissions = reviewer(&fixture.root);
        assert_eq!(
            decision(&permissions, ToolKind::Execute, Some("cat linked.txt")).await,
            PermissionDecision::RejectOnce
        );
        let read = locate(
            request(ToolKind::Read, None),
            fixture.root.join("linked.txt"),
        );
        assert_eq!(
            permissions.decide(read).await,
            PermissionDecision::RejectOnce
        );

        let outside_dir = fixture.outside.with_file_name("outside-dir");
        std::fs::create_dir(&outside_dir).expect("outside dir");
        link_file(&outside_dir, &fixture.root.join("linked-dir"));
        assert_eq!(
            decision(
                &permissions,
                ToolKind::Execute,
                Some("cat linked-dir/../outside.txt")
            )
            .await,
            PermissionDecision::RejectOnce
        );
    }

    #[tokio::test]
    async fn writes_shell_constructs_shell_expansion_and_unsafe_git_options_are_rejected() {
        let fixture = checkout();
        let permissions = reviewer(&fixture.root);
        for command in [
            "git diff head > out",
            "git diff head; rm x",
            "git commit -m x",
            "git diff --output out",
            "git diff -O out",
            "git diff --ext-diff",
            "git diff --textconv",
            "git cat-file --filters HEAD",
            "git diff --out''put=patch",
            "git diff --out*",
            "git diff --out?",
            "git diff --out[put]",
            "git diff --out~",
            "git diff --out%^put=patch",
            "git log $(pwd)",
            "git diff --no-index ../outside.txt file.rs",
            "git blame --contents ../outside.txt file.rs",
            "rm file.rs",
        ] {
            assert_eq!(
                decision(&permissions, ToolKind::Execute, Some(command)).await,
                PermissionDecision::RejectOnce,
                "{command}"
            );
        }
        assert_eq!(
            decision(&permissions, ToolKind::Edit, None).await,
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
