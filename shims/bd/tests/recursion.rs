use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::os::fd::FromRawFd;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// A hang, not a slow start: macOS scans a freshly copied binary on its
/// first run, seconds on a loaded host; a recursing shim never ends.
const HUNG_AFTER: Duration = Duration::from_secs(30);

// The original failure was an infinite loop: regression tests need their own
// deadline even when the shim's guard or helper timeout is broken.
trait BoundedOutput {
    fn bounded_output(&mut self) -> std::io::Result<Output>;
}

impl BoundedOutput for Command {
    fn bounded_output(&mut self) -> std::io::Result<Output> {
        let mut out = tempfile::tempfile()?;
        let mut err = tempfile::tempfile()?;
        let mut child = self
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?)
            .process_group(0)
            .spawn()?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if start.elapsed() > HUNG_AFTER {
                // SAFETY: this child leads its own process group.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "bd shim hung",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        out.seek(SeekFrom::Start(0))?;
        err.seek(SeekFrom::Start(0))?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        out.read_to_end(&mut stdout)?;
        err.read_to_end(&mut stderr)?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }
}

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

struct Fixture {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    shim: PathBuf,
    real: PathBuf,
    path: std::ffi::OsString,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("embedded");
        fs::create_dir_all(repo.join(".beads")).unwrap();
        fs::write(
            repo.join(".beads/metadata.json"),
            r#"{"dolt_mode":"embedded"}"#,
        )
        .unwrap();
        let bin = tmp.path().join("shims");
        let alias = tmp.path().join("alias");
        let originals = tmp.path().join("originals");
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&originals).unwrap();
        symlink(&bin, &alias).unwrap();
        let shim = bin.join("bd");
        symlink(env!("CARGO_BIN_EXE_bd"), &shim).unwrap();
        let real = originals.join("bd");
        script(
            &real,
            "printf '%s' \"$PATH\" > \"$BD_TEST_CHILD_PATH\"; printf 'real:%s:%s\\n' \"$*\" \"$BEADS_ACTOR\"; exit 23",
        );
        // If helpers see the shim directory, this git emulates discovery that
        // calls bd again. With PATH cleaned, the trap must never run.
        script(
            &bin.join("git"),
            "echo invoked > \"$BD_TEST_HELPER_TRAP\"; bd where --json; exit 1",
        );
        let path = std::env::join_paths([
            bin,
            alias,
            originals,
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        Self {
            _tmp: tmp,
            repo,
            shim,
            real,
            path,
        }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.shim);
        cmd.current_dir(&self.repo)
            .env("PATH", &self.path)
            .env("BEADS_ACTOR", "test/embedded")
            .env("BD_TEST_CHILD_PATH", self._tmp.path().join("child-path"))
            .env("BD_TEST_HELPER_TRAP", self._tmp.path().join("helper-trap"))
            .env_remove("BD_REAL")
            .env_remove("VEGA_BD_SHIM_ACTIVE");
        cmd
    }
}

#[test]
fn embedded_fixture_skips_shim_dirs_and_preserves_output_and_status() {
    let f = Fixture::new();
    for args in [
        vec!["where", "--json"],
        vec!["dolt", "remote", "list"],
        vec!["backup", "--help"],
        vec!["dolt", "push"],
    ] {
        let out = f.command().args(&args).bounded_output().unwrap();
        assert_eq!(out.status.code(), Some(23));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("real:{}:test/embedded\n", args.join(" "))
        );
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !f._tmp.path().join("helper-trap").exists(),
            "metadata probes invoked git from the shim directory"
        );
        let child_path = fs::read_to_string(f._tmp.path().join("child-path")).unwrap();
        let dirs: Vec<_> = std::env::split_paths(&child_path).collect();
        assert!(!dirs.contains(&f.shim.parent().unwrap().to_path_buf()));
        assert!(!dirs.contains(&f._tmp.path().join("alias")));
    }
}

fn terminal_output(mut cmd: Command) -> (Output, String) {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: openpty initializes the two descriptors; the Files own them.
    let (mut master, slave) = unsafe {
        assert_eq!(
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            0
        );
        assert_eq!(libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        assert_eq!(libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        (fs::File::from_raw_fd(master), fs::File::from_raw_fd(slave))
    };
    let out = cmd.stdout(slave.try_clone().unwrap()).output().unwrap();
    drop(cmd);
    let mut bytes = Vec::new();
    // SAFETY: the master is still open. Read queued bytes while keeping a
    // slave fd alive, since closing it first can drop output on macOS.
    use std::os::fd::AsRawFd;
    assert_eq!(
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) },
        0
    );
    let e = master.read_to_end(&mut bytes).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
    let text = String::from_utf8(bytes).unwrap().replace("\r\n", "\n");
    (out, text)
}

#[test]
fn bead_links_are_for_tty_stdout_and_skip_json() {
    let f = Fixture::new();
    script(
        &f.real,
        r#"
      case "$*" in
        *--json*) printf '%s\n' '{"id":"web-app-0h4c.107"}' ;;
        *) printf '%s\n' '○ web-app-0h4c.107 P2 herdr-app fan-out' 'Created: 2026-11-30'
           printf '○ \033[32mweb-app-lhc\033[0m · Parent\nA \033[32mread-only\033[0m viewer takes 50-100 ms.\n' ;;
      esac
      if [ -t 1 ]; then printf 'terminal\n' >&2; fi
      exit 23
    "#,
    );

    let expected = concat!(
        "○ web-app-0h4c.107 P2 herdr-app fan-out\n",
        "Created: 2026-11-30\n",
        "○ \x1b[32mweb-app-lhc\x1b[0m · Parent\n",
        "A \x1b[32mread-only\x1b[0m viewer takes 50-100 ms.\n"
    );
    let redirected = f.command().arg("list").bounded_output().unwrap();
    assert_eq!(redirected.stdout, expected.as_bytes());
    assert_eq!(redirected.status.code(), Some(23));

    let mut cmd = f.command();
    cmd.arg("list");
    let (out, tty) = terminal_output(cmd);
    assert_eq!(out.status.code(), Some(23));
    assert_eq!(out.stderr, b"terminal\n");
    let link = |id| format!("\x1b]8;;vega-bead:{id}\x1b\\{id}\x1b]8;;\x1b\\");
    let linked = expected
        .replace("web-app-0h4c.107", &link("web-app-0h4c.107"))
        .replace("web-app-lhc", &link("web-app-lhc"));
    assert_eq!(tty, linked);

    for flag in ["--json", "--json=true"] {
        let mut cmd = f.command();
        cmd.args(["list", flag]);
        let (out, tty) = terminal_output(cmd);
        assert_eq!(out.status.code(), Some(23));
        assert_eq!(out.stderr, b"terminal\n");
        assert_eq!(tty, "{\"id\":\"web-app-0h4c.107\"}\n");
    }
}

#[test]
fn terminal_link_relay_preserves_signal_termination() {
    let f = Fixture::new();
    script(&f.real, "kill -TERM $$");
    let mut cmd = f.command();
    cmd.arg("list");
    let (out, _) = terminal_output(cmd);
    assert_eq!(out.status.signal(), Some(libc::SIGTERM));
}

#[test]
fn wrapper_override_cannot_recurse() {
    let f = Fixture::new();
    script(&f.real, "exec \"$BD_TEST_SHIM\" \"$@\"");
    let out = f
        .command()
        .env("BD_REAL", &f.real)
        .env("BD_TEST_SHIM", &f.shim)
        .arg("where")
        .bounded_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(126));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("recursive invocation blocked"));
}

#[test]
fn self_override_and_hardlink_on_path_are_skipped() {
    let f = Fixture::new();
    // Same filesystem as the test binary: a hardlink into /tmp fails with EXDEV where /tmp is a
    // separate mount (GitHub runners). Only this dir lives there; the fixture repo stays outside
    // the checkout so the shim cannot find vega's own .beads.
    let hard_tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let hard = hard_tmp.path().join("hard");
    fs::create_dir(&hard).unwrap();
    fs::hard_link(env!("CARGO_BIN_EXE_bd"), hard.join("bd")).unwrap();
    let path =
        std::env::join_paths(std::iter::once(hard.clone()).chain(std::env::split_paths(&f.path)))
            .unwrap();
    let out = f
        .command()
        .env("PATH", path)
        .env("BD_REAL", &f.shim)
        .arg("where")
        .bounded_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(23));
    let child_path = fs::read_to_string(f._tmp.path().join("child-path")).unwrap();
    assert!(!std::env::split_paths(&child_path).any(|dir| dir == hard));
}

#[test]
fn stuck_metadata_helper_cannot_delay_passthrough_indefinitely() {
    let f = Fixture::new();
    let helpers = f._tmp.path().join("helpers");
    fs::create_dir(&helpers).unwrap();
    script(&helpers.join("git"), "sleep 30");
    let path = std::env::join_paths(std::iter::once(helpers).chain(std::env::split_paths(&f.path)))
        .unwrap();
    let start = Instant::now();
    let out = f
        .command()
        .env("PATH", path)
        // vega-herdr's local Git limit (default 2 s) is what cuts the helper short.
        .env("VEGA_PROJECT_GIT_TIMEOUT_MS", "100")
        .arg("where")
        .bounded_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(23));
    // Well under the helper's 30 s: the probe limit cut it short. Not 5 s:
    // macOS scans each new fixture script on its first run.
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[test]
fn no_real_bd_fails_promptly_instead_of_reentering() {
    let f = Fixture::new();
    let path = std::env::join_paths([
        f.shim.parent().unwrap(),
        Path::new("/usr/bin"),
        Path::new("/bin"),
    ])
    .unwrap();
    let out = f
        .command()
        .env("PATH", path)
        .env("BD_REAL", &f.shim)
        .arg("where")
        .bounded_output()
        .unwrap();
    assert_eq!(out.status.code(), Some(127));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("shim_target_not_found"));
}

/// Run with BD_EMBEDDED_TEST_BIN=/absolute/path/to/original/bd. Kept opt-in
/// because bd (and support for embedded mode) is not a build prerequisite.
#[test]
fn real_embedded_bd_returns_promptly() {
    let Some(real) = std::env::var_os("BD_EMBEDDED_TEST_BIN") else {
        eprintln!("skipped: set BD_EMBEDDED_TEST_BIN to an embedded-capable bd");
        return;
    };
    let f = Fixture::new();
    fs::remove_dir_all(f.repo.join(".beads")).unwrap();
    assert!(Command::new("/usr/bin/git")
        .args(["init", "-q"])
        .arg(&f.repo)
        .status()
        .unwrap()
        .success());
    let mut init = Command::new(&real);
    init.current_dir(&f.repo).args([
        "init",
        "--non-interactive",
        "--skip-hooks",
        "--prefix",
        "fixture",
    ]);
    let result = vega_bd_sync::bd::run(init, Duration::from_secs(60));
    assert!(result.ok, "{}", result.out);
    let metadata = fs::read_to_string(f.repo.join(".beads/metadata.json")).unwrap();
    assert!(metadata.contains("embedded"), "{metadata}");
    for args in [
        vec!["where", "--json"],
        vec!["dolt", "remote", "list"],
        vec!["backup", "--help"],
    ] {
        let mut cmd = f.command();
        cmd.env("BD_REAL", &real).args(&args);
        let result = vega_bd_sync::bd::run(cmd, Duration::from_secs(15));
        assert!(result.ok && !result.timed_out, "{args:?}: {}", result.out);
    }
}

#[test]
fn member_worktree_routes_claims_and_rejects_ambiguous_registration() {
    let f = Fixture::new();
    let root = f._tmp.path().canonicalize().unwrap();
    let provision = |name| {
        assert!(Command::new("python3")
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../tests/fixtures/group-beads.py"
            ))
            .arg(&root)
            .arg(name)
            .status()
            .unwrap()
            .success());
    };
    provision("coord");
    script(&f.real, "echo \"$BEADS_DIR $BEADS_ACTOR\"");
    let run = |args: &[&str]| {
        f.command()
            .current_dir(root.join("sentinel"))
            .env_remove("BEADS_ACTOR")
            .env_remove("BEADS_DIR")
            .env("XDG_STATE_HOME", root.join("state"))
            .args(args)
            .bounded_output()
            .unwrap()
    };
    let claim = run(&["update", "fixture-1", "--claim"]);
    assert!(claim.status.success(), "{claim:?}");
    let output = String::from_utf8(claim.stdout).unwrap();
    assert!(
        output.starts_with(&format!("{} ", root.join("coord/.beads").display()))
            && output.trim().ends_with("/sentinel"),
        "{output}"
    );
    let guarded = run(&["dolt", "push"]);
    assert!(String::from_utf8_lossy(&guarded.stderr).contains("vegad syncs"));
    provision("second");
    let ambiguous = run(&["show", "fixture-1", "--json"]);
    assert!(!ambiguous.status.success());
    assert!(String::from_utf8_lossy(&ambiguous.stdout).contains("group_database_ambiguous"));
    // A native workspace in the member's main checkout takes precedence
    // even from its linked worktree. Explicit bd selectors bypass routing.
    // bd's per-user dir (no metadata.json) above the member is not a workspace.
    fs::create_dir(root.join(".beads")).unwrap();
    fs::write(root.join(".beads/machine-id"), "x").unwrap();
    let home = run(&["show", "fixture-1", "--json"]);
    assert!(String::from_utf8_lossy(&home.stdout).contains("group_database_ambiguous"));
    fs::create_dir(root.join("service/.beads")).unwrap();
    fs::write(root.join("service/.beads/metadata.json"), "{}").unwrap();
    let native = run(&["show", "fixture-1"]);
    assert!(native.status.success());
    assert!(String::from_utf8_lossy(&native.stdout).starts_with(' '));
    fs::remove_dir_all(root.join("service/.beads")).unwrap();
    assert!(run(&["--db", "/fixture/explicit", "show", "fixture-1"])
        .status
        .success());
    for name in ["coord", "second"] {
        fs::write(root.join(name).join(".vega/group.toml"), "members = []").unwrap();
    }
    let absent = run(&["show", "fixture-1", "--json"]);
    assert!(!absent.status.success());
    assert!(String::from_utf8_lossy(&absent.stdout).contains("group_database_missing"));
}
