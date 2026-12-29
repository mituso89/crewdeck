#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "test helpers fail fast on setup errors"
)]

use std::time::{Duration, Instant};

use crewdeck_process::{Ended, Finished, Limits, group_output, run, run_in_one_output};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

const PATIENT: Duration = Duration::from_secs(60);
const LIMITS: Limits = Limits {
    time: PATIENT,
    output_bytes: 64 * 1024,
};

fn program(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crewdeck-fake-program"));
    command.args(args);
    command
}

async fn finished(args: &[&str], input: Option<&[u8]>, limits: Limits) -> Finished {
    run(program(args), input.map(<[u8]>::to_vec), limits)
        .await
        .unwrap()
}

async fn listener() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    (listener, address)
}

async fn connected(listener: &TcpListener) -> TcpStream {
    let accepted = tokio::time::timeout(PATIENT, listener.accept()).await;
    accepted.unwrap().unwrap().0
}

async fn assert_ends(mut child: TcpStream) {
    let read = tokio::time::timeout(Duration::from_secs(10), child.read(&mut [0; 1]))
        .await
        .expect("the child process is still running");
    assert!(!matches!(read, Ok(1..)), "{read:?}");
}

#[tokio::test]
async fn arguments_reach_the_program_as_they_are_without_a_shell() {
    let args = ["args", "$HOME", "a b", "*", "; echo two", "\"q\""];
    let done = finished(&args, None, LIMITS).await;
    assert!(done.succeeded());
    assert_eq!(done.stdout.text(), args[1..].join("\n"));
}

#[tokio::test]
async fn input_larger_than_a_pipe_reaches_the_program() {
    let input: Vec<u8> = (0..=250).cycle().take(1024 * 1024).collect();
    let limits = Limits {
        output_bytes: input.len(),
        ..LIMITS
    };
    let done = finished(&["echo"], Some(&input), limits).await;
    assert!(done.succeeded());
    assert!(!done.stdout.cut);
    assert_eq!(done.stdout.bytes.len(), input.len());
    assert!(done.stdout.bytes == input);
}

#[tokio::test]
async fn a_program_that_ignores_its_input_still_finishes() {
    let input = vec![b'x'; 1024 * 1024];
    let done = finished(&["args", "done"], Some(&input), LIMITS).await;
    assert!(done.succeeded());
    assert_eq!(done.stdout.text(), "done");
}

#[tokio::test]
async fn a_program_without_input_reads_an_empty_one() {
    let done = finished(&["echo"], None, LIMITS).await;
    assert!(done.succeeded());
    assert_eq!(done.stdout.bytes, b"");
}

#[tokio::test]
async fn a_failure_keeps_its_exit_code_and_both_outputs() {
    let done = finished(&["fail", "half done"], None, LIMITS).await;
    assert!(!done.succeeded());
    assert!(matches!(done.ended, Ended::Exited(status) if status.code() == Some(3)));
    assert_eq!(done.stdout.text(), "half done");
    assert_eq!(done.stderr.text(), "failed on purpose");
}

#[tokio::test]
async fn long_output_keeps_its_last_part() {
    let limits = Limits {
        output_bytes: 11,
        ..LIMITS
    };
    let done = finished(&["count", "50000"], None, limits).await;
    assert!(done.succeeded());
    assert!(done.stdout.cut);
    assert_eq!(done.stdout.text(), "line 49999\n");
}

#[tokio::test]
async fn a_program_past_its_time_ends_with_its_child_and_keeps_its_output() {
    let (listener, address) = listener().await;
    let limits = Limits {
        time: Duration::from_secs(3),
        ..LIMITS
    };
    let args = ["hang-with-child", address.as_str()];
    let (done, child) = tokio::join!(finished(&args, None, limits), connected(&listener));
    assert_eq!(done.ended, Ended::TimedOut);
    assert!(!done.succeeded());
    assert_eq!(done.stdout.text(), "started");
    assert_ends(child).await;
}

#[tokio::test]
async fn one_output_holds_both_streams_and_ends_with_the_time_limit() {
    let (ended, output) = run_in_one_output(program(&["fail", "half done"]), LIMITS)
        .await
        .unwrap();
    assert!(matches!(ended, Ended::Exited(status) if status.code() == Some(3)));
    let text = output.text();
    assert!(
        text.contains("half done") && text.contains("failed on purpose"),
        "{text}"
    );

    let (listener, address) = listener().await;
    let limits = Limits {
        time: Duration::from_secs(3),
        ..LIMITS
    };
    let hanging = program(&["hang-with-child", address.as_str()]);
    let (done, child) = tokio::join!(run_in_one_output(hanging, limits), connected(&listener));
    let (ended, output) = done.unwrap();
    assert_eq!(ended, Ended::TimedOut);
    assert_eq!(output.text(), "started");
    assert_ends(child).await;
}

#[tokio::test]
async fn a_child_left_behind_ends_and_does_not_hold_up_the_result() {
    let (listener, address) = listener().await;
    let args = ["leave-child", address.as_str()];
    let started = Instant::now();
    let (done, child) = tokio::join!(finished(&args, None, LIMITS), connected(&listener));
    assert!(done.succeeded());
    assert_eq!(done.stdout.text(), "left");
    assert!(started.elapsed() < PATIENT);
    assert_ends(child).await;
}

#[tokio::test]
async fn a_run_that_is_given_up_takes_its_child_with_it() {
    let (listener, address) = listener().await;
    let args = ["hang-with-child", address.as_str()];
    let child = tokio::select! {
        done = finished(&args, None, LIMITS) => panic!("the program must hang: {done:?}"),
        child = connected(&listener) => child,
    };
    assert_ends(child).await;
}

#[tokio::test]
async fn a_dropped_lookup_takes_its_child_with_it() {
    let (listener, address) = listener().await;
    let child = tokio::select! {
        output = group_output(program(&["hang-with-child", &address])) => {
            panic!("the program must hang: {output:?}")
        }
        child = connected(&listener) => child,
    };
    assert_ends(child).await;
}

#[tokio::test]
async fn a_program_that_does_not_exist_is_an_error() {
    let missing = Command::new("crewdeck-no-such-program");
    let error = run(missing, None, LIMITS).await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn programs_started_from_an_app_image_get_the_users_own_library_path() {
    const EXPECTED: &str = "CREWDECK_TEST_EXPECTED_LIBRARY_PATH";
    if let Ok(expected) = std::env::var(EXPECTED) {
        let args = ["env", "LD_LIBRARY_PATH"];
        let done = finished(&args, None, LIMITS).await;
        assert_eq!(done.stdout.text(), expected);
        let grouped = group_output(program(&args)).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&grouped.stdout), expected);
        let own_session = crewdeck_process::session_output(program(&args))
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&own_session.stdout), expected);
        return;
    }
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let app_image = dir.path().canonicalize().unwrap();
    let test_program = app_image.join("run-tests");
    std::fs::hard_link(std::env::current_exe().unwrap(), &test_program).unwrap();
    let libraries = app_image.join("usr/lib").display().to_string();
    for (inherited, expected) in [
        (libraries.clone(), "unset"),
        (format!("{libraries}:/opt/own/lib"), "/opt/own/lib"),
    ] {
        let output = Command::new(&test_program)
            .args([
                "--exact",
                "programs_started_from_an_app_image_get_the_users_own_library_path",
            ])
            .env("APPDIR", &app_image)
            .env("LD_LIBRARY_PATH", inherited)
            .env(EXPECTED, expected)
            .output()
            .await
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }
}
