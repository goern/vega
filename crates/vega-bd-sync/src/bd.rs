//! Running bd (and dolt) for a project: a timeout, the progress spinner
//! stripped from the output, and the outcome of a pull or push classified.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::store::Project;

/// The output of a finished (or killed) command: success and the cleaned
/// stdout plus stderr.
#[derive(Debug, Clone)]
pub struct Run {
    pub ok: bool,
    pub out: String,
    pub timed_out: bool,
}

/// Runs `cmd` with stdin closed; kills it after `limit`.
pub fn run(mut cmd: Command, limit: Duration) -> Run {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Run {
                ok: false,
                out: e.to_string(),
                timed_out: false,
            }
        }
    };
    // Drain both pipes on threads: a chatty child must not block on a full pipe.
    let drain = |r: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn Read + Send>),
    );
    let start = Instant::now();
    // Poll in short steps (up to 10 ms): most dolt calls end within ~100 ms, and the former
    // fixed 50 ms step added up to half of that again to each of them.
    let mut pause = Duration::from_millis(1);
    let (ok, timed_out) = loop {
        match child.try_wait() {
            Ok(Some(st)) => break (st.success(), false),
            Ok(None) if start.elapsed() >= limit => {
                let _ = child.kill();
                let _ = child.wait();
                break (false, true);
            }
            Ok(None) => {
                thread::sleep(pause);
                pause = (pause * 2).min(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break (false, false);
            }
        }
    };
    let mut text = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&err.join().unwrap_or_default()));
    Run {
        ok,
        out: clean(&text),
        timed_out,
    }
}

/// Drops dolt's progress spinner (`- Fetching...\ Fetching...`, joined by
/// carriage returns, or by backspaces in dolt 2.1) and blank lines.
pub fn clean(text: &str) -> String {
    text.replace('\u{8}', "")
        .split('\n')
        .map(|line| {
            let last = line.rsplit('\r').next().unwrap_or(line);
            strip_spinner(last).trim().to_string()
        })
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn strip_spinner(mut s: &str) -> &str {
    loop {
        let t = s.trim_start();
        let mut chars = t.chars();
        let spin =
            matches!(chars.next(), Some('-' | '\\' | '|' | '/')) && chars.next() == Some(' ');
        if !spin {
            return t;
        }
        // `- Fetching...` up to and including its `...`.
        match t.find("...") {
            Some(i) => s = &t[i + 3..],
            None => return t,
        }
    }
}

/// The last line of `out` that says something: the error, usually.
pub fn last_line(out: &str) -> String {
    // bd sql --json reports failures as a pretty-printed error object.
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(out) {
        if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
            return error.chars().take(300).collect();
        }
    }
    let line = out
        .lines()
        .rev()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or("");
    line.chars().take(300).collect()
}

/// bd's pre-push integrity check (fsck) limit. bd's default is too short for
/// a store near 1 GB (spellkave, 894 MB: `fsck did not complete within the
/// configured timeout`); 5m was still too short for its 1.4 GB store on a
/// loaded rhea (2026-12-11). A `BEADS_FSCK_TIMEOUT` in vegad's env wins.
pub const FSCK_TIMEOUT: &str = "15m";

/// Outer deadline for a sync push and default for bd's CLI transfer budget.
pub const PUSH_LIMIT: Duration = Duration::from_secs(20 * 60);

fn default_timeout(command: &mut Command, name: &str, limit: Duration) {
    if std::env::var_os(name).is_none() {
        command.env(name, format!("{}s", limit.as_secs()));
    }
}

/// A bd command for project `p`, with vegad's actor. It runs in the checkout
/// `vega bd init` ran in; once that worktree is removed, in the dir that
/// holds `.beads` (bd puts it next to the git common dir).
/// bd's variables that send it to a remote Dolt server, for example an
/// estate-wide `~/.zshenv` export. A provisioned clone talks to its own local
/// server and replicates through vegad, so these must not reach its bd: the
/// remote has no such database (`vega bd status`: "Access denied for user").
pub const REMOTE_SERVER_ENV: [&str; 3] = [
    "BEADS_DOLT_SERVER_HOST",
    "BEADS_DOLT_SERVER_PORT",
    "BEADS_DOLT_SERVER_USER",
];

pub fn bd(p: &Project, actor: &str) -> Command {
    let dir = if p.dir.is_dir() {
        p.dir.as_path()
    } else {
        p.beads_dir().and_then(Path::parent).unwrap_or(&p.dir)
    };
    let mut c = Command::new(&p.bd);
    c.current_dir(dir).env("BEADS_ACTOR", actor);
    for name in REMOTE_SERVER_ENV {
        c.env_remove(name);
    }
    if std::env::var_os("BEADS_FSCK_TIMEOUT").is_none() {
        c.env("BEADS_FSCK_TIMEOUT", FSCK_TIMEOUT);
    }
    // bd can still delegate transfers (e.g. pulls) to the dolt CLI.
    default_timeout(&mut c, "BEADS_CLI_TRANSFER_TIMEOUT", PUSH_LIMIT);
    c
}

/// What a pull or push came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Ok,
    /// A merge conflict: bd aborted the merge; an operator resolves it.
    Conflict(String),
    /// A push the remote rejected as non-fast-forward: pull first, retry.
    Behind(String),
    /// The endpoint or transfer client is unavailable. Retry later, backing
    /// off on pushes.
    Unreachable(String),
    /// No conflict, a transient failure (bd's auto-commit raced an agent's
    /// write, a peer pushed after bd's fetch, bd restarted its local server
    /// on a new port, a remote's HTTP 400). Retry a pull once immediately
    /// (using [`FAST_FORWARD_SQL`] if [`fast_forwardable`]). Back off on pushes.
    Retry(String),
    /// Anything else (a missing database, a rejected push): stop.
    Failed(String),
}

/// Classifies a finished pull or push by bd's and dolt's messages
/// (bd 1.3.1, dolt 2.4.0; observed in docs/design/beads-sync.md).
pub fn classify(r: &Run) -> Outcome {
    if r.ok {
        return Outcome::Ok;
    }
    let msg = last_line(&r.out);
    let lower = r.out.to_lowercase();
    if r.timed_out {
        Outcome::Unreachable(format!("timed out: {msg}"))
    } else if lower.contains("failed to commit pending changes before pull") {
        // Pull never reached its merge. Reopening/aborting a merge here could
        // disturb the pending local writes; leave them for operator inspection.
        Outcome::Failed(format!(
            "pre-pull commit failed; pending local changes require operator inspection: {msg}"
        ))
    } else if lower.contains("merge conflict") || lower.contains("conflicts in") {
        Outcome::Conflict(msg)
    } else if lower.contains("cannot merge with uncommitted changes")
        || lower.contains("http status: 400")
        || fast_forwardable(&lower)
        || lower.contains("invalid connection")
        || lower.contains("bad connection")
    {
        Outcome::Retry(msg)
    } else if lower.contains("tip of your current branch is behind")
        || lower.contains("non-fast-forward")
    {
        Outcome::Behind(msg)
    } else if lower.contains("code = unavailable")
        || lower.contains("code = deadlineexceeded")
        || lower.contains("connection refused")
        || lower.contains("no such host")
        || lower.contains("i/o timeout")
    {
        Outcome::Unreachable(msg)
    } else {
        Outcome::Failed(msg)
    }
}

/// bd's pull merged nothing, but the local branch is behind the remote tip
/// (a peer pushed after bd's fetch; vega-lhc.130): a fast-forward fixes it.
pub fn fast_forwardable(msg: &str) -> bool {
    msg.to_lowercase().contains("fast-forwardable")
}

/// The fast-forward a [`fast_forwardable`] pull needs, through bd's server
/// (`dolt pull origin main` by hand, without restarting the server); it
/// fails rather than merge when the branches diverged.
pub const FAST_FORWARD_SQL: &str = "CALL DOLT_PULL('origin', 'main', '--ff-only')";

/// `DOLT_PULL` for the sync pull, through bd's server. `bd dolt pull` leaves the remote user at
/// `root`; with a `user` ([`remote_user`]), pull by SQL with `--user` (the server reads the
/// password from its environment). `None`: no user, `bd dolt pull` as before.
pub fn pull_sql(user: Option<&str>) -> Option<String> {
    user_pull_sql(user?, false)
}

/// [`FAST_FORWARD_SQL`] with `--user` when a `user` is given.
pub fn fast_forward_sql(user: Option<&str>) -> String {
    user.and_then(|u| user_pull_sql(u, true))
        .unwrap_or_else(|| FAST_FORWARD_SQL.to_string())
}

fn user_pull_sql(user: &str, ff_only: bool) -> Option<String> {
    if user.is_empty() {
        return None;
    }
    let tail = if ff_only { ", '--ff-only'" } else { "" };
    Some(format!(
        "CALL DOLT_PULL('--user', '{}', 'origin', 'main'{tail})",
        user.replace('\'', "''")
    ))
}

/// Always push through the server that owns the database directory. The
/// standalone dolt CLI can stall on that directory while the server is live.
pub fn push_sql(user: Option<&str>) -> String {
    match user.filter(|u| !u.is_empty()) {
        Some(u) => format!(
            "CALL DOLT_PUSH('--user', '{}', 'origin', 'main')",
            u.replace('\'', "''")
        ),
        None => "CALL DOLT_PUSH('origin', 'main')".into(),
    }
}

/// Run either the normal pull or its fast-forward retry.
pub(crate) fn pull(mut command: Command, limit: Duration) -> Outcome {
    match transfer(&mut command, limit) {
        Ok(_) => Outcome::Ok,
        Err(e) => e,
    }
}

/// The current clone's server, resolved by bd on every attempt since the
/// port can change on restart. Never fall back to an embedded CLI push.
#[derive(serde::Deserialize)]
struct LocalServer {
    backend: String,
    embedded: bool,
    host: String,
    port: u16,
    database: String,
    user: String,
    tls: bool,
    connection_ok: Option<bool>,
}

impl LocalServer {
    fn parse(raw: &[u8], database: &str) -> Result<Self, Outcome> {
        let server: Self = serde_json::from_slice(raw)
            .map_err(|_| Outcome::Failed("bd dolt show returned no server configuration".into()))?;
        if server.backend != "dolt"
            || server.embedded
            || !matches!(server.host.as_str(), "127.0.0.1" | "localhost" | "::1")
            || server.port == 0
            || server.database != database
            || !valid_database(database)
            || server.user.is_empty()
        {
            return Err(Outcome::Failed(format!(
                "bd dolt show did not identify a local Dolt server for {database}"
            )));
        }
        if server.connection_ok == Some(false) {
            return Err(Outcome::Unreachable("local Dolt server unavailable".into()));
        }
        Ok(server)
    }

    fn client(&self, bd: &Command) -> Command {
        // vegad may have a shorter PATH than the shell that registered bd.
        let sibling = Path::new(bd.get_program())
            .with_file_name(format!("dolt{}", std::env::consts::EXE_SUFFIX));
        let mut sql = if sibling.is_absolute() && sibling.is_file() {
            Command::new(sibling)
        } else {
            Command::new("dolt")
        };
        if let Some(dir) = bd.get_current_dir() {
            sql.current_dir(dir);
        }
        // dolt 2.7.2 formats the address as "<host>:<port>".
        let host = match self.host.as_str() {
            "::1" => "[::1]",
            host => host,
        };
        // This is the local server account. Only the server uses the remote
        // credentials. An explicit empty password keeps dolt noninteractive.
        sql.env("DOLT_CLI_PASSWORD", "")
            .args(["--host", host, "--port", &self.port.to_string()])
            .args(["--user", &self.user, "--use-db", &self.database]);
        if !self.tls {
            sql.arg("--no-tls");
        }
        sql.args(["sql", "-r", "json", "-q"]);
        sql
    }
}

/// Push committed main via the clone's sql-server. bd 1.3.4's raw SQL path
/// still cuts off a long query after 10 s with BEADS_DOLT_POOL_READ_TIMEOUT
/// set. Use its endpoint discovery, then give dolt sql the remaining budget.
pub fn push(mut command: Command, database: &str, user: Option<&str>, limit: Duration) -> Outcome {
    let start = Instant::now();
    command.args(["dolt", "show", "--json"]);
    let discovery = limit.min(Duration::from_secs(30));
    let out = match transfer(&mut command, discovery) {
        Ok(out) => out,
        Err(e) => return e,
    };
    let server = match LocalServer::parse(&out, database) {
        Ok(server) => server,
        Err(e) => return e,
    };
    let mut sql = server.client(&command);
    sql.arg(push_sql(user));
    match transfer(&mut sql, limit.saturating_sub(start.elapsed())) {
        Ok(out) => push_result(&out),
        Err(e) => e,
    }
}

/// Include descendants and pipe drains in the outer deadline. In particular,
/// a CLI transfer underneath a pull can outlive vegad's seven-minute pull limit.
fn transfer(command: &mut Command, limit: Duration) -> Result<Vec<u8>, Outcome> {
    if limit.is_zero() {
        return Err(Outcome::Unreachable("transfer deadline elapsed".into()));
    }
    let output = match vega_herdr::output_within(command, limit) {
        Ok(Some(output)) => output,
        Ok(None) => {
            return Err(Outcome::Unreachable(format!(
                "transfer timed out after {limit:?}"
            )))
        }
        Err(e) => {
            let program = command.get_program().to_string_lossy();
            let msg = format!("cannot run {program}: {e}");
            // A missing executable can return after an update. A transfer
            // that never started needs no manual conflict resolution.
            return Err(if e.kind() == std::io::ErrorKind::NotFound {
                Outcome::Unreachable(msg)
            } else {
                Outcome::Failed(msg)
            });
        }
    };
    if !output.status.success() {
        return Err(classify(&Run {
            ok: false,
            out: clean(&format!(
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )),
            timed_out: false,
        }));
    }
    Ok(output.stdout)
}

/// A successful SQL query can still report a nonzero procedure status.
fn push_result(out: &[u8]) -> Outcome {
    #[derive(serde::Deserialize)]
    struct ResultSet {
        rows: [serde_json::Value; 1],
    }
    let Ok(ResultSet { rows: [row] }) = serde_json::from_slice(out) else {
        return Outcome::Failed("expected one DOLT_PUSH result row".into());
    };
    match row["status"]
        .as_u64()
        .or_else(|| row["status"].as_str()?.parse().ok())
    {
        Some(0) => Outcome::Ok,
        Some(_) => classify(&Run {
            ok: false,
            out: row["message"]
                .as_str()
                .unwrap_or("DOLT_PUSH failed")
                .to_string(),
            timed_out: false,
        }),
        None => Outcome::Failed("missing DOLT_PUSH status".into()),
    }
}

/// Ahead, behind (against the remote-tracking `origin/main`, as of the last
/// fetch) and the head commit.
#[derive(Debug, Clone, PartialEq)]
pub struct Counts {
    pub ahead: u64,
    pub behind: u64,
    pub head: String,
}

pub const COUNTS_SQL: &str = "select (select count(*) from dolt_log('remotes/origin/main..main')) as ahead, (select count(*) from dolt_log('main..remotes/origin/main')) as behind, hashof('main') as head";

/// Parses `bd sql --json` output of [`COUNTS_SQL`].
pub fn parse_counts(out: &str) -> Option<Counts> {
    let start = out.find('[')?;
    let v: serde_json::Value = serde_json::from_str(&out[start..]).ok()?;
    let row = v.get(0)?;
    let num = |k: &str| {
        row.get(k)
            .and_then(|x| x.as_u64().or_else(|| x.as_str()?.parse().ok()))
    };
    Some(Counts {
        ahead: num("ahead")?,
        behind: num("behind")?,
        head: row.get("head")?.as_str()?.to_string(),
    })
}

/// Whether the remote holds `database`, without downloading it: a fetch of
/// a branch that does not exist into a throwaway repo. An existing database
/// answers `invalid ref spec`; a missing one `database not found`.
#[derive(Debug, Clone, PartialEq)]
pub enum Probe {
    Exists,
    Missing,
    Unreachable(String),
    Unknown(String),
}

/// The user for dolt remote calls, `DOLT_REMOTE_USER` when set: dolt only reads the password,
/// `DOLT_REMOTE_PASSWORD`, from the environment and defaults the user to `root`.
pub fn remote_user() -> Option<String> {
    std::env::var("DOLT_REMOTE_USER")
        .ok()
        .filter(|u| !u.is_empty())
}

/// Arguments for a `dolt` subcommand that talks to a remote: `--user <user>` when given, then
/// `rest`.
pub fn remote_args(user: Option<&str>, sub: &str, rest: &[&str]) -> Vec<String> {
    let mut a = vec![sub.to_string()];
    if let Some(u) = user {
        a.extend(["--user".to_string(), u.to_string()]);
    }
    a.extend(rest.iter().map(|r| r.to_string()));
    a
}

/// `user`: see [`remote_user`].
pub fn probe(dolt: &Path, url: &str, scratch: &Path, user: Option<&str>) -> Probe {
    let init = {
        let mut c = Command::new(dolt);
        c.current_dir(scratch)
            .args(["init", "--name", "vega", "--email", "vega@localhost"]);
        run(c, Duration::from_secs(30))
    };
    if !init.ok {
        return Probe::Unknown(format!("dolt init: {}", last_line(&init.out)));
    }
    let mut add = Command::new(dolt);
    add.current_dir(scratch)
        .args(["remote", "add", "probe", url]);
    let add = run(add, Duration::from_secs(10));
    if !add.ok {
        return Probe::Unknown(format!("dolt remote add: {}", last_line(&add.out)));
    }
    let mut fetch = Command::new(dolt);
    fetch.current_dir(scratch).args(remote_args(
        user,
        "fetch",
        &[
            "probe",
            "refs/heads/vega-probe-none:refs/remotes/probe/none",
        ],
    ));
    probe_result(&run(fetch, Duration::from_secs(60)))
}

pub fn probe_result(r: &Run) -> Probe {
    let lower = r.out.to_lowercase();
    if lower.contains("invalid ref spec") || r.ok {
        Probe::Exists
    } else if lower.contains("database not found") {
        Probe::Missing
    } else {
        match classify(r) {
            Outcome::Unreachable(m) => Probe::Unreachable(m),
            _ => Probe::Unknown(last_line(&r.out)),
        }
    }
}

/// The URL/path-safe subset of Dolt database names `vega bd` accepts.
/// Hyphens require SQL identifier quoting; `create_database` uses backticks.
pub fn valid_database(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// What `CREATE DATABASE` on the remote's SQL port came to.
#[derive(Debug, Clone, PartialEq)]
pub enum Create {
    Ok,
    /// Wrong password or a user without the CREATE grant.
    Denied(String),
    Unreachable(String),
    Failed(String),
}

/// Creates `database` on the remote's SQL server (`host:port`) as `user`:
/// `CREATE DATABASE IF NOT EXISTS`, the only statement vega sends there, so
/// an existing database (another clone won the race) is left untouched. The
/// password reaches `dolt sql` through `DOLT_CLI_PASSWORD`, never argv; dolt's
/// messages do not echo it. Runs in `dir` (any dir; no repo needed).
pub fn create_database(
    dolt: &Path,
    endpoint: &str,
    user: &str,
    password: &str,
    database: &str,
    dir: &Path,
) -> Create {
    if !valid_database(database) {
        return Create::Failed(format!("database `{database}` is not a plain name"));
    }
    let Some((host, port)) = endpoint.rsplit_once(':') else {
        return Create::Failed(format!("SQL endpoint `{endpoint}` is not host:port"));
    };
    let mut c = Command::new(dolt);
    c.current_dir(dir)
        .env("DOLT_CLI_PASSWORD", password)
        .args(["--host", host, "--port", port, "--user", user])
        // titan's sql-server has no TLS; the tailnet encrypts.
        .arg("--no-tls")
        .args(["sql", "-q"])
        .arg(format!("CREATE DATABASE IF NOT EXISTS `{database}`"));
    create_result(&run(c, Duration::from_secs(60)))
}

pub fn create_result(r: &Run) -> Create {
    if r.ok {
        return Create::Ok;
    }
    let msg = last_line(&r.out);
    let lower = r.out.to_lowercase();
    if lower.contains("access denied") || lower.contains("command denied") {
        Create::Denied(msg)
    } else if r.timed_out
        || lower.contains("connection refused")
        || lower.contains("no such host")
        || lower.contains("i/o timeout")
    {
        Create::Unreachable(msg)
    } else {
        Create::Failed(msg)
    }
}

/// A local dolt sql-server with remotesapi for tests (as on titan).
#[cfg(test)]
pub(crate) mod testsrv {
    use super::run;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    /// dolt on PATH, if any: tests that need it skip without it.
    pub fn dolt() -> Option<PathBuf> {
        std::env::var_os("PATH").and_then(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join("dolt"))
                .find(|p| p.is_file())
        })
    }

    /// An executable `dolt` script in `dir` running `body`. It is run once before it is
    /// returned, retrying ETXTBSY: a fork in a parallel test may still hold the write fd.
    pub fn fake_dolt(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("dolt");
        fs::write(
            &p,
            format!("#!/bin/sh\n[ \"$1\" = --warmup ] && exit 0\n{body}\n"),
        )
        .unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        for _ in 0..50 {
            match Command::new(&p).arg("--warmup").status() {
                Err(e) if e.raw_os_error() == Some(26) => thread::sleep(Duration::from_millis(20)),
                r => {
                    assert!(r.unwrap().success());
                    return p;
                }
            }
        }
        panic!("{}: ETXTBSY", p.display());
    }

    /// A local dolt sql-server with remotesapi, killed on drop.
    pub struct Server {
        child: std::process::Child,
        pub sql: String,
        pub remote: String,
        _dir: tempfile::TempDir,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .unwrap()
    }

    pub fn server(dolt: &Path) -> Server {
        // A user's `dolt creds` (global config `user.creds`) make the client send a bearer token,
        // which the test server rejects: run every dolt of the tests with an empty dolt home.
        static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let home = HOME.get_or_init(|| tempfile::tempdir().unwrap());
        std::env::set_var("DOLT_ROOT_PATH", home.path());
        let dir = tempfile::tempdir().unwrap();
        let (sql, api) = (free_port(), free_port());
        std::fs::write(
            dir.path().join("config.yaml"),
            format!("listener:\n  host: 127.0.0.1\n  port: {sql}\nremotesapi:\n  port: {api}\n"),
        )
        .unwrap();
        let child = Command::new(dolt)
            .current_dir(dir.path())
            .args(["sql-server", "--config", "config.yaml"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let s = Server {
            child,
            sql: format!("127.0.0.1:{sql}"),
            remote: format!("http://127.0.0.1:{api}"),
            _dir: dir,
        };
        let start = Instant::now();
        while std::net::TcpStream::connect(&s.sql).is_err() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "sql-server did not start"
            );
            thread::sleep(Duration::from_millis(100));
        }
        s
    }

    impl Server {
        /// Runs `q` as root on the server's SQL port.
        pub fn root_sql(&self, dolt: &Path, q: &str) {
            let tmp = tempfile::tempdir().unwrap();
            let mut c = Command::new(dolt);
            c.current_dir(tmp.path())
                .env("DOLT_CLI_PASSWORD", "")
                .args(["--host", "127.0.0.1", "--port"])
                .arg(self.sql.rsplit_once(':').unwrap().1)
                .args(["--user", "root", "--no-tls", "sql", "-q", q]);
            let r = run(c, Duration::from_secs(30));
            assert!(r.ok, "{}", r.out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testsrv;
    use super::*;
    use std::fs;

    fn failed(out: &str) -> Run {
        Run {
            ok: false,
            out: clean(out),
            timed_out: false,
        }
    }

    #[test]
    fn bd_never_inherits_the_remote_server_env() {
        let p = Project {
            key: "github.com/team/x".into(),
            common: "/x/.git".into(),
            dir: "/x".into(),
            database: "X".into(),
            remote: "http://r/X".into(),
            bd: "/bin/bd".into(),
            data: "/x/.beads/dolt".into(),
            since: 1,
            resumed: 0,
        };
        let c = bd(&p, "host");
        let envs: std::collections::HashMap<_, _> = c.get_envs().collect();
        for name in REMOTE_SERVER_ENV {
            // `None` is an explicit removal from the inherited environment.
            assert_eq!(envs.get(std::ffi::OsStr::new(name)), Some(&None), "{name}");
        }
    }

    #[test]
    fn clean_drops_backspace_spinners() {
        let raw = "- Fetching...\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\\ Fetching...\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}database not found";
        assert_eq!(clean(raw), "database not found");
    }

    #[test]
    fn clean_drops_the_spinner() {
        let raw = "- Fetching...\r\\ Fetching...\r| Fetching...could not access dolt url 'http://h/X': rpc error: code = Unavailable desc = x\n";
        assert_eq!(
            clean(raw),
            "could not access dolt url 'http://h/X': rpc error: code = Unavailable desc = x"
        );
        assert_eq!(clean("- Uploading...- Uploading...done\n\n"), "done");
    }

    #[test]
    fn pre_pull_commit_failure_is_not_a_recoverable_merge() {
        let message = "failed to commit pending changes before pull: unresolved merge conflicts; @autocommit transaction rolled back";
        let output = serde_json::to_string_pretty(&serde_json::json!({"error": message})).unwrap();
        assert_eq!(last_line(&output), message);
        assert!(
            matches!(classify(&failed(&output)), Outcome::Failed(reason) if reason.contains("pre-pull commit failed") && reason.contains("rolled back"))
        );
    }

    #[test]
    fn classifies_observed_messages() {
        let conflict = failed("Pulling from Dolt remote...\nError: failed to pull from origin/main: merge conflicts in issues require operator resolution; merge aborted and working set restored");
        assert!(matches!(classify(&conflict), Outcome::Conflict(_)));
        let behind = failed("hint: Updates were rejected because the tip of your current branch is behind\nhint: its remote counterpart.: exit status 1");
        assert!(matches!(classify(&behind), Outcome::Behind(_)));
        let down = failed("could not access dolt url 'http://127.0.0.1:1/X': rpc error: code = Unavailable desc = connection error");
        assert!(matches!(classify(&down), Outcome::Unreachable(_)));
        let missing = failed("could not access dolt url 'http://h/X': rpc error: code = Unknown desc = database not found: X");
        assert!(matches!(classify(&missing), Outcome::Failed(_)));
        let timeout = Run {
            ok: false,
            out: "x".into(),
            timed_out: true,
        };
        assert!(matches!(classify(&timeout), Outcome::Unreachable(_)));
    }

    /// vega-lhc.111: an agent's bd create between bd's auto-commit and its
    /// merge, and a transient remote 400; neither is a conflict.
    #[test]
    fn classifies_transient_pull_failures() {
        let dirty =
            failed("Error: failed to pull from origin/main: cannot merge with uncommitted changes");
        assert!(matches!(classify(&dirty), Outcome::Retry(_)));
        let http = failed("Error: failed to pull from origin/main: http status: 400");
        assert!(matches!(classify(&http), Outcome::Retry(_)));
    }

    /// vega-lhc.130, the recorded messages: a peer's push after bd's fetch
    /// (ganymede), and bd's local server restarted on a new port (proteus).
    #[test]
    fn classifies_self_healing_pull_failures() {
        let tip = failed("Error: pull merged nothing but the local branch is behind a fast-forwardable remote tip");
        assert!(matches!(classify(&tip), Outcome::Retry(ref m) if fast_forwardable(m)));
        let conn = failed("Error: failed to pull from origin/main: invalid connection");
        assert!(matches!(classify(&conn), Outcome::Retry(ref m) if !fast_forwardable(m)));
    }

    #[test]
    fn pull_sql_adds_the_user_only_when_set() {
        assert_eq!(pull_sql(None), None);
        assert_eq!(pull_sql(Some("")), None);
        assert_eq!(fast_forward_sql(Some("")), FAST_FORWARD_SQL);
        assert_eq!(fast_forward_sql(None), FAST_FORWARD_SQL);
        assert_eq!(
            pull_sql(Some("goern")).as_deref(),
            Some("CALL DOLT_PULL('--user', 'goern', 'origin', 'main')")
        );
        assert_eq!(
            fast_forward_sql(Some("o'x")),
            "CALL DOLT_PULL('--user', 'o''x', 'origin', 'main', '--ff-only')"
        );
    }

    #[test]
    fn push_sql_adds_the_user_only_when_set() {
        assert_eq!(push_sql(None), "CALL DOLT_PUSH('origin', 'main')");
        assert_eq!(push_sql(Some("")), push_sql(None));
        assert_eq!(
            push_sql(Some("goern")),
            "CALL DOLT_PUSH('--user', 'goern', 'origin', 'main')"
        );
        assert_eq!(
            push_sql(Some("o'x")),
            "CALL DOLT_PUSH('--user', 'o''x', 'origin', 'main')"
        );
    }

    #[test]
    fn push_checks_the_procedure_status_even_when_dolt_sql_succeeds() {
        assert_eq!(push_result(br#"{"rows":[{"status":"0"}]}"#), Outcome::Ok);
        assert_eq!(push_result(br#"{"rows":[{"status":0}]}"#), Outcome::Ok);
        assert!(matches!(
            push_result(br#"{"rows":[{"status":1,"message":"non-fast-forward"}]}"#),
            Outcome::Behind(_)
        ));
        assert!(matches!(
            push_result(br#"{"rows":[{"status":1,"message":"denied"}]}"#),
            Outcome::Failed(reason) if reason == "denied"
        ));
        for out in [
            "",
            "[]",
            r#"{"rows":[{}]}"#,
            r#"{"rows":[{"status":0},{"status":1}]}"#,
        ] {
            assert!(matches!(push_result(out.as_bytes()), Outcome::Failed(_)));
        }
    }

    #[test]
    fn a_missing_dolt_client_is_a_transient_transfer_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut client = Command::new(tmp.path().join("dolt"));
        let result = transfer(&mut client, Duration::from_secs(2));
        assert!(
            matches!(&result, Err(Outcome::Unreachable(m)) if m.contains("cannot run") && m.contains("dolt")),
            "{result:?}"
        );
    }

    #[test]
    fn push_requires_the_registered_database_on_a_local_server() {
        let info = serde_json::json!({
            "backend":"dolt","embedded":false,"host":"127.0.0.1","port":4242,
            "database":"demo-one","user":"root","tls":false,"connection_ok":true
        });
        let parse =
            |v: &serde_json::Value| LocalServer::parse(&serde_json::to_vec(v).unwrap(), "demo-one");
        assert!(parse(&info).is_ok());
        let mut tls = info.clone();
        tls["host"] = "::1".into();
        tls["tls"] = true.into();
        let client = parse(&tls).unwrap().client(&Command::new("bd"));
        assert_eq!(client.get_args().nth(1).unwrap(), "[::1]");
        assert!(!client.get_args().any(|arg| arg == "--no-tls"));
        for (key, wrong) in [
            ("host", "other.example".into()),
            ("port", 0.into()),
            ("port", 65536.into()),
            ("database", "other".into()),
            ("embedded", true.into()),
            ("user", "".into()),
        ] {
            let mut bad = info.clone();
            bad[key] = wrong;
            assert!(matches!(parse(&bad), Err(Outcome::Failed(_))), "{bad}");
        }
        let mut offline = info;
        offline["connection_ok"] = false.into();
        assert!(matches!(parse(&offline), Err(Outcome::Unreachable(_))));
        assert!(matches!(
            LocalServer::parse(b"{}", "X"),
            Err(Outcome::Failed(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_pull_deadline_includes_descendants_holding_the_pipes() {
        let tmp = tempfile::tempdir().unwrap();
        let script = testsrv::fake_dolt(tmp.path(), "sleep 5 & wait");
        let started = Instant::now();
        let outcome = pull(Command::new(script), Duration::from_millis(200));
        assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn server_discovery_shares_the_push_deadline() {
        let tmp = tempfile::tempdir().unwrap();
        let script = testsrv::fake_dolt(
            tmp.path(),
            r#"
echo "$*" >> calls
exec sleep 5
"#,
        );
        let mut cmd = Command::new(script);
        cmd.current_dir(tmp.path());
        let started = Instant::now();
        let outcome = push(cmd, "X", None, Duration::from_millis(300));
        assert!(matches!(outcome, Outcome::Unreachable(_)), "{outcome:?}");
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(
            fs::read_to_string(tmp.path().join("calls")).unwrap(),
            "dolt show --json\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_sql_push_times_out_without_stopping_the_project() {
        let tmp = tempfile::tempdir().unwrap();
        let script = testsrv::fake_dolt(
            tmp.path(),
            r#"
if [ "$*" = "dolt show --json" ]; then
    echo '{"backend":"dolt","database":"X","embedded":false,"host":"127.0.0.1","port":4242,"user":"root","tls":false}'
    exit 0
fi
touch started
exec sleep 30
"#,
        );
        let started = Instant::now();
        let mut cmd = Command::new(script);
        cmd.current_dir(tmp.path());
        let outcome = push(cmd, "X", None, Duration::from_millis(500));
        assert!(tmp.path().join("started").exists());
        assert!(
            matches!(outcome, Outcome::Unreachable(ref m) if m.contains("timed out")),
            "{outcome:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// [`FAST_FORWARD_SQL`] in a clone behind its remote: at the remote's
    /// tip after it, as the manual `dolt pull origin main` was.
    #[test]
    fn fast_forward_sql_catches_up() {
        let Some(dolt) = testsrv::dolt() else {
            eprintln!("skipped: no dolt on PATH");
            return;
        };
        let s = testsrv::server(&dolt);
        s.root_sql(&dolt, "CREATE DATABASE FF");
        let tmp = tempfile::tempdir().unwrap();
        let url = format!("{}/FF", s.remote);
        let sh = |dir: &Path, args: &[&str]| {
            let mut c = Command::new(&dolt);
            c.current_dir(dir).args(args);
            let r = run(c, Duration::from_secs(60));
            assert!(r.ok, "dolt {args:?}: {}", r.out);
            r.out
        };
        sh(tmp.path(), &["clone", &url, "seed"]);
        let seed = tmp.path().join("seed");
        sh(&seed, &["sql", "-q", "create table t (id int primary key)"]);
        sh(&seed, &["commit", "-Am", "one", "--author", "t <t@t>"]);
        sh(&seed, &["push", "origin", "main"]);
        sh(tmp.path(), &["clone", &url, "behind"]);
        sh(&seed, &["sql", "-q", "insert into t values (1)"]);
        sh(&seed, &["commit", "-Am", "two", "--author", "t <t@t>"]);
        sh(&seed, &["push", "origin", "main"]);
        let behind = tmp.path().join("behind");
        let head = |dir: &Path| sh(dir, &["sql", "-r", "csv", "-q", "select hashof('main')"]);
        assert_ne!(head(&behind), head(&seed));
        sh(&behind, &["sql", "-q", FAST_FORWARD_SQL]);
        assert_eq!(head(&behind), head(&seed));
    }

    /// vegad's pull, fast-forward and push SQL against a remote with a named user: they
    /// authenticate as that user (a wrong password is denied for it), the password only in
    /// `DOLT_REMOTE_PASSWORD`.
    #[test]
    fn user_sql_syncs_as_the_named_user() {
        let Some(dolt) = testsrv::dolt() else {
            eprintln!("skipped: no dolt on PATH");
            return;
        };
        let s = testsrv::server(&dolt);
        s.root_sql(
            &dolt,
            "CREATE DATABASE NU; CREATE USER 'vega'@'%' IDENTIFIED BY 'pw-test'; \
             GRANT ALL ON *.* TO 'vega'@'%'; GRANT CLONE_ADMIN ON *.* TO 'vega'@'%';",
        );
        let tmp = tempfile::tempdir().unwrap();
        let url = format!("{}/NU", s.remote);
        let dolt_as = |dir: &Path, pw: &str, args: &[String]| {
            let mut c = Command::new(&dolt);
            c.current_dir(dir)
                .env("DOLT_REMOTE_PASSWORD", pw)
                .args(args);
            run(c, Duration::from_secs(60))
        };
        let sh = |dir: &Path, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            let r = dolt_as(dir, "pw-test", &args);
            assert!(r.ok, "dolt {args:?}: {}", r.out);
            r.out
        };
        let sql = |dir: &Path, q: &str| sh(dir, &["sql", "-q", q]);
        let user = Some("vega");
        for name in ["a", "b"] {
            let args = remote_args(user, "clone", &[&url, name]);
            let r = dolt_as(tmp.path(), "pw-test", &args);
            assert!(r.ok, "clone: {}", r.out);
        }
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        let head = |dir: &Path| sh(dir, &["sql", "-r", "csv", "-q", "select hashof('main')"]);
        let commit = |q: &str, m: &str| {
            sql(&a, q);
            sh(&a, &["commit", "-Am", m, "--author", "t <t@t>"]);
        };

        commit("create table t (id int primary key)", "one");
        let push = push_sql(user);
        let denied = dolt_as(&a, "wrong", &["sql".into(), "-q".into(), push.clone()]);
        assert!(
            !denied.ok && denied.out.contains("Access denied for user 'vega'"),
            "{}",
            denied.out
        );
        sql(&a, &push);
        sql(&b, &pull_sql(user).unwrap());
        assert_eq!(head(&b), head(&a));

        commit("insert into t values (1)", "two");
        sql(&a, &push);
        sql(&b, &fast_forward_sql(user));
        assert_eq!(head(&b), head(&a));
    }

    #[test]
    fn remote_args_add_the_user_only_when_given() {
        assert_eq!(remote_args(None, "fetch", &["probe"]), ["fetch", "probe"]);
        assert_eq!(
            remote_args(Some("goern"), "push", &["--force", "r", "main"]),
            ["push", "--user", "goern", "--force", "r", "main"]
        );
    }

    #[test]
    fn probe_fetches_as_the_user() {
        let t = tempfile::tempdir().unwrap();
        let log = t.path().join("log");
        let dolt = testsrv::fake_dolt(t.path(), &format!("echo \"$*\" >>'{}'", log.display()));
        let scratch = t.path().join("scratch");
        fs::create_dir_all(&scratch).unwrap();
        assert_eq!(
            probe(&dolt, "http://r/db", &scratch, Some("goern")),
            Probe::Exists
        );
        let calls = fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("fetch --user goern probe refs/heads/vega-probe-none:"),
            "{calls}"
        );
    }

    #[test]
    fn probe_reads_the_fetch_error() {
        assert_eq!(
            probe_result(&failed("fetch failed: invalid ref spec: 'vega-probe-none'")),
            Probe::Exists
        );
        assert_eq!(
            probe_result(&failed(
                "rpc error: code = Unknown desc = database not found: NOPE"
            )),
            Probe::Missing
        );
        assert!(matches!(
            probe_result(&failed(
                "rpc error: code = Unavailable desc = name resolver error"
            )),
            Probe::Unreachable(_)
        ));
    }

    #[test]
    fn parses_counts() {
        let out = "[\n  {\n    \"ahead\": 2,\n    \"behind\": 1,\n    \"head\": \"jfej1\"\n  }\n]";
        assert_eq!(
            parse_counts(out),
            Some(Counts {
                ahead: 2,
                behind: 1,
                head: "jfej1".into()
            })
        );
        assert_eq!(parse_counts("Error: no"), None);
    }

    #[test]
    fn create_reads_dolts_errors() {
        let denied = failed("failed to connect to the dolt sql-server at h:3306: Error 1045 (28000): Access denied for user 'vega'");
        assert!(matches!(create_result(&denied), Create::Denied(_)));
        let down = failed("failed to connect to the dolt sql-server at h:1: dial tcp h:1: connect: connection refused");
        assert!(matches!(create_result(&down), Create::Unreachable(_)));
    }

    #[test]
    fn database_names_are_safe_for_sql_urls_and_local_paths() {
        for name in ["RALLY_NG2", "oparl-lite-2", "123", "select"] {
            assert!(valid_database(name), "{name}");
        }
        for name in [
            "",
            "X`; SELECT 1; --",
            "a/b",
            "..",
            "a b",
            "a?b",
            "a#b",
            "a%b",
            "a\\b",
            "a`b",
            "a\nb",
        ] {
            assert!(!valid_database(name), "{name:?}");
        }
    }

    /// The init flow's remote half against a local server whose `vega` user
    /// holds only CREATE, as on titan: missing, created, then present.
    #[test]
    fn creates_a_missing_database_with_create_only() {
        let Some(dolt) = testsrv::dolt() else {
            eprintln!("skipped: no dolt on PATH");
            return;
        };
        let s = testsrv::server(&dolt);
        let tmp = tempfile::tempdir().unwrap();
        s.root_sql(
            &dolt,
            "CREATE USER 'vega'@'%' IDENTIFIED BY 'pw-test'; GRANT CREATE ON *.* TO 'vega'@'%';",
        );

        let database = "oparl-lite-2";
        let url = format!("{}/{database}", s.remote);
        let probe_in = |name: &str| {
            let d = tmp.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            probe(&dolt, &url, &d, None)
        };
        assert_eq!(probe_in("p1"), Probe::Missing);
        let create = |pw: &str| create_database(&dolt, &s.sql, "vega", pw, database, tmp.path());
        assert!(matches!(create("wrong"), Create::Denied(_)));
        assert_eq!(create("pw-test"), Create::Ok);
        assert_eq!(probe_in("p2"), Probe::Exists);
        // Local and remote names stay identical: no underscore mapping is needed.
        let mut clone = Command::new(&dolt);
        clone
            .current_dir(tmp.path())
            .args(["clone", &url, database]);
        let cloned = run(clone, Duration::from_secs(60));
        assert!(cloned.ok, "{}", cloned.out);
        assert!(tmp.path().join(database).join(".dolt").is_dir());
        // Again (another clone raced us): untouched, still Ok.
        assert_eq!(create("pw-test"), Create::Ok);
        assert!(matches!(
            create_database(
                &dolt,
                "127.0.0.1:1",
                "vega",
                "pw-test",
                database,
                tmp.path()
            ),
            Create::Unreachable(_)
        ));
    }

    #[test]
    fn run_times_out() {
        let mut c = Command::new("sleep");
        c.arg("5");
        let r = run(c, Duration::from_millis(200));
        assert!(r.timed_out && !r.ok);
    }
}
