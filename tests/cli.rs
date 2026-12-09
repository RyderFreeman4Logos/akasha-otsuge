use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_akasha-otsuge");

#[test]
fn help_and_version_are_successful_and_keep_stderr_empty() {
    for args in [vec![], vec!["-h"], vec!["--help"], vec!["help"]] {
        let output = Command::new(BIN).args(args).output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8(output.stdout).unwrap().contains("Usage:"));
        assert!(output.stderr.is_empty());
    }
    for flag in ["-V", "--version", "version"] {
        let output = Command::new(BIN).arg(flag).output().unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            concat!("akasha-otsuge ", env!("CARGO_PKG_VERSION"), "\n").as_bytes()
        );
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn invalid_commands_return_stable_errors_without_echoing_input() {
    for args in [
        vec!["secret-value"],
        vec!["--help", "secret-value"],
        vec!["--version", "extra"],
        vec!["consult"],
    ] {
        let output = Command::new(BIN).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            b"{\"schema_version\":1,\"error\":{\"code\":\"INVALID_ARGUMENT\",\"message\":\"Use --help for supported arguments\"}}\n"
        );
    }
}

#[cfg(unix)]
#[test]
fn non_utf8_arguments_are_rejected_without_a_panic() {
    use std::os::unix::ffi::OsStringExt;
    let output = Command::new(BIN)
        .arg(std::ffi::OsString::from_vec(vec![0xff]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("INVALID_ARGUMENT")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn stdout_write_failure_is_not_reported_as_success() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = Command::new(BIN)
        .arg("--help")
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("IO_ERROR")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn daemon_unavailable_is_explicit_and_bounded() {
    let socket = std::env::temp_dir().join(format!("akasha-absent-{}.sock", std::process::id()));
    let start = std::time::Instant::now();
    let output = Command::new(BIN)
        .arg("--socket")
        .arg(socket)
        .args(["daemon", "status"])
        .output()
        .unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["error"]["code"], "DAEMON_UNAVAILABLE");
}

#[tokio::test(start_paused = true)]
async fn authorized_job_reads_retry_busy_until_the_original_deadline() {
    use akasha_otsuge::ipc::wait_job;
    use serde_json::json;
    use std::{future::ready, time::Duration};

    let busy = json!({"error":{"code":"RESOURCE_BUSY"}});
    let timeout = Duration::from_secs(1);
    for terminal in [
        json!({"data":{"state":"succeeded"}}),
        json!({"data":{"state":"failed","error":"RESOURCE_BUSY"}}),
        json!({"error":{"code":"READ_DENIED"}}),
    ] {
        let mut reads = [busy.clone(), terminal.clone()].into_iter();
        let result = wait_job(timeout, || ready(Ok(reads.next().unwrap())))
            .await
            .unwrap();
        assert_eq!(result, terminal);
        assert!(reads.next().is_none());
    }
    let start = tokio::time::Instant::now();
    let timed_out = wait_job(timeout, || ready(Ok(busy.clone()))).await.unwrap();
    assert_eq!(timed_out["error"]["code"], "WAIT_TIMEOUT");
    assert_eq!(tokio::time::Instant::now() - start, timeout);

    let start = tokio::time::Instant::now();
    let late = wait_job(timeout, || {
        let state = if start.elapsed() >= Duration::from_millis(950) {
            "succeeded"
        } else {
            "queued"
        };
        ready(Ok(json!({"data":{"state":state}})))
    })
    .await
    .unwrap();
    assert_eq!(late["data"]["state"], "succeeded");
    assert!(start.elapsed() < timeout);

    let running = json!({"data":{"state":"running"}});
    let mut observations = std::iter::once(running.clone()).chain(std::iter::repeat(busy));
    let timed_out = wait_job(timeout, || ready(Ok(observations.next().unwrap())))
        .await
        .unwrap();
    assert_eq!(timed_out["data"], running["data"]);
    assert_eq!(timed_out["error"]["code"], "WAIT_TIMEOUT");

    let mut timed_poll = [
        Ok(running.clone()),
        Err(akasha_otsuge::ipc::Error("IPC_TIMEOUT")),
        Ok(json!({"data":{"state":"succeeded"}})),
    ]
    .into_iter();
    let recovered = wait_job(timeout, || ready(timed_poll.next().unwrap()))
        .await
        .unwrap();
    assert_eq!(recovered["data"]["state"], "succeeded");
    let mut lost = std::iter::once(Ok(running.clone())).chain(std::iter::repeat(Err(
        akasha_otsuge::ipc::Error("IPC_TIMEOUT"),
    )));
    let expired = wait_job(timeout, || ready(lost.next().unwrap()))
        .await
        .unwrap();
    assert_eq!(expired["data"], running["data"]);
    assert_eq!(expired["error"]["code"], "WAIT_TIMEOUT");
    let denied = wait_job(timeout, || {
        ready(Err(akasha_otsuge::ipc::Error("READ_DENIED")))
    })
    .await;
    assert!(matches!(
        denied,
        Err(akasha_otsuge::ipc::Error("READ_DENIED"))
    ));

    let mut polls = 0;
    let stalled = wait_job(timeout, || {
        polls += 1;
        let first = polls == 1;
        async move {
            if first {
                Ok(json!({"data":{"state":"running"}}))
            } else {
                std::future::pending().await
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(polls, 2);
    assert_eq!(stalled["data"]["state"], "running");
    assert_eq!(stalled["error"]["code"], "WAIT_TIMEOUT");
}
