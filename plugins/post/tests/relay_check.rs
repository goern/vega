#![cfg(all(unix, not(feature = "client-only")))]
//! Actual health CLI, real scratch lock/status/heartbeat, fake read-only mux.
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}
fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
struct Fixture {
    home: tempfile::TempDir,
    held: Option<File>,
}
impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let h = home.path();
        for dir in [
            "bin",
            ".local/bin",
            "state/vega/mux",
            "runtime",
            "config",
            "cache",
        ] {
            fs::create_dir_all(h.join(dir)).unwrap();
        }
        let py = Command::new("python3")
            .args(["-c", "import sys; print(sys.executable)"])
            .output()
            .unwrap();
        let py = String::from_utf8(py.stdout).unwrap();
        script(
            &h.join("bin/hc"),
            &format!("#!{}\n{}", py.trim(), include_str!("fixtures/hc-health.py")),
        );
        script(&h.join("bin/date"), "#!/bin/sh\necho test-time\n");
        script(
            &h.join(".local/bin/vega-post"),
            "#!/bin/sh\n[ \"$*\" = --version ] || exit 72\ncat \"$HOME/installed-version\"\n",
        );
        fs::write(h.join("mux-mode"), "ok").unwrap();
        let version = Command::new(env!("CARGO_BIN_EXE_vega-post"))
            .arg("--version")
            .output()
            .unwrap();
        assert!(version.status.success());
        fs::write(h.join("installed-version"), version.stdout).unwrap();
        let lock_path = h.join("state/vega/post-relay-testhost.lock");
        fs::write(&lock_path, std::process::id().to_string()).unwrap();
        let lock = File::options()
            .read(true)
            .write(true)
            .open(lock_path)
            .unwrap();
        lock.try_lock().unwrap();
        let fixture = Self {
            home,
            held: Some(lock),
        };
        let exe = fixture.home.path().join(".local/bin/vega-post");
        let m = fs::metadata(&exe).unwrap();
        let version = fs::read_to_string(fixture.home.path().join("installed-version")).unwrap();
        fixture.write("post-relay-testhost.json", &json!({
            "pid": std::process::id(), "version": version.trim().strip_prefix("vega-post ").unwrap(),
            "exe": exe, "exe_id": format!("{}:{}:{}:{}.{}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()),
            "started_ms": now()
        }));
        fixture.broker("connected");
        fixture.heartbeat(now());
        fixture
    }
    fn write(&self, name: &str, value: &Value) {
        fs::write(
            self.home.path().join("state/vega").join(name),
            value.to_string(),
        )
        .unwrap();
    }
    fn heartbeat(&self, at: u64) {
        self.write(
            "mux/inventory.rev",
            &json!({"rev":"test-revision", "at":at}),
        );
    }
    fn broker(&self, state: &str) {
        fs::write(
            self.home
                .path()
                .join("state/vega/post-relay-testhost.broker"),
            state,
        )
        .unwrap();
    }
    fn state(&self, change: impl FnOnce(&mut Value)) {
        let path = self.home.path().join("state/vega/post-relay-testhost.json");
        let mut v = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        change(&mut v);
        self.write("post-relay-testhost.json", &v);
    }
    fn command(&self, exe: &Path) -> Command {
        let h = self.home.path();
        let mut cmd = Command::new(exe);
        cmd.env_clear()
            .env("HOME", h)
            .env("XDG_STATE_HOME", h.join("state"))
            .env("XDG_CONFIG_HOME", h.join("config"))
            .env("XDG_RUNTIME_DIR", h.join("runtime"))
            .env("XDG_CACHE_HOME", h.join("cache"))
            .env("HC_SESSION", h.join("scratch-core"))
            .env("VEGA_POST_HOST", "testhost")
            .env("PATH", format!("{}:/usr/bin:/bin", h.join("bin").display()))
            .current_dir(h);
        cmd
    }
    fn run(&self, args: &[&str]) -> Output {
        let start = Instant::now();
        let mut cmd = self.command(Path::new(env!("CARGO_BIN_EXE_vega-post")));
        cmd.args(["relay", "check"]).args(args);
        let out = vega_herdr::output_within(&mut cmd, Duration::from_secs(12))
            .unwrap()
            .expect("health check must terminate");
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "health took {:?}",
            start.elapsed()
        );
        out
    }
    fn check(&self, failures: &[&str]) -> Value {
        let out = self.run(&["--json"]);
        let v: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stdout)));
        assert_eq!(
            out.status.code(),
            Some(i32::from(!failures.is_empty())),
            "{v}"
        );
        assert_eq!(v["ok"], failures.is_empty(), "{v}");
        let checks = v["checks"].as_array().unwrap();
        let failed: Vec<_> = checks
            .iter()
            .filter(|c| c["ok"] == false)
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert_eq!(failed, failures, "{v}");
        assert_eq!(checks.len(), 6);
        let delivery = checks.iter().find(|c| c["name"] == "delivery").unwrap();
        assert_eq!(
            v["omitted"].as_array().unwrap().is_empty(),
            !delivery["detail"]
                .as_str()
                .unwrap()
                .starts_with("not supported:")
        );
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        // Every probe must be a read. No sender, core lifecycle or Rex commands.
        assert!(fs::read_to_string(self.home.path().join("mux-reads"))
            .unwrap()
            .lines()
            .all(|l| l == "terminal.list"));
        v
    }
}

/// Full CLI and daemon integration in private HOME/XDG/HC_SESSION directories.
/// The fake mux answers inventory and process reads. The relay can attempt
/// other read-only subscriptions, but the delivery probe must never write.
#[test]
fn live_delivery_subscription_passes_without_mail_or_terminal_input() {
    use std::net::TcpListener;
    use std::process::{Child, Stdio};
    struct Proc(Child);
    impl Drop for Proc {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut f = Fixture::new();
    drop(f.held.take());
    let h = f.home.path();
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _broker = Proc(
        Command::new("nats-server")
            .args(["-js", "-a", "127.0.0.1", "-p", &port.to_string(), "-sd"])
            .arg(h.join("js"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let url = format!("nats://127.0.0.1:{port}");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let js = rt.block_on(async {
        let mut client = None;
        for _ in 0..100 {
            if let Ok(c) = async_nats::connect(&url).await {
                client = Some(c);
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let js = async_nats::jetstream::new(client.expect("scratch broker starts"));
        js.create_key_value(async_nats::jetstream::kv::Config {
            bucket: vega_registry::BUCKET.into(),
            history: 1,
            ..Default::default()
        })
        .await
        .unwrap();
        js.create_stream(async_nats::jetstream::stream::Config {
            name: "VEGA_HISTORY".into(),
            subjects: vec!["vega.history.>".into()],
            max_bytes: 1 << 30,
            discard: async_nats::jetstream::stream::DiscardPolicy::New,
            ..Default::default()
        })
        .await
        .unwrap();
        js
    });
    let cutover = h.join("state/vega/identity-cutover");
    fs::create_dir_all(&cutover).unwrap();
    let plan = json!({"schema":2,"host":"testhost","inbox_only":false,"mappings":[],"original":{},"writes":{},"remove":[],"registry":{"host":"testhost","backup":{},"projection":{}},"registry_reads":[],"owned":{}});
    fs::write(cutover.join("journal.json"), plan.to_string()).unwrap();
    fs::write(
        cutover.join("approved.json"),
        json!({"schema":2,"hosts":[plan],"grants":{}}).to_string(),
    )
    .unwrap();
    fs::write(
        cutover.join("complete.json"),
        json!({"schema":2,"host":"testhost"}).to_string(),
    )
    .unwrap();
    let installed = h.join(".local/bin/vega-post");
    fs::copy(env!("CARGO_BIN_EXE_vega-post"), &installed).unwrap();
    let log_path = h.join("relay.log");
    let _relay = Proc(
        f.command(&installed)
            .arg("relay")
            .env("VEGA_NATS_URL", &url)
            .env("VEGA_BOOT_EPOCH", "test-boot")
            // Match the 1 GiB stream above: a 10 GiB reservation needs that much free /tmp.
            .env("VEGA_TEST_HISTORY_MAX_BYTES", (1_i64 << 30).to_string())
            .env("VEGA_TEST_INBOX_MAX_BYTES", (1_i64 << 30).to_string())
            .stdout(File::create(&log_path).unwrap())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let until = Instant::now() + Duration::from_secs(30);
    while !fs::read_to_string(&log_path)
        .unwrap_or_default()
        .contains("relay: testhost watching")
    {
        assert!(
            Instant::now() < until,
            "{}",
            fs::read_to_string(&log_path).unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    // "watching" is logged before the loop's first turn. Until then the check
    // passes with delivery "not ready" in omitted; it never fails on a starting vegad.
    let (out, report) = loop {
        let out = f.run(&["--json"]);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{report}");
        assert_eq!(report["ok"], true);
        if report["omitted"] == json!([]) {
            break (out, report);
        }
        let omitted = report["omitted"][0].as_str().unwrap();
        assert!(omitted.starts_with("delivery: not ready: "), "{report}");
        assert!(Instant::now() < until, "{report}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(out.status.success());
    assert!(report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["name"] == "delivery"
            && c["detail"].as_str().unwrap().contains("observed loopback")));
    rt.block_on(async {
        for name in ["VEGA_INBOX_testhost", "VEGA_HISTORY"] {
            let mut stream = js.get_stream(name).await.unwrap();
            let state = &stream.info().await.unwrap().state;
            assert_eq!(state.messages, 0, "{name}");
            assert_eq!(state.last_sequence, 0, "{name}");
            // Vegad owns a permanent uber consumer; the probe adds none.
            assert!(state.consumer_count <= usize::from(name == "VEGA_INBOX_testhost"));
        }
    });
    assert!(!fs::read_to_string(log_path).unwrap().contains("seen:"));
    // The real relay's startup worker records the local core, even without
    // any terminal or agent traffic. Keep the health probe alone list-only.
    let stamp = h.join("state/vega/resume/core.json");
    while !stamp.exists() {
        assert!(
            Instant::now() < until,
            "resume worker did not record the core"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let sample: Value = serde_json::from_slice(&fs::read(stamp).unwrap()).unwrap();
    assert_eq!(sample["boot"], "test-boot");
    assert_eq!(sample["id"], "health-fixture");
    assert_eq!(sample["pid"], 92);
    let calls = fs::read_to_string(h.join("mux-reads")).unwrap();
    assert!(
        calls.lines().all(|method| matches!(
            method,
            "terminal.list" | "server.status" | "doc.get" | "events.subscribe"
        )),
        "{calls}"
    );
}

/// Old endpoint: the capability handshake must prevent any delivery request.
#[test]
fn old_vegad_is_not_supported_and_never_asked_to_publish() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let f = Fixture::new();
    let root = f.home.path().join("runtime/vega");
    fs::create_dir_all(&root).unwrap();
    let listener = UnixListener::bind(root.join("vegad.sock")).unwrap();
    let api = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let mut io = BufReader::new(stream);
        let mut requests = Vec::new();
        loop {
            let mut line = String::new();
            if io.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            requests.push(request["method"].as_str().unwrap().to_string());
            let result = json!({"version":"old","schema":1,"methods":["hello","health"]});
            writeln!(
                io.get_mut(),
                "{}",
                json!({"id":request["id"],"result":result})
            )
            .unwrap();
        }
        requests
    });
    let report = f.check(&[]);
    assert!(report["omitted"][0]
        .as_str()
        .unwrap()
        .contains("not supported"));
    assert_eq!(api.join().unwrap(), ["hello", "hello"]);
}

#[test]
fn delivery_endpoint_stall_shares_the_five_second_probe_budget() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    let f = Fixture::new();
    let root = f.home.path().join("runtime/vega");
    fs::create_dir_all(&root).unwrap();
    let listener = UnixListener::bind(root.join("vegad.sock")).unwrap();
    let api = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let mut io = BufReader::new(stream);
        loop {
            let mut line = String::new();
            if io.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let request: Value = serde_json::from_str(&line).unwrap();
            if request["method"] == "delivery.probe" {
                // Wait for the client's deadline to close the connection.
                line.clear();
                assert_eq!(io.read_line(&mut line).unwrap(), 0);
                break;
            }
            let result = json!({"version":"test","schema":1,"methods":["hello","delivery.probe"]});
            writeln!(
                io.get_mut(),
                "{}",
                json!({"id":request["id"],"result":result})
            )
            .unwrap();
        }
    });
    f.check(&["delivery"]);
    api.join().unwrap();
}

#[test]
fn missing_api_is_reported_in_status_and_fails_delivery_instead_of_being_omitted() {
    let f = Fixture::new();
    for state in ["starting", "unavailable: vegad API already listening"] {
        f.write(
            "post-relay-testhost.api.json",
            &json!({"pid": std::process::id(), "state": state}),
        );
        let report = f.check(&["delivery"]);
        assert_eq!(report["omitted"], json!([]));
        let delivery = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "delivery")
            .unwrap();
        assert_eq!(delivery["detail"], format!("delivery API {state}"));
        for json in [true, false] {
            let mut command = f.command(Path::new(env!("CARGO_BIN_EXE_vega-post")));
            command.args(["relay", "status"]);
            if json {
                command.arg("--json");
            }
            let out = command.output().unwrap();
            assert!(out.status.success());
            if json {
                let status: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(status["api"], state);
            } else {
                assert!(String::from_utf8(out.stdout)
                    .unwrap()
                    .contains(&format!("api: {state}")));
            }
        }
    }
    // A previous relay's failure must not taint the current lock holder.
    f.write(
        "post-relay-testhost.api.json",
        &json!({"pid": 0, "state": "unavailable"}),
    );
    f.check(&[]);
}

#[test]
fn healthy_and_known_local_mode_pass() {
    let f = Fixture::new();
    f.check(&[]);
    f.broker("local (no broker configured: VEGA_NATS_URL, ~/.config/vega/nats.url)");
    f.check(&[]);
    let out = f.run(&[]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("checks[6]{name,ok,detail}:"));
    assert!(text.contains("login_service:"));
    for name in ["vegad", "version", "broker", "mux", "inventory", "delivery"] {
        assert!(text.contains(&format!("  {name},true,")), "{text}");
    }
    assert!(text.contains("\"local (no broker configured:"));
}

#[test]
fn login_service_is_information_and_does_not_change_the_health_verdict() {
    let f = Fixture::new();
    assert_eq!(f.check(&[])["login_service"]["state"], "not installed");
    let h = f.home.path();
    for manager in ["launchctl", "systemctl"] {
        script(
            &h.join("bin").join(manager),
            "#!/bin/sh\nprintf 'LoadState=loaded\\nActiveState=active\\nstate = not running\\n'\n",
        );
    }
    let path = if cfg!(target_os = "macos") {
        h.join("Library/LaunchAgents/vega.vegad-start.plist")
    } else {
        h.join("config/systemd/user/vega-vegad-start.service")
    };
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "fixture service").unwrap();
    if cfg!(target_os = "linux") {
        let link = path
            .parent()
            .unwrap()
            .join("default.target.wants/vega-vegad-start.service");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&path, link).unwrap();
    }
    let report = f.check(&[]);
    assert_eq!(report["login_service"]["state"], "installed");
    assert_eq!(report["login_service"]["loaded"], true);
    assert_eq!(
        report["login_service"]["runtime"],
        if cfg!(target_os = "macos") {
            "not running"
        } else {
            "active"
        }
    );
}
#[test]
fn stopped_and_missing_or_wrong_pid_status_fail() {
    let mut f = Fixture::new();
    drop(f.held.take());
    f.check(&["vegad", "version", "broker"]);
    let f = Fixture::new();
    f.state(|v| v["pid"] = json!(0));
    f.check(&["version"]);
    fs::remove_file(f.home.path().join("state/vega/post-relay-testhost.json")).unwrap();
    f.check(&["version"]);
}
#[test]
fn mismatched_unknown_or_stale_version_fails() {
    let f = Fixture::new();
    f.state(|v| v["version"] = json!("old version"));
    f.check(&["version"]);
    f.state(|v| v["version"] = Value::Null);
    f.check(&["version"]);
    let f = Fixture::new();
    f.state(|v| v["exe_id"] = json!("replaced image"));
    f.check(&["version"]);
    let f = Fixture::new();
    fs::remove_file(f.home.path().join(".local/bin/vega-post")).unwrap();
    f.check(&["version"]);
}
#[test]
fn unknown_or_missing_broker_fails() {
    let f = Fixture::new();
    for state in ["", "unknown", "identity quiesced (migration)"] {
        f.broker(state);
        f.check(&["broker"]);
    }
    fs::remove_file(f.home.path().join("state/vega/post-relay-testhost.broker")).unwrap();
    f.check(&["broker"]);
}
#[test]
fn mux_error_malformed_missing_and_timeout_fail() {
    let f = Fixture::new();
    for mode in ["error", "malformed", "stall"] {
        fs::write(f.home.path().join("mux-mode"), mode).unwrap();
        f.check(&["mux"]);
    }
    fs::remove_file(f.home.path().join("bin/hc")).unwrap();
    // No mux read is logged in the missing-binary case; prior reads remain.
    f.check(&["mux"]);
}
#[test]
fn missing_malformed_old_and_future_inventory_fail() {
    let f = Fixture::new();
    let p = f.home.path().join("state/vega/mux/inventory.rev");
    fs::remove_file(&p).unwrap();
    f.check(&["inventory"]);
    for text in ["not JSON", "{}", "{\"rev\":\"r\",\"at\":\"bad\"}"] {
        fs::write(&p, text).unwrap();
        f.check(&["inventory"]);
    }
    for at in [0, now() - 15000, now() + 60000] {
        f.heartbeat(at);
        f.check(&["inventory"]);
    }
}
#[test]
fn installed_version_and_status_helpers_have_deadlines() {
    for (helper, check) in [(".local/bin/vega-post", "version"), ("bin/date", "vegad")] {
        let f = Fixture::new();
        let h = f.home.path();
        assert!(Command::new("mkfifo")
            .arg(h.join("helper-block"))
            .status()
            .unwrap()
            .success());
        script(
            &h.join(helper),
            "#!/bin/sh\necho started > \"$HOME/helper-started\"\nexec cat \"$HOME/helper-block\"\n",
        );
        // The FIFO has no writer: only the subprocess deadline can end this
        // helper. Other probes may also time out on a loaded host; their health
        // is not controlled here. Fixture::run bounds the entire CLI check.
        let out = f.run(&["--json"]);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(1), "{report}");
        assert_eq!(report["ok"], false, "{report}");
        assert_eq!(
            fs::read_to_string(h.join("helper-started")).unwrap(),
            "started\n"
        );
        let result = report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == check)
            .unwrap();
        assert_eq!(result["ok"], false, "{report}");
        assert_eq!(result["detail"], "probe timed out after 5 s", "{report}");
    }
}
#[test]
fn blocked_inventory_file_has_a_deadline() {
    let f = Fixture::new();
    let p = f.home.path().join("state/vega/mux/inventory.rev");
    fs::remove_file(&p).unwrap();
    assert!(Command::new("mkfifo").arg(p).status().unwrap().success());
    f.check(&["inventory"]);
}
#[test]
fn all_failures_are_reported_together_and_usage_is_rejected() {
    let mut f = Fixture::new();
    drop(f.held.take());
    fs::write(f.home.path().join("mux-mode"), "error").unwrap();
    f.heartbeat(0);
    f.check(&["vegad", "version", "broker", "mux", "inventory"]);
    let out = f.run(&["--unknown"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stdout).contains("--json"));
    let out = f.run(&["unexpected"]);
    assert_eq!(out.status.code(), Some(2));
    let out = f.run(&["--help"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("--json"));
}

#[test]
fn first_api_attempt_finishes_before_blocking_identity_preparation() {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    // A regular startup and an exhausted fast retry must both precede identity.
    for busy in [false, true] {
        let mut f = Fixture::new();
        drop(f.held.take());
        let h = f.home.path();
        let cutover = h.join("state/vega/identity-cutover");
        fs::create_dir_all(&cutover).unwrap();
        let fifo = cutover.join("approved.json");
        let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: name is a valid NUL-terminated scratch path.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let endpoint = h.join("runtime/vega/vegad.sock");
        fs::create_dir_all(endpoint.parent().unwrap()).unwrap();
        let foreign = busy.then(|| std::os::unix::net::UnixListener::bind(&endpoint).unwrap());
        let inode = foreign
            .as_ref()
            .map(|_| fs::metadata(&endpoint).unwrap().ino());
        let launcher = h.join("start-relay");
        // Seed the previous image's ready record with the exact exec PID.
        script(
            &launcher,
            r#"#!/bin/sh
printf '{"pid":%s,"state":"ready"}' "$$" > "$HOME/state/vega/post-relay-testhost.api.json"
exec "$1" relay
"#,
        );
        let mut command = f.command(Path::new("/bin/sh"));
        command
            .arg(&launcher)
            .arg(env!("CARGO_BIN_EXE_vega-post"))
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        struct Relay(std::process::Child);
        impl Drop for Relay {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut relay = Relay(command.spawn().unwrap());
        let until = Instant::now() + Duration::from_secs(20);
        let mut writer = loop {
            // A writer can open only once identity has begun its synchronous read.
            match fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&fifo)
            {
                Ok(writer) => break writer,
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => (),
                Err(e) => panic!("identity FIFO: {e}"),
            }
            assert!(
                relay.0.try_wait().unwrap().is_none(),
                "relay exited before identity"
            );
            assert!(Instant::now() < until, "identity read deadline");
            std::thread::sleep(Duration::from_millis(10));
        };
        let state: Value = serde_json::from_slice(
            &fs::read(h.join("state/vega/post-relay-testhost.api.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(state["pid"], relay.0.id());
        if busy {
            assert!(
                state["state"].as_str().unwrap().starts_with("unavailable:"),
                "{state}"
            );
            assert_eq!(Some(fs::metadata(&endpoint).unwrap().ino()), inode);
        } else {
            let mut client = vega_api::Client::connect(&endpoint).unwrap();
            client.call("hello", json!({})).unwrap();
            client.call("health", json!({})).unwrap();
            assert_eq!(state["state"], "ready");
        }
        writer.write_all(b"{}").unwrap();
        drop(writer);
        drop(relay);
    }
}
