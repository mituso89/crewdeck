use std::sync::OnceLock;

pub fn fake_agent_path() -> std::path::PathBuf {
    static PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let exe = std::env::current_exe().unwrap();
        let exe_dir = exe.parent().unwrap();
        let profile_dir = if exe_dir.file_name().is_some_and(|name| name == "deps") {
            exe_dir.parent().unwrap()
        } else if exe_dir.file_name().is_some_and(|name| name == "out") {
            exe_dir.ancestors().nth(4).unwrap()
        } else {
            exe_dir.parent().and_then(std::path::Path::parent).unwrap()
        };
        let binary = profile_dir.join(format!(
            "crewdeck-fake-acp-agent{}",
            std::env::consts::EXE_SUFFIX
        ));
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(std::path::Path::parent)
            .unwrap();
        let mut args = vec![
            "build",
            "--locked",
            "-p",
            "crewdeck-acp",
            "--bin",
            "crewdeck-fake-acp-agent",
        ];
        let profile = profile_dir
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        if profile != "debug" {
            args.push("--profile");
            args.push(&profile);
        }
        let status = std::process::Command::new(
            std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned()),
        )
        .current_dir(workspace)
        .args(&args)
        .status()
        .unwrap();
        assert!(status.success(), "fake agent build failed");
        binary
    })
    .clone()
}
