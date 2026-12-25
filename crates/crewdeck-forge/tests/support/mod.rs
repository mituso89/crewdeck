use std::fs;
use std::path::Path;

pub fn install_fake_gh(gh_dir: &Path, state_path: &Path, log_path: &Path) {
    let binary = env!("CARGO_BIN_EXE_crewdeck-fake-gh");
    #[cfg(windows)]
    {
        fs::copy(binary, gh_dir.join("gh.exe")).unwrap();
        fs::write(
            gh_dir.join("crewdeck-fake-gh-config.json"),
            serde_json::to_string_pretty(&serde_json::json!({
                "state": state_path,
                "log": log_path
            }))
            .unwrap(),
        )
        .unwrap();
    }
    #[cfg(not(windows))]
    {
        let wrapper = gh_dir.join("gh");
        fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nexec {} --state {} --log {} \"$@\"\n",
                shell_quote(binary),
                shell_quote(&state_path.to_string_lossy()),
                shell_quote(&log_path.to_string_lossy())
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
}

#[cfg(not(windows))]
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}
