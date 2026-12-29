//! The Rackbay driver against a stand-in daemon: exact protocol payloads, streaming exec, files and refusals.
#![cfg(unix)]

use std::time::Duration;

use helmroom_core::ErrorCode;
use helmroom_core::sandbox::{SandboxKind, SandboxState};
use helmroom_server::sandbox::rackbay::RackbayDriver;
use helmroom_server::sandbox::{
    CancelToken, CreateSpec, ExecSpec, SandboxDriver, exec_collect, sh_quote,
};
use serde_json::{Value, json};

use super::fake_rackbay::{self, FAKE_TOKEN};
use super::support::{ctx, run};

fn spec(name: &str) -> CreateSpec {
    CreateSpec {
        name: name.to_string(),
        image: Some("ubuntu-24.04".to_string()),
        vcpu: Some(4),
        memory_mib: Some(8_192),
        disk_gib: Some(20),
        idle_pause_secs: Some(600),
        ttl_secs: Some(86_400),
        network_isolated: true,
        labels: Vec::new(),
    }
}

#[tokio::test]
async fn rackbay_requests_match_the_protocol_field_for_field() {
    let fake = fake_rackbay::start().await;
    let driver = RackbayDriver::new();
    let ctx = ctx(SandboxKind::Rackbay, fake.url(), FAKE_TOKEN, &Value::Null);

    let probe = driver.probe(&ctx).await.expect("probe");
    assert!(probe.ok, "{}", probe.detail);
    assert_eq!(probe.version.as_deref(), Some("0.9.0-test"));

    let vm = driver
        .create(&ctx, &spec("hr-nova-cap"))
        .await
        .expect("create");
    assert_eq!(vm.vm_id, "vm-0001");
    assert_eq!(vm.name, "hr-nova-cap");
    assert_eq!(vm.state, SandboxState::Running);
    assert_eq!(
        (vm.vcpu, vm.memory_mib, vm.disk_gib),
        (Some(4), Some(8_192), Some(20))
    );
    let create = fake.server.only("POST", "/v1/vms");
    assert_eq!(create.header("x-rackbay-protocol"), Some("1"));
    assert_eq!(
        create.header("authorization"),
        Some(format!("Bearer {FAKE_TOKEN}").as_str())
    );
    assert_eq!(
        create.json(),
        json!({
            "name": "hr-nova-cap",
            "image": "ubuntu-24.04",
            "snapshot_id": null,
            "cpu": "shared:4",
            "ram_mib": 8192,
            "disk_mib": 20480,
            "egress": "none",
            "ttl_secs": 86400,
            "idle_pause_secs": 600
        })
    );

    let paused = driver.pause(&ctx, &vm.vm_id).await.expect("pause");
    assert_eq!(paused.state, SandboxState::Paused);
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/pause").json(),
        json!({ "memory": true })
    );
    assert_eq!(
        driver
            .inspect(&ctx, &vm.vm_id)
            .await
            .expect("inspect")
            .state,
        SandboxState::Paused
    );

    let resumed = driver.resume(&ctx, &vm.vm_id).await.expect("resume");
    assert_eq!(resumed.state, SandboxState::Running);
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/resume").json(),
        json!({ "cpu": null, "ram_mib": null, "ttl_secs": null, "idle_pause_secs": null })
    );

    let fork = driver
        .fork(&ctx, &vm.vm_id, &spec("hr-nova-scout"))
        .await
        .expect("fork");
    assert_eq!(fork.vm_id, "vm-0002");
    assert_eq!(fork.name, "hr-nova-scout");
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/fork").json(),
        json!({
            "name": "hr-nova-scout",
            "memory": true,
            "cpu": null,
            "ram_mib": null,
            "disk_mib": null,
            "egress": "none",
            "ttl_secs": 86400,
            "idle_pause_secs": 600
        })
    );

    let snapshot = driver
        .snapshot(&ctx, &vm.vm_id, "before-refactor")
        .await
        .expect("snapshot");
    assert_eq!(snapshot.snapshot_id, "snap-0001");
    assert_eq!(snapshot.name, "before-refactor");
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/snapshots").json(),
        json!({ "name": "before-refactor", "include_memory": false })
    );

    driver
        .restore(&ctx, &vm.vm_id, "snap-0001")
        .await
        .expect("restore");
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/restore").json(),
        json!({ "snapshot_id": "snap-0001", "memory": null })
    );

    let port = driver
        .expose_port(&ctx, &vm.vm_id, 3000, true)
        .await
        .expect("expose");
    assert_eq!(port.url, format!("{}/preview/vm-0001/3000/", fake.url()));
    assert!(port.public);
    assert_eq!(
        fake.server.only("POST", "/v1/vms/vm-0001/ports").json(),
        json!({ "guest_port": 3000, "public": true })
    );

    driver.destroy(&ctx, &vm.vm_id).await.expect("destroy");
    assert_eq!(fake.server.calls("DELETE", "/v1/vms/vm-0001").len(), 1);
    driver
        .destroy(&ctx, &vm.vm_id)
        .await
        .expect("destroying a VM that is gone succeeds");
    let gone = driver.inspect(&ctx, &vm.vm_id).await.expect_err("gone");
    assert_eq!(gone.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn rackbay_exec_streams_output_passes_env_and_can_be_cancelled() {
    let fake = fake_rackbay::start().await;
    let driver = RackbayDriver::new();
    let ctx = ctx(SandboxKind::Rackbay, fake.url(), FAKE_TOKEN, &Value::Null);
    let vm = driver.create(&ctx, &spec("hr-exec")).await.expect("create");
    let guest = tempfile::tempdir().expect("guest dir");
    let cwd = std::fs::canonicalize(guest.path())
        .expect("canonical")
        .display()
        .to_string();

    // why: 300 KiB of output is many polling steps for Rackbay's 64 KiB reply cap, so this proves nothing is lost or repeated between steps
    let mut long = ExecSpec::shell(
        "i=0; while [ $i -lt 6000 ]; do printf 'row %05d %s xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\\n' $i \"$WHO\"; i=$((i+1)); done; echo 'warn: done' >&2; pwd; exit 3",
    )
    .with_cwd(cwd.clone());
    long.env = vec![("WHO".to_string(), "it's $HOME; `id`".to_string())];
    let got = run(&driver, &ctx, &vm.vm_id, &long).await;
    assert_eq!(got.outcome.exit_code, 3);
    assert!(!got.outcome.canceled && !got.outcome.timed_out);
    let text = got.stdout_text();
    let rows: Vec<&str> = text.lines().collect();
    assert_eq!(rows.len(), 6001);
    for (i, row) in rows.iter().take(6000).enumerate() {
        assert_eq!(
            *row,
            format!("row {i:05} it's $HOME; `id` xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"),
            "row {i} arrives once, in order, with its environment value untouched"
        );
    }
    assert_eq!(rows[6000], cwd);
    assert_eq!(got.stderr_text(), "warn: done\n");
    let exec_calls = fake.server.calls("POST", "/v1/vms/vm-0001/exec");
    assert!(
        exec_calls.len() > 3,
        "the output arrived over several steps"
    );
    for call in &exec_calls {
        let body = call.json();
        assert_eq!(body["cmd"][0], "sh");
        assert_eq!(body["cmd"][1], "-c");
        assert_eq!(body["max_output_bytes"], 65_536);
        assert!(body["timeout_secs"].as_u64().is_some_and(|t| t <= 600));
    }
    assert_eq!(
        exec_calls[0].json()["env"],
        json!([["WHO", "it's $HOME; `id`"]]),
        "environment values travel in the request field, never in the command line"
    );
    assert!(
        !String::from_utf8_lossy(&exec_calls[0].body).contains("export WHO"),
        "no secret-bearing variable is spliced into the script"
    );

    let marker = guest.path().join("kept-running");
    let slow = ExecSpec::shell(format!(
        "echo started; sleep 2; touch {}; sleep 60",
        sh_quote(&marker.display().to_string())
    ));
    let cancel = CancelToken::new();
    let stopper = {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            cancel.cancel();
        })
    };
    let begun = std::time::Instant::now();
    let stopped = exec_collect(&driver, &ctx, &vm.vm_id, &slow, &cancel, 1 << 20)
        .await
        .expect("cancelled exec");
    stopper.await.expect("stopper");
    assert!(stopped.outcome.canceled);
    assert_eq!(stopped.stdout_text(), "started\n");
    assert!(begun.elapsed() < Duration::from_secs(15));
    tokio::time::sleep(Duration::from_millis(2_300)).await;
    assert!(
        !marker.exists(),
        "cancelling kills the command inside the VM instead of leaving it running"
    );
}

#[tokio::test]
async fn rackbay_files_round_trip_including_ones_larger_than_one_transfer() {
    let fake = fake_rackbay::start().await;
    let driver = RackbayDriver::new();
    let ctx = ctx(SandboxKind::Rackbay, fake.url(), FAKE_TOKEN, &Value::Null);
    let vm = driver
        .create(&ctx, &spec("hr-files"))
        .await
        .expect("create");
    let guest = tempfile::tempdir().expect("guest dir");
    let root = std::fs::canonicalize(guest.path()).expect("canonical");

    let small_path = format!("{}/notes/deep/it's a file.md", root.display());
    driver
        .upload(&ctx, &vm.vm_id, &small_path, b"# hello\n")
        .await
        .expect("upload small");
    assert_eq!(std::fs::read(&small_path).expect("on disk"), b"# hello\n");
    assert_eq!(
        driver
            .download(&ctx, &vm.vm_id, &small_path, 1024)
            .await
            .expect("download small"),
        b"# hello\n"
    );

    // why: Rackbay moves 4 MiB per call, so a 7 MiB file has to be split and joined on both sides
    let big: Vec<u8> = (0..7 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    let big_path = format!("{}/build/out put.bin", root.display());
    driver
        .upload(&ctx, &vm.vm_id, &big_path, &big)
        .await
        .expect("upload big");
    assert_eq!(std::fs::read(&big_path).expect("big on disk"), big);
    let back = driver
        .download(&ctx, &vm.vm_id, &big_path, 16 * 1024 * 1024)
        .await
        .expect("download big");
    assert_eq!(back.len(), big.len());
    assert!(back == big, "a file sent in parts comes back byte for byte");
    let leftovers: Vec<String> = std::fs::read_dir("/tmp")
        .expect("tmp")
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.starts_with(".helmroom-up-") || n.starts_with(".helmroom-dl-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "part folders are removed: {leftovers:?}"
    );

    let over = driver
        .download(&ctx, &vm.vm_id, &big_path, 1024 * 1024)
        .await
        .expect_err("over the limit");
    assert_eq!(over.code, ErrorCode::InvalidInput);
    let missing = driver
        .download(&ctx, &vm.vm_id, &format!("{}/nope", root.display()), 1024)
        .await
        .expect_err("missing file");
    assert_eq!(missing.code, ErrorCode::NotFound);
}

#[tokio::test]
async fn rackbay_refuses_unsafe_input_and_never_leaks_the_credential() {
    let fake = fake_rackbay::start().await;
    let driver = RackbayDriver::new();
    let good = ctx(SandboxKind::Rackbay, fake.url(), FAKE_TOKEN, &Value::Null);

    for bad_id in [
        "../vm-0001",
        "vm/0001",
        "vm 1",
        "",
        "vm-1?x=1",
        "-rf",
        "a..b",
    ] {
        let err = driver.inspect(&good, bad_id).await.expect_err(bad_id);
        assert_eq!(err.code, ErrorCode::InvalidInput, "{bad_id}");
        assert!(driver.destroy(&good, bad_id).await.is_err());
        assert!(driver.pause(&good, bad_id).await.is_err());
    }
    for bad_path in [
        "relative/file",
        "/workspace/../etc/passwd",
        "/a/./b",
        "/a\\b",
        "",
    ] {
        assert!(
            driver
                .upload(&good, "vm-0001", bad_path, b"x")
                .await
                .is_err(),
            "{bad_path}"
        );
        assert!(
            driver
                .download(&good, "vm-0001", bad_path, 10)
                .await
                .is_err(),
            "{bad_path}"
        );
    }
    assert!(
        fake.server.requests().is_empty(),
        "nothing unsafe ever reaches the provider"
    );

    // why: a plain-http address off this machine would send the bearer token in the clear
    for insecure in [
        "http://rackbay.example.com:7610",
        "http://10.0.0.5:7610",
        "http://169.254.169.254/latest",
        "ftp://127.0.0.1/",
        "https://user:pw@rackbay.example.com",
    ] {
        let bad = ctx(SandboxKind::Rackbay, insecure, FAKE_TOKEN, &Value::Null);
        let err = driver.create(&bad, &spec("x")).await.expect_err(insecure);
        assert!(
            matches!(
                err.code,
                ErrorCode::TransportInsecure | ErrorCode::InvalidInput
            ),
            "{insecure}: {err:?}"
        );
        let report = driver
            .probe(&bad)
            .await
            .expect("probe reports, never throws");
        assert!(!report.ok, "{insecure}");
    }
    assert!(fake.server.requests().is_empty());

    let wrong = ctx(
        SandboxKind::Rackbay,
        fake.url(),
        "rb_tok_wrong_but_secret",
        &Value::Null,
    );
    let err = driver.create(&wrong, &spec("x")).await.expect_err("401");
    assert_eq!(err.code, ErrorCode::ProviderUnavailable);
    assert!(err.message.contains("401"), "{}", err.message);
    assert!(
        !err.message.contains("rb_tok_wrong_but_secret") && !err.hint.contains("rb_tok_wrong"),
        "a provider that echoes the credential cannot make it appear in an error: {}",
        err.message
    );
    let report = driver.probe(&wrong).await.expect("probe");
    assert!(!report.ok);
    assert!(!report.detail.contains("rb_tok_wrong_but_secret"));

    fake.state.lock().fail_create = Some("host is full".to_string());
    let full = driver.create(&good, &spec("x")).await.expect_err("409");
    assert_eq!(full.code, ErrorCode::Conflict);
    assert!(full.message.contains("host is full"));
}
