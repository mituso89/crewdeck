use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use crate::group_output::group_output;

const DEVIN_AUTH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevinAuthStatus {
    SignedIn,
    SignedOut,
    CheckFailed,
}

pub async fn devin_auth_status(program: &Path, path: &str) -> DevinAuthStatus {
    let mut command = tokio::process::Command::new(program);
    command
        .args(["auth", "status"])
        .env("PATH", path)
        .stdin(Stdio::null());
    let output = match tokio::time::timeout(DEVIN_AUTH_TIMEOUT, group_output(&mut command)).await {
        Ok(Ok(output)) => output,
        Ok(Err(_)) | Err(_) => return DevinAuthStatus::CheckFailed,
    };
    parse_devin_auth_status(
        output.status.success(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    )
}

fn parse_devin_auth_status(success: bool, stdout: &str, stderr: &str) -> DevinAuthStatus {
    let text = format!("{stdout}\n{stderr}").to_lowercase();
    if reports_signed_out(&text) {
        return DevinAuthStatus::SignedOut;
    }
    if success && text.contains("logged in") && reports_logged_in_user(&text) {
        return DevinAuthStatus::SignedIn;
    }
    DevinAuthStatus::CheckFailed
}

pub(crate) fn reports_signed_out(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "not logged in",
        "authentication required",
        "invalid token",
        "try logging out and logging in again",
        "devin auth login",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}

fn reports_logged_in_user(text: &str) -> bool {
    let field = |key: &str| {
        text.lines().any(|line| {
            line.trim()
                .strip_prefix(key)
                .and_then(|rest| rest.strip_prefix(':'))
                .is_some_and(|value| !value.trim().is_empty())
        })
    };
    field("user") || field("name") || field("email")
}

#[cfg(test)]
mod tests {
    use super::{DevinAuthStatus, parse_devin_auth_status};

    #[test]
    fn signed_in_output_reports_a_logged_in_user() {
        let stdout = "Logged in (via Devin).\n\nCredentials:\n  File: /home/u/credentials.toml\n\nUser:\n  Name: Example User\n  Email: user@example.com\n";

        assert_eq!(
            parse_devin_auth_status(true, stdout, ""),
            DevinAuthStatus::SignedIn
        );
    }

    #[test]
    fn sso_signed_in_output_reports_a_logged_in_user() {
        let stdout =
            "Auth mode: SSO\nStatus: logged in\nUser: example\nToken expires at 2026-03-02\n";

        assert_eq!(
            parse_devin_auth_status(true, stdout, ""),
            DevinAuthStatus::SignedIn
        );
    }

    #[test]
    fn not_logged_in_output_is_not_signed_in_even_with_a_zero_exit() {
        assert_eq!(
            parse_devin_auth_status(true, "Not logged in. Run devin auth login.", ""),
            DevinAuthStatus::SignedOut
        );
    }

    #[test]
    fn not_logged_in_output_is_not_signed_in_with_a_nonzero_exit() {
        assert_eq!(
            parse_devin_auth_status(false, "", "Status: not logged in (expired)"),
            DevinAuthStatus::SignedOut
        );
    }

    #[test]
    fn unrecognized_output_is_a_check_failure() {
        assert_eq!(
            parse_devin_auth_status(true, "the daemon is unavailable", ""),
            DevinAuthStatus::CheckFailed
        );
    }

    #[test]
    fn a_nonzero_signed_in_shape_is_a_check_failure() {
        assert_eq!(
            parse_devin_auth_status(false, "Logged in\nUser: example", ""),
            DevinAuthStatus::CheckFailed
        );
    }

    #[test]
    fn a_logged_in_line_without_a_user_is_a_check_failure() {
        assert_eq!(
            parse_devin_auth_status(true, "Logged in\nUser:\n", ""),
            DevinAuthStatus::CheckFailed
        );
    }

    #[test]
    fn a_relogin_directive_is_signed_out_even_with_a_zero_exit() {
        let stdout = "Failed to load credentials: unknown field `token`\nRun `devin auth login` to (re-)authenticate.\n";

        assert_eq!(
            parse_devin_auth_status(true, stdout, ""),
            DevinAuthStatus::SignedOut
        );
    }

    #[test]
    fn a_refused_stored_token_is_not_signed_in() {
        let stdout = "Logged in (via Devin).\n\nAuthentication required: invalid token\nTry logging out and logging in again.\n";

        assert_eq!(
            parse_devin_auth_status(true, stdout, ""),
            DevinAuthStatus::SignedOut
        );
    }
}
