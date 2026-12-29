use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use crewdeck_process::session_output;
#[cfg(unix)]
use tokio::sync::OnceCell;

use crate::AgentProfile;

#[cfg(unix)]
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(unix)]
static LOGIN_SHELL_PATH: OnceCell<OsString> = OnceCell::const_new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchResolution {
    pub program: PathBuf,
    pub path_env: String,
}

pub async fn resolve_launch(profile: &AgentProfile) -> Result<LaunchResolution, PathBuf> {
    let companions = companion_programs(&profile.launch.program);
    resolve_programs(&profile.launch.program, &companions).await
}

pub async fn command_search_path(program: &str) -> Option<OsString> {
    resolve_programs(Path::new(program), &[])
        .await
        .ok()
        .map(|resolution| resolution.path_env.into())
}

pub async fn resolve_command(program: &Path) -> Result<LaunchResolution, PathBuf> {
    resolve_programs_from(
        program,
        &companion_programs(program),
        std::env::var_os("PATH").as_deref(),
        cached_login_shell_path().await.as_deref(),
        &known_install_dirs(),
    )
}

pub(crate) fn is_npx(program: &Path) -> bool {
    program
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| {
            let name = name.to_ascii_lowercase();
            name == "npx" || name == "npx.cmd" || name == "npx.exe"
        })
}

fn companion_programs(program: &Path) -> Vec<PathBuf> {
    if is_npx(program) {
        vec![PathBuf::from("node")]
    } else {
        Vec::new()
    }
}

async fn resolve_programs(
    main_program: &Path,
    companion_programs: &[PathBuf],
) -> Result<LaunchResolution, PathBuf> {
    let inherited = std::env::var_os("PATH");
    let programs = std::iter::once(main_program)
        .chain(companion_programs.iter().map(|program| program.as_path()));
    let missing = needs_fallback_lookup(programs, inherited.as_deref());
    let login = if missing {
        cached_login_shell_path().await
    } else {
        None
    };
    let install_dirs = if missing {
        known_install_dirs()
    } else {
        Vec::new()
    };
    resolve_programs_from(
        main_program,
        companion_programs,
        inherited.as_deref(),
        login.as_deref(),
        &install_dirs,
    )
}

fn needs_fallback_lookup<P, I>(programs: I, inherited: Option<&OsStr>) -> bool
where
    P: AsRef<Path>,
    I: IntoIterator<Item = P>,
{
    programs.into_iter().any(|program| {
        let program = program.as_ref();
        program.components().count() == 1
            && inherited
                .and_then(|paths| search_path(program, paths))
                .is_none()
    })
}

fn resolve_programs_from(
    main_program: &Path,
    companion_programs: &[PathBuf],
    inherited: Option<&OsStr>,
    login: Option<&OsStr>,
    install_dirs: &[PathBuf],
) -> Result<LaunchResolution, PathBuf> {
    let main = resolve_one(main_program, inherited, login, install_dirs)?;
    let mut resolved = vec![main.clone()];
    for program in companion_programs {
        resolved.push(resolve_one(program, inherited, login, install_dirs)?);
    }
    let path = launch_path(&resolved, login, inherited)
        .to_string_lossy()
        .into_owned();
    Ok(LaunchResolution {
        program: main,
        path_env: path,
    })
}

fn resolve_one(
    program: &Path,
    inherited: Option<&OsStr>,
    login: Option<&OsStr>,
    install_dirs: &[PathBuf],
) -> Result<PathBuf, PathBuf> {
    if program.components().count() > 1 {
        return if launchable(program) {
            Ok(absolutize(program))
        } else {
            Err(program.to_path_buf())
        };
    }
    inherited
        .and_then(|paths| search_path(program, paths))
        .or_else(|| login.and_then(|paths| search_path(program, paths)))
        .or_else(|| {
            install_dirs.iter().find_map(|dir| {
                path_candidates(dir, program)
                    .into_iter()
                    .find(|candidate| launchable(candidate))
            })
        })
        .map(|path| absolutize(&path))
        .ok_or_else(|| program.to_path_buf())
}

pub(crate) fn search_path(program: &Path, paths: &OsStr) -> Option<PathBuf> {
    std::env::split_paths(paths).find_map(|dir| {
        path_candidates(&dir, program)
            .into_iter()
            .find(|candidate| launchable(candidate))
    })
}

#[cfg(unix)]
fn path_candidates(dir: &Path, program: &Path) -> Vec<PathBuf> {
    vec![dir.join(program)]
}

#[cfg(windows)]
fn path_candidates(dir: &Path, program: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if program.extension().is_none() {
        let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
        for extension in pathext.split(';').filter(|part| !part.is_empty()) {
            let mut name = program.as_os_str().to_owned();
            name.push(extension);
            candidates.push(dir.join(name));
        }
    }
    candidates.push(dir.join(program));
    candidates
}

#[cfg(unix)]
fn launchable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.is_file()
        && std::fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
}

#[cfg(windows)]
fn launchable(path: &Path) -> bool {
    path.is_file()
}

fn absolutize(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn push_unique(entries: &mut Vec<OsString>, entry: OsString) {
    if !entry.is_empty() && !entries.contains(&entry) {
        entries.push(entry);
    }
}

fn launch_path(programs: &[PathBuf], login: Option<&OsStr>, inherited: Option<&OsStr>) -> OsString {
    let mut entries = Vec::new();
    for paths in [inherited, login].into_iter().flatten() {
        for dir in std::env::split_paths(paths) {
            push_unique(&mut entries, dir.into_os_string());
        }
    }
    for program in programs {
        if let Some(parent) = program.parent() {
            push_unique(&mut entries, parent.as_os_str().to_os_string());
        }
    }
    std::env::join_paths(entries)
        .unwrap_or_else(|_| inherited.map_or_else(OsString::new, |paths| paths.to_os_string()))
}

#[cfg(unix)]
fn known_install_dirs() -> Vec<PathBuf> {
    known_unix_install_dirs(std::env::var_os("HOME").map(PathBuf::from).as_deref())
}

#[cfg(unix)]
fn known_unix_install_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = home {
        dirs.push(home.join(".local").join("bin"));
    }
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
        PathBuf::from("/snap/bin"),
    ]);
    dirs
}

#[cfg(windows)]
fn known_install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.extend([
            local.join("devin").join("cli").join("bin"),
            local.join("Programs").join("Devin").join("bin"),
            local.join("Programs").join("nodejs"),
        ]);
    }
    if let Some(program_files) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
        dirs.push(program_files.join("nodejs"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        dirs.push(home.join(".local").join("bin"));
    }
    dirs
}

#[cfg(unix)]
fn default_login_shell() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/bin/zsh")
    } else {
        PathBuf::from("/bin/sh")
    }
}

#[cfg(unix)]
async fn cache_successful_probe(
    cell: &OnceCell<OsString>,
    probe: impl Future<Output = Option<OsString>>,
) -> Option<OsString> {
    if let Some(path) = cell.get() {
        return Some(path.clone());
    }
    let path = probe.await?;
    let _ = cell.set(path);
    cell.get().cloned()
}

#[cfg(unix)]
async fn cached_login_shell_path() -> Option<OsString> {
    cache_successful_probe(&LOGIN_SHELL_PATH, async {
        let shell = std::env::var_os("SHELL")
            .map(PathBuf::from)
            .unwrap_or_else(default_login_shell);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let inherited = std::env::var_os("PATH");
        read_login_shell_path(
            &shell,
            home.as_deref(),
            inherited.as_deref(),
            LOGIN_SHELL_TIMEOUT,
        )
        .await
    })
    .await
}

#[cfg(windows)]
async fn cached_login_shell_path() -> Option<OsString> {
    None
}

#[cfg(unix)]
const LOGIN_PATH_BEGIN: &str = "__crewdeck_login_path_begin__";
#[cfg(unix)]
const LOGIN_PATH_END: &str = "__crewdeck_login_path_end__";

#[cfg(unix)]
fn extract_marked_path(stdout: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt;
    let begin = LOGIN_PATH_BEGIN.as_bytes();
    let end = LOGIN_PATH_END.as_bytes();
    let start = stdout
        .windows(begin.len())
        .position(|window| window == begin)?
        + begin.len();
    let stop = start
        + stdout
            .get(start..)?
            .windows(end.len())
            .position(|window| window == end)?;
    Some(OsString::from_vec(stdout[start..stop].to_vec()))
}

#[cfg(unix)]
async fn read_login_shell_path(
    shell: &Path,
    home: Option<&Path>,
    inherited: Option<&OsStr>,
    limit: Duration,
) -> Option<OsString> {
    let mut command = tokio::process::Command::new(shell);
    command.arg("-lic").arg(format!(
        "printf '{LOGIN_PATH_BEGIN}%s{LOGIN_PATH_END}' \"$PATH\""
    ));
    if let Some(home) = home {
        command.env("HOME", home);
    }
    if let Some(inherited) = inherited {
        command.env("PATH", inherited);
    }
    let output = tokio::time::timeout(limit, session_output(command))
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    extract_marked_path(&output.stdout)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    use super::known_unix_install_dirs;
    #[cfg(windows)]
    use super::search_path;
    use super::{launch_path, resolve_programs_from};

    #[cfg(unix)]
    const START_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

    #[cfg(unix)]
    fn write_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, "#!/bin/sh\n").expect("write executable");
        let mut permissions = std::fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).expect("chmod executable");
    }

    #[cfg(windows)]
    fn write_executable(path: &Path) {
        std::fs::write(path, "").expect("write executable");
    }

    fn joined(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).expect("join test paths")
    }

    #[test]
    fn only_a_missing_bare_program_requests_fallback_lookup() {
        let present_dir = tempfile::tempdir().expect("present dir");
        write_executable(&present_dir.path().join("devin"));
        let inherited = joined(&[present_dir.path()]);

        assert!(!super::needs_fallback_lookup(
            &[PathBuf::from("devin")],
            Some(&inherited)
        ));
        assert!(super::needs_fallback_lookup(
            &[PathBuf::from("npx")],
            Some(&inherited)
        ));
        assert!(!super::needs_fallback_lookup(
            &[present_dir.path().join("missing-devin")],
            Some(&inherited)
        ));
    }

    #[test]
    fn lookup_falls_back_to_the_login_shell_path() {
        let inherited_dir = tempfile::tempdir().expect("inherited dir");
        let login_dir = tempfile::tempdir().expect("login dir");
        write_executable(&login_dir.path().join("devin"));
        let inherited = joined(&[inherited_dir.path()]);
        let login = joined(&[login_dir.path()]);

        let resolved = resolve_programs_from(
            &PathBuf::from("devin"),
            &[],
            Some(&inherited),
            Some(&login),
            &[],
        )
        .expect("devin resolves");

        assert_eq!(resolved.program, login_dir.path().join("devin"));
        assert!(
            std::env::split_paths(std::ffi::OsStr::new(&resolved.path_env))
                .any(|dir| dir == login_dir.path()),
            "{}",
            resolved.path_env
        );
    }

    #[test]
    fn lookup_prefers_inherited_then_login_then_known_dirs() {
        let inherited_dir = tempfile::tempdir().expect("inherited dir");
        let login_dir = tempfile::tempdir().expect("login dir");
        let known_dir = tempfile::tempdir().expect("known dir");
        let inherited_devin = inherited_dir.path().join("devin");
        let login_devin = login_dir.path().join("devin");
        let known_devin = known_dir.path().join("devin");
        write_executable(&inherited_devin);
        write_executable(&login_devin);
        write_executable(&known_devin);
        let inherited = joined(&[inherited_dir.path()]);
        let login = joined(&[login_dir.path()]);
        let install_dirs = vec![known_dir.path().to_path_buf()];
        let programs = [PathBuf::from("devin")];

        let first = resolve_programs_from(
            &programs[0],
            &[],
            Some(&inherited),
            Some(&login),
            &install_dirs,
        )
        .expect("inherited devin resolves");
        assert_eq!(first.program, inherited_devin);

        std::fs::remove_file(&inherited_devin).expect("remove inherited devin");
        let second = resolve_programs_from(
            &programs[0],
            &[],
            Some(&inherited),
            Some(&login),
            &install_dirs,
        )
        .expect("login devin resolves");
        assert_eq!(second.program, login_devin);

        std::fs::remove_file(&login_devin).expect("remove login devin");
        let third = resolve_programs_from(
            &programs[0],
            &[],
            Some(&inherited),
            Some(&login),
            &install_dirs,
        )
        .expect("known devin resolves");
        assert_eq!(third.program, known_devin);
    }

    #[cfg(unix)]
    #[test]
    fn lookup_falls_back_to_known_dirs_with_a_fake_home() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join(".local").join("bin");
        std::fs::create_dir_all(&bin).expect("create fake bin");
        write_executable(&bin.join("devin"));
        let inherited_dir = tempfile::tempdir().expect("inherited dir");
        let inherited = joined(&[inherited_dir.path()]);
        let dirs = known_unix_install_dirs(Some(home.path()));

        let resolved =
            resolve_programs_from(&PathBuf::from("devin"), &[], Some(&inherited), None, &dirs)
                .expect("devin resolves");

        assert_eq!(resolved.program, bin.join("devin"));
    }

    #[test]
    fn launch_path_preserves_inherited_order_when_the_program_is_already_there() {
        let custom_dir = tempfile::tempdir().expect("custom dir");
        let system_dir = tempfile::tempdir().expect("system dir");
        let program = system_dir.path().join("devin");
        let inherited = joined(&[custom_dir.path(), system_dir.path()]);

        let path = launch_path(&[program], None, Some(&inherited));
        let entries = std::env::split_paths(&path).collect::<Vec<_>>();

        assert_eq!(
            entries,
            vec![
                custom_dir.path().to_path_buf(),
                system_dir.path().to_path_buf()
            ]
        );
    }

    #[test]
    fn launch_path_appends_missing_fallback_directories_after_inherited_entries() {
        let inherited_dir = tempfile::tempdir().expect("inherited dir");
        let login_dir = tempfile::tempdir().expect("login dir");
        let program_dir = tempfile::tempdir().expect("program dir");
        let program = program_dir.path().join("devin");
        let login = joined(&[login_dir.path()]);
        let inherited = joined(&[inherited_dir.path()]);

        let path = launch_path(&[program], Some(&login), Some(&inherited));
        let entries = std::env::split_paths(&path).collect::<Vec<_>>();
        let inherited_position = entries
            .iter()
            .position(|dir| dir == inherited_dir.path())
            .expect("inherited dir is present");
        let login_position = entries
            .iter()
            .position(|dir| dir == login_dir.path())
            .expect("login dir is present");
        let program_position = entries
            .iter()
            .position(|dir| dir == program_dir.path())
            .expect("program dir is present");

        assert_eq!(inherited_position, 0, "{entries:?}");
        assert!(login_position > inherited_position, "{entries:?}");
        assert!(program_position > inherited_position, "{entries:?}");
    }

    #[test]
    fn npx_resolution_also_requires_node() {
        let npx_dir = tempfile::tempdir().expect("npx dir");
        let node_dir = tempfile::tempdir().expect("node dir");
        write_executable(
            &npx_dir
                .path()
                .join(if cfg!(windows) { "npx.cmd" } else { "npx" }),
        );
        write_executable(
            &node_dir
                .path()
                .join(if cfg!(windows) { "node.exe" } else { "node" }),
        );
        let search = joined(&[node_dir.path()]);
        let install_dirs = vec![npx_dir.path().to_path_buf()];
        let programs = [PathBuf::from("npx"), PathBuf::from("node")];

        let resolved = resolve_programs_from(
            &programs[0],
            &programs[1..],
            None,
            Some(&search),
            &install_dirs,
        )
        .expect("npx and node resolve");
        let entries =
            std::env::split_paths(std::ffi::OsStr::new(&resolved.path_env)).collect::<Vec<_>>();

        assert!(entries.contains(&npx_dir.path().to_path_buf()));
        assert!(entries.contains(&node_dir.path().to_path_buf()));
    }

    #[test]
    fn npx_resolution_fails_when_node_is_missing() {
        let npx_dir = tempfile::tempdir().expect("npx dir");
        write_executable(
            &npx_dir
                .path()
                .join(if cfg!(windows) { "npx.cmd" } else { "npx" }),
        );
        let empty_dir = tempfile::tempdir().expect("empty dir");
        let search = joined(&[empty_dir.path()]);
        let install_dirs = vec![npx_dir.path().to_path_buf()];
        let programs = [PathBuf::from("npx"), PathBuf::from("node")];

        let missing = resolve_programs_from(
            &programs[0],
            &programs[1..],
            None,
            Some(&search),
            &install_dirs,
        )
        .expect_err("node is required");

        assert_eq!(missing, PathBuf::from("node"));
    }

    #[test]
    fn the_claude_and_codex_launcher_requires_node_as_the_npx_companion() {
        assert_eq!(
            super::companion_programs(Path::new("npx")),
            vec![PathBuf::from("node")]
        );
        assert_eq!(
            super::companion_programs(Path::new("npx.cmd")),
            vec![PathBuf::from("node")]
        );
        assert!(super::companion_programs(Path::new("devin")).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_login_shell_probes_are_retried_until_one_succeeds() {
        let cell = tokio::sync::OnceCell::const_new();
        let first = OsString::from("first");
        let second = OsString::from("second");

        assert_eq!(
            super::cache_successful_probe(&cell, async { None }).await,
            None
        );
        assert_eq!(
            super::cache_successful_probe(&cell, async { Some(first.clone()) }).await,
            Some(first.clone())
        );
        assert_eq!(
            super::cache_successful_probe(&cell, async { Some(second) }).await,
            Some(first)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_login_shell_command_reads_the_login_profile_path() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::write(
            home.path().join(".profile"),
            format!("export PATH=\"{}:$PATH\"\n", bin.display()),
        )
        .expect("profile");
        let inherited = OsString::from("/usr/bin:/bin");

        let path = super::read_login_shell_path(
            Path::new("/bin/sh"),
            Some(home.path()),
            Some(&inherited),
            START_LIMIT,
        )
        .await
        .expect("login shell path");

        assert!(std::env::split_paths(&path).any(|dir| dir == bin));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn startup_noise_around_the_probe_output_is_not_part_of_the_path() {
        let home = tempfile::tempdir().expect("home");
        let bin = home.path().join("bin");
        std::fs::create_dir_all(&bin).expect("bin");
        std::fs::write(
            home.path().join(".profile"),
            format!(
                "echo welcome noise\necho more noise\nexport PATH=\"{}:$PATH\"\n",
                bin.display()
            ),
        )
        .expect("profile");
        let inherited = OsString::from("/usr/bin:/bin");

        let path = super::read_login_shell_path(
            Path::new("/bin/sh"),
            Some(home.path()),
            Some(&inherited),
            START_LIMIT,
        )
        .await
        .expect("login shell path");
        let entries = std::env::split_paths(&path).collect::<Vec<_>>();

        assert!(entries.contains(&bin), "{entries:?}");
        assert!(
            entries
                .iter()
                .all(|dir| !dir.as_os_str().to_string_lossy().contains("noise")),
            "{entries:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_probe_reads_interactive_startup_files_like_a_terminal_shell() {
        let home = tempfile::tempdir().expect("home");
        let interactive_bin = home.path().join("interactive-bin");
        std::fs::create_dir_all(&interactive_bin).expect("interactive bin");
        std::fs::write(
            home.path().join(".zshrc"),
            format!("export PATH=\"{}:$PATH\"\n", interactive_bin.display()),
        )
        .expect("zshrc");
        let shell = home.path().join("fake-zsh");
        crate::test_script::write_script(
            &shell,
            "flags=\"$1\"\nshift\ncase \"$flags\" in\n*i*) [ -f \"$HOME/.zshrc\" ] && . \"$HOME/.zshrc\" ;;\nesac\neval \"$1\"",
        );
        let inherited = OsString::from("/usr/bin:/bin");

        let path =
            super::read_login_shell_path(&shell, Some(home.path()), Some(&inherited), START_LIMIT)
                .await
                .expect("login shell path");

        assert!(
            std::env::split_paths(&path).any(|dir| dir == interactive_bin),
            "{}",
            path.to_string_lossy()
        );
    }

    #[cfg(unix)]
    const IN_SESSION: &str = "CREWDECK_TEST_IN_SESSION";

    #[cfg(unix)]
    fn run_in_session(session: &mut std::process::Command) {
        let output = session
            .env(IN_SESSION, "1")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("run the test in its own session");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{}: {stdout}{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(unix)]
    fn run_without_terminal(test: &str) {
        run_in_session(
            std::process::Command::new("perl")
                .args([
                    "-MPOSIX",
                    "-e",
                    "POSIX::setsid() > 0 or die; exec @ARGV or die",
                ])
                .arg(std::env::current_exe().expect("test program"))
                .args(["--exact", test, "--nocapture"]),
        );
    }

    #[cfg(target_os = "linux")]
    fn run_with_terminal(test: &str) {
        run_in_session(
            std::process::Command::new("script")
                .args([
                    "-qec",
                    "/bin/bash -mc '\"$TEST_PROGRAM\" --exact \"$TEST_NAME\" --nocapture; exit $?'",
                ])
                .arg("/dev/null")
                .env("SHELL", "/bin/sh")
                .env(
                    "TEST_PROGRAM",
                    std::env::current_exe().expect("test program"),
                )
                .env("TEST_NAME", test),
        );
    }

    #[cfg(unix)]
    const LOGIN_SHELLS: [(&str, &str); 2] =
        [("/bin/bash", ".bash_profile"), ("/bin/zsh", ".zshrc")];

    #[cfg(unix)]
    async fn run_past_the_limit(
        probe: impl Future<Output = Option<OsString>>,
        pid_file: &Path,
    ) -> (Option<OsString>, String) {
        let started = async {
            let pid = tokio::time::timeout(START_LIMIT, crate::test_script::child_pid(pid_file))
                .await
                .expect("the shell starts its program");
            tokio::time::pause();
            pid
        };
        let result = tokio::join!(probe, started);
        tokio::time::resume();
        result
    }

    #[cfg(unix)]
    async fn assert_hanging_startup_leaves_nothing(quit: bool) {
        use crate::test_script::{assert_ends, child_pid};

        for (shell, startup_file) in LOGIN_SHELLS {
            let home = tempfile::tempdir().expect("home");
            let file = home.path().join("child");
            std::fs::write(
                home.path().join(startup_file),
                "sleep 600 & echo $! > \"$HOME/child\"; wait\n",
            )
            .expect("startup file");
            let inherited = OsString::from("/usr/bin:/bin");
            let probe = || {
                super::read_login_shell_path(
                    Path::new(shell),
                    Some(home.path()),
                    Some(&inherited),
                    START_LIMIT,
                )
            };

            let pid = if quit {
                tokio::select! {
                    path = probe() => panic!("{shell} must hang: {path:?}"),
                    pid = child_pid(&file) => pid,
                }
            } else {
                let (path, pid) = run_past_the_limit(probe(), &file).await;
                assert_eq!(path, None, "{shell}");
                pid
            };

            assert_ends(&pid).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_probe_timeout_without_a_terminal_ends_startup_programs() {
        if std::env::var_os(IN_SESSION).is_none() {
            return run_without_terminal(
                "programs::tests::a_probe_timeout_without_a_terminal_ends_startup_programs",
            );
        }
        assert_hanging_startup_leaves_nothing(false).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_quit_during_a_probe_without_a_terminal_ends_startup_programs() {
        if std::env::var_os(IN_SESSION).is_none() {
            return run_without_terminal(
                "programs::tests::a_quit_during_a_probe_without_a_terminal_ends_startup_programs",
            );
        }
        assert_hanging_startup_leaves_nothing(true).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_probe_timeout_with_a_terminal_ends_startup_programs() {
        if std::env::var_os(IN_SESSION).is_none() {
            return run_with_terminal(
                "programs::tests::a_probe_timeout_with_a_terminal_ends_startup_programs",
            );
        }
        assert_hanging_startup_leaves_nothing(false).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_quit_during_a_probe_with_a_terminal_ends_startup_programs() {
        if std::env::var_os(IN_SESSION).is_none() {
            return run_with_terminal(
                "programs::tests::a_quit_during_a_probe_with_a_terminal_ends_startup_programs",
            );
        }
        assert_hanging_startup_leaves_nothing(true).await;
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_probe_timeout_leaves_the_callers_own_group_running() {
        use crate::test_script::assert_ends;

        if std::env::var_os(IN_SESSION).is_none() {
            return run_with_terminal(
                "programs::tests::a_probe_timeout_leaves_the_callers_own_group_running",
            );
        }
        let home = tempfile::tempdir().expect("home");
        let shell = home.path().join("plain-shell");
        crate::test_script::write_script(&shell, "echo $$ > \"$HOME/shell\"\nexec sleep 600");
        let mut neighbour = std::process::Command::new("sleep")
            .arg("600")
            .spawn()
            .expect("start a neighbour in the same group");

        let (path, pid) = run_past_the_limit(
            super::read_login_shell_path(&shell, Some(home.path()), None, START_LIMIT),
            &home.path().join("shell"),
        )
        .await;

        assert_eq!(path, None);
        assert_ends(&pid).await;
        let ended = neighbour.try_wait().expect("neighbour state");
        neighbour.kill().expect("stop the neighbour");
        neighbour.wait().expect("reap the neighbour");
        assert_eq!(ended, None);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_probe_with_a_terminal_reads_the_login_profile_path() {
        if std::env::var_os(IN_SESSION).is_none() {
            return run_with_terminal(
                "programs::tests::a_probe_with_a_terminal_reads_the_login_profile_path",
            );
        }
        for (shell, startup_file) in LOGIN_SHELLS {
            let home = tempfile::tempdir().expect("home");
            std::fs::write(
                home.path().join(startup_file),
                "export PATH=\"/login-bin:$PATH\"\n",
            )
            .expect("startup file");

            let path = super::read_login_shell_path(
                Path::new(shell),
                Some(home.path()),
                None,
                START_LIMIT,
            )
            .await
            .unwrap_or_else(|| panic!("{shell} gave no path"));

            assert!(
                std::env::split_paths(&path).any(|dir| dir == Path::new("/login-bin")),
                "{shell}: {}",
                path.to_string_lossy()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn path_search_prefers_pathext_shims_over_extensionless_scripts() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("tool"), "#!/bin/sh\n").expect("write shim");
        std::fs::write(dir.path().join("tool.cmd"), "@echo off\r\n").expect("write cmd");
        let paths = std::env::join_paths([dir.path()]).expect("join paths");

        let resolved = search_path(Path::new("tool"), &paths).expect("tool resolves");

        assert_eq!(resolved.parent(), Some(dir.path()));
        assert!(
            resolved
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case("tool.cmd")),
            "resolved {}",
            resolved.display()
        );
    }

    #[cfg(windows)]
    #[test]
    fn path_search_falls_back_to_the_bare_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("tool"), "").expect("write tool");
        let paths = std::env::join_paths([dir.path()]).expect("join paths");

        let resolved = search_path(Path::new("tool"), &paths).expect("tool resolves");

        assert_eq!(resolved, dir.path().join("tool"));
    }
}
