//! `vega deploy`: build and install vega on other machines.
//!
//! hc owns the machine inventory, with a herdr fallback while hc is absent or
//! empty. Only SSH transports are deployed; command transports are skipped.
//! vega builds on the target, so every architecture
//! works without cross-compiling: ssh in, fetch and fast-forward a pushed branch
//! (`main` unless `--from-branch` selects another), run
//! `scripts/install-cli.sh`, then copy this host's local config overrides and
//! run `vega config apply` (docs/design/config.md; never fatal). Only
//! committed and pushed code gets deployed.
//!
//! Replies from other machines go through the broker (`vega post`), so the
//! target needs no ssh access or herdr profile back to this machine. The
//! status shows whether its vegad (`vega post relay`) runs the installed binary.

mod overrides;

use std::env;
use std::io::Write;
use std::process::{Command, ExitCode, Stdio};

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use serde_json::{json, Value};

const REPO_URL: &str = "git@github.com:durandom/vega.git";
/// Branch `apply` deploys unless `--from-branch` says otherwise; also what the status reports.
const BRANCH: &str = "main";
/// Checkout location on every machine, relative to `$HOME`.
const REMOTE_DIR: &str = "src/durandom/vega";

#[derive(Parser)]
#[command(
    name = "vega deploy",
    bin_name = "vega deploy",
    disable_version_flag = true,
    about = "Build and install vega on saved SSH machines (builds on the target)",
    after_help = "Examples:\n  vega deploy                  # status of every saved machine (read-only)\n  vega deploy apply ganymede   # pull, build, install\n  vega deploy apply --all\n  vega deploy apply ganymede --from-branch my-fix"
)]
struct Cli {
    /// Print the agent guide for this plugin, SKILL.md form (read by `vega skills`)
    #[arg(long)]
    skill: bool,
    /// Print the bare version
    #[arg(short = 'V', short_alias = 'v', long)]
    version: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pull, build and install vega on machines
    #[command(
        after_help = "Then copies this host's ~/.config/vega/config/ to the target (replacing the target's; column overrides: the file count) and runs `vega config apply` there (column config: its summary). Neither fails the deploy.\nA running vegad execs the new binary by itself (install-cli restarts one that has not after 15 s); a stopped one is started. `relay` reports current, stale or stopped.\n\nExamples:\n  vega deploy apply ganymede\n  vega deploy apply --all\n  vega deploy apply ganymede --from-branch my-fix"
    )]
    Apply {
        /// Saved machine labels (see `vega deploy`)
        machines: Vec<String>,
        /// Deploy to every saved SSH machine (skip hc --via transports)
        #[arg(long, conflicts_with = "machines")]
        all: bool,
        /// Pushed branch to build and install from
        #[arg(long, value_name = "BRANCH", default_value = BRANCH, value_parser = branch_name)]
        from_branch: String,
    },
    /// Pause a saved machine that is switched off for a while
    #[command(
        after_help = "A paused machine stays saved in hc. vega skips it: deploy --all and status, spawns and
remote reads there fail with machine_paused, the app neither reads it nor starts vegad there.
Per host: pause it on each host that saved it. The list is ~/.config/vega/paused-machines.

Examples:
  vega deploy pause io
  vega deploy unpause io"
    )]
    Pause {
        /// Saved machine label (see `vega deploy`)
        machine: String,
    },
    /// Unpause a paused machine
    Unpause {
        /// Paused machine label
        machine: String,
    },
}

const SKILL: &str = include_str!("../SKILL.md");

struct Failure {
    code: String,
    message: String,
    hint: String,
}

impl Failure {
    fn new(code: &str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hint: hint.into(),
        }
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), ErrorKind::DisplayHelp) => {
            let _ = e.print();
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            let msg = e.to_string();
            let message = msg
                .lines()
                .take_while(|l| !l.trim().is_empty())
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" ");
            print_failure(&Failure::new(
                "usage",
                message.trim_start_matches("error: "),
                "valid usage below",
            ));
            let mut cmd = Cli::command();
            cmd.build();
            let sub = env::args().nth(1).filter(|a| !a.starts_with('-'));
            let help = match sub.as_deref().and_then(|s| cmd.find_subcommand_mut(s)) {
                Some(sc) => sc.render_help(),
                None => cmd.render_help(),
            };
            print!("{help}");
            return ExitCode::from(2);
        }
    };
    if cli.version {
        println!("{}", vega_build::version_line!());
        return ExitCode::SUCCESS;
    }
    if cli.skill {
        print!("{SKILL}");
        return ExitCode::SUCCESS;
    }
    let result = match cli.cmd {
        None => status(),
        Some(Cmd::Apply {
            machines,
            all,
            from_branch,
        }) => apply(&machines, all, &from_branch),
        Some(Cmd::Pause { machine }) => pause(&machine, true),
        Some(Cmd::Unpause { machine }) => pause(&machine, false),
    };
    match result {
        Ok(code) => code,
        Err(f) => {
            print_failure(&f);
            ExitCode::from(if f.code == "usage" { 2 } else { 1 })
        }
    }
}

fn print_failure(f: &Failure) {
    println!("error{{code,message,hint}}:");
    println!("  {},{},{}", f.code, cell(&f.message), cell(&f.hint));
}

/// A saved fleet machine; hc marks command transports with a boolean `via`.
struct Machine {
    label: String,
    target: String,
    via: bool,
    paused: bool,
}

fn machines() -> Result<Vec<Machine>, Failure> {
    let list = vega_herdr::hc::machines().map_err(|f| Failure::new(&f.code, f.message, &f.hint))?;
    Ok(list
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .filter(|m| m["enabled"].as_bool().unwrap_or(false) || m["paused"] == true)
        .map(|m| Machine {
            label: m["label"].as_str().unwrap_or("-").into(),
            target: m["target"].as_str().unwrap_or("-").into(),
            via: m["via"].as_bool().unwrap_or(false),
            paused: m["paused"] == true,
        })
        .collect())
}

/// The commit `apply` would deploy: the pushed `main` on GitHub.
fn source_commit() -> String {
    Command::new("git")
        .args(["ls-remote", REPO_URL, &format!("refs/heads/{BRANCH}")])
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .next()
                .map(|s| s.chars().take(7).collect())
        })
        .unwrap_or_else(|| "unknown".into())
}

fn local_host() -> String {
    Command::new("hostname")
        .arg("-s")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Puts vega's own tool dirs on PATH, whatever the target's dotfiles do: our
/// binaries, rustup's cargo proxy (`~/.cargo/bin`, or Homebrew's keg-only rustup).
const PATH_SETUP: &str = r#"for d in /opt/homebrew/opt/rustup/bin "$HOME/.cargo/bin" "$HOME/.local/bin"; do
  [ -d "$d" ] && PATH="$d:$PATH"
done
export PATH"#;

/// Shell function `relay_state`: vegad on the target is `current` (runs the
/// installed binary), `stale` (runs an older one: a re-exec is pending, or it
/// predates self-exec) or `stopped`. A vega from before vega-lhc.54 prints
/// its `service:` state instead.
const RELAY_STATE: &str = r#"relay_state() {
  s=$(vega post relay status 2>/dev/null || true)
  case "$s" in
    *"vegad: stopped"*) echo stopped ;;
    *"binary current"*) echo current ;;
    *"vegad: running"*) echo stale ;;
    *) echo "$s" | sed -n 's/^service: \([a-z-]*\).*/\1/p' | head -1 ;;
  esac
}"#;

/// Shell function `relay_ensure`: waits up to 10 s for vegad to run the
/// installed binary (a running vegad execs it by itself, else install-cli
/// restarted it; macOS checks a new binary on first launch) and starts a
/// stopped one once (vega-lhc.142). Prints the last `relay_state`. Needs
/// `relay_state` and PATH_SETUP: `relay start` passes PATH on to vegad.
const RELAY_ENSURE: &str = r#"relay_ensure() {
  started=
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    r=$(relay_state)
    [ "$r" = current ] && break
    if [ "$r" = stopped ] && [ -z "$started" ]; then
      started=1
      vega post relay start </dev/null >/dev/null 2>&1 || true
      continue
    fi
    sleep 1
  done
  echo "$r"
}"#;

/// Shell snippet that reports the target's state as `vega-deploy:key=value` lines.
fn probe_script() -> String {
    format!(
        r#"
{PATH_SETUP}
{RELAY_STATE}
dir="$HOME/{REMOTE_DIR}"
echo "vega-deploy:arch=$(uname -m)"
echo "vega-deploy:commit=$(git -C "$dir" rev-parse --short=7 HEAD 2>/dev/null || echo missing)"
echo "vega-deploy:vega=$(if command -v vega >/dev/null 2>&1; then vega --version 2>/dev/null || echo broken; else echo missing; fi)"
echo "vega-deploy:relay=$(relay_state)"
"#
    )
}

/// Runs `script` on `target` in a login shell (so Homebrew/cargo are on PATH).
/// Returns (success, parsed `vega-deploy:` fields, last stderr line).
fn remote(target: &str, script: &str) -> (bool, Vec<(String, String)>, String) {
    let (code, fields, err) = remote_command(target, r#"exec "${SHELL:-/bin/sh}" -l -s"#, script);
    (code == Some(0), fields, err)
}

fn remote_command(
    target: &str,
    command: &str,
    script: &str,
) -> (Option<i32>, Vec<(String, String)>, String) {
    let child = Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            target,
            command,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else {
        return (None, vec![], "ssh not found".into());
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    let Ok(out) = child.wait_with_output() else {
        return (None, vec![], "ssh failed".into());
    };
    let fields = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix("vega-deploy:"))
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
        .collect();
    let err = String::from_utf8_lossy(&out.stderr)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string();
    (out.status.code(), fields, err)
}

/// Read-only capability check. Native Windows has no Unix deploy lane yet; verify
/// cmd.exe by its requested exit code, independent of localized error text.
/// Keep this separate so a future native Windows deploy lane can replace the skip.
fn provisioning(target: &str, require_vega: bool) -> Result<bool, String> {
    let (ok, fields, err) = remote(target, &probe_script());
    if ok {
        if field(&fields, "vega") == "-" {
            return Err("provisioning probe returned no vega result".into());
        }
        return Ok(!require_vega || field(&fields, "vega") != "missing");
    }
    if fields.is_empty() {
        let (code, _, _) = remote_command(target, "cmd.exe /d /c exit 77", "");
        if code == Some(77) {
            return Ok(false);
        }
    }
    Err(err)
}

fn field<'a>(fields: &'a [(String, String)], key: &str) -> &'a str {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .unwrap_or("-")
}

fn optional_field<'a>(fields: &'a [(String, String)], key: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn flag_field(fields: &[(String, String)], key: &str) -> Option<bool> {
    optional_field(fields, key).map(|v| v == "1")
}

fn status() -> Result<ExitCode, Failure> {
    let host = local_host();
    let list = machines()?;
    println!("bin: {}", bin());
    println!("description: Build and install vega on saved SSH machines (builds on the target)");
    println!("source: {REPO_URL} {BRANCH} {}", source_commit());
    println!("this: {host}");
    if list.is_empty() {
        println!("machines: 0 machines saved");
        println!("help: inspect `hc machine ls` (legacy fallback: `herdr machine list`)");
        return Ok(ExitCode::SUCCESS);
    }
    println!("machines[{}]{{name,arch,commit,vega,relay}}:", list.len());
    for m in &list {
        if m.paused {
            println!(
                "  {},paused,-,-,vega deploy unpause {}",
                cell(&m.label),
                m.label
            );
            continue;
        }
        if m.via {
            println!(
                "  {},unsupported,-,-,via transport (SSH required)",
                cell(&m.label)
            );
            continue;
        }
        let (ok, f, err) = remote(&m.target, &probe_script());
        if ok {
            println!(
                "  {},{},{},{},{}",
                m.label,
                field(&f, "arch"),
                field(&f, "commit"),
                field(&f, "vega"),
                field(&f, "relay")
            );
        } else if f.is_empty()
            && remote_command(&m.target, "cmd.exe /d /c exit 77", "").0 == Some(77)
        {
            println!("  {},-,-,-,not provisioned", cell(&m.label));
        } else {
            println!("  {},unreachable,-,-,{}", m.label, cell(&err));
        }
    }
    println!("help: vega deploy apply <machine>   # pull, build, install");
    Ok(ExitCode::SUCCESS)
}

/// `vega deploy pause|unpause <machine>`: only saved machines can be paused;
/// any listed name can be unpaused (a machine removed from hc meanwhile).
fn pause(name: &str, on: bool) -> Result<ExitCode, Failure> {
    if on && !machines()?.iter().any(|m| m.label == name) {
        return Err(Failure::new(
            "usage",
            format!("unknown machine: {name}"),
            "see `vega deploy` for the saved machines",
        ));
    }
    let changed =
        vega_herdr::paused::set(name, on).map_err(|f| Failure::new(&f.code, f.message, &f.hint))?;
    let state = if on { "paused" } else { "unpaused" };
    println!(
        "{state}: {name}{}",
        if changed { "" } else { " (no change)" }
    );
    if on {
        println!("help: vega deploy unpause {name}   # when it is back");
    }
    Ok(ExitCode::SUCCESS)
}

/// Accepts only characters safe to splice into the remote shell script.
fn branch_name(s: &str) -> Result<String, String> {
    let ok = !s.is_empty()
        && !s.starts_with(['-', '/', '.'])
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-'));
    if ok {
        Ok(s.to_string())
    } else {
        Err("use letters, digits, `.`, `_`, `/` and `-` only".into())
    }
}

fn apply(names: &[String], all: bool, branch: &str) -> Result<ExitCode, Failure> {
    let started = std::time::Instant::now();
    let mut data = json!({"branch": branch, "requested_machines": names, "all": all,
        "cwd": env::current_dir().ok(), "machines": []});
    let result = apply_inner(names, all, branch, &mut data);
    data["duration_ms"] = json!(started.elapsed().as_millis());
    data["success"] = json!(matches!(&result, Ok(code) if *code == ExitCode::SUCCESS));
    data["error"] = result
        .as_ref()
        .err()
        .map(|e| json!({"code":e.code,"message":e.message}))
        .unwrap_or(Value::Null);
    vega_herdr::history::emit("deploy", data);
    result
}

fn apply_inner(
    names: &[String],
    all: bool,
    branch: &str,
    history: &mut Value,
) -> Result<ExitCode, Failure> {
    let list = machines()?;
    if !all && names.is_empty() {
        return Err(Failure::new(
            "usage",
            "no machine given",
            "vega deploy apply <machine> or vega deploy apply --all",
        ));
    }
    let mut chosen = Vec::new();
    for name in names {
        match list.iter().find(|m| &m.label == name) {
            Some(m) => chosen.push(m),
            None => {
                let known: Vec<&str> = list.iter().map(|m| m.label.as_str()).collect();
                return Err(Failure::new(
                    "usage",
                    format!("unknown machine: {name}"),
                    format!("known machines: {}", known.join(" ")),
                ));
            }
        }
    }
    if let Some(m) = chosen.iter().find(|m| m.paused) {
        return Err(Failure::new(
            "machine_paused",
            format!("machine {} is paused", m.label),
            format!("vega deploy unpause {} when it is back", m.label),
        ));
    }
    if all {
        chosen = list.iter().collect();
        for m in chosen.iter().filter(|m| m.paused) {
            eprintln!("warning: skipping {}: paused", m.label);
        }
        chosen.retain(|m| !m.paused);
    }
    let selected = chosen.len();
    chosen.retain(|m| {
        if m.via {
            eprintln!(
                "warning: skipping {}: deploy requires SSH; this machine uses hc --via",
                m.label
            );
        }
        !m.via
    });
    if chosen.is_empty() {
        println!("deployed: 0 SSH machines selected ({} skipped)", selected);
        return Ok(ExitCode::SUCCESS);
    }
    for m in &chosen {
        vega_herdr::hc::check_direction(&m.label)
            .map_err(|f| Failure::new(&f.code, f.message, &f.hint))?;
    }
    let sync = overrides::script(&overrides::local_dir()).map_err(|e| {
        Failure::new(
            "overrides_unreadable",
            e,
            "fix ~/.config/vega/config/ on this host; deploy copies it to the targets",
        )
    })?;

    // inline-md: allow (format! needs a literal to interpolate)
    let script = format!(
        r#"set -e
{PATH_SETUP}
{RELAY_STATE}
{RELAY_ENSURE}
dir="$HOME/{REMOTE_DIR}"
echo "vega-deploy:before=$(vega --version 2>/dev/null || echo missing)"
if [ -d "$dir/.git" ]; then
  git -C "$dir" fetch -q origin {branch}
  current=$(git -C "$dir" symbolic-ref -q --short HEAD || true)
  if [ "$current" != "{branch}" ] && [ -n "$(git -C "$dir" status --porcelain --untracked-files=no)" ]; then
    echo "tracked local changes prevent switching to {branch}; deploy aborted before checkout or install" >&2
    exit 1
  fi
  if git -C "$dir" rev-parse -q --verify refs/heads/{branch} >/dev/null; then
    # Reject local-only commits before changing the target's checked-out branch.
    git -C "$dir" merge-base --is-ancestor refs/heads/{branch} FETCH_HEAD || {{
      echo "local branch {branch} has commits absent from origin/{branch}; deploy aborted before checkout or install" >&2
      exit 1
    }}
    git -C "$dir" checkout -q {branch}
  else
    git -C "$dir" checkout -q -b {branch} FETCH_HEAD
  fi
  git -C "$dir" merge --ff-only -q FETCH_HEAD
else
  mkdir -p "$(dirname "$dir")"
  git clone -q --branch {branch} {REPO_URL} "$dir"
fi
echo "vega-deploy:revision=$(git -C "$dir" rev-parse HEAD)"
install_ok=1
i=$(VEGA_INSTALL_BY=deploy "$dir/scripts/install-cli.sh" 2>"$dir/.deploy.log") || install_ok=0
printf '%s\n' "$i" | sed -n '/^evidence\[/,/^summary:/{{s/^  /vega-deploy:evidence=/p;}}'
echo "vega-deploy:install_ok=$install_ok"
[ "$install_ok" = 1 ] || {{ tail -5 "$dir/.deploy.log" >&2; exit 1; }}
echo "vega-deploy:commit=$(git -C "$dir" rev-parse --short=7 HEAD)"
echo "vega-deploy:after=$("$HOME/.local/bin/vega" --version)"
# Local config overrides from the deploying host replace the target's
# (docs/design/config.md); never fails the deploy.
( set -e
{sync}
) 2>/dev/null || echo "vega-deploy:overrides=failed"
# Agent and herdr-app config (vega config: skills, app units, instructions, hooks);
# units chezmoi still manages stay untouched. Never fails the deploy.
config_ok=1
c=$(VEGA_CONFIG_PHASE=deploy "$HOME/.local/bin/vega" config apply 2>&1) || config_ok=0
echo "vega-deploy:config_ok=$config_ok"
printf '%s\n' "$c" | sed -n '/^evidence\[/,/^summary:/{{s/^  /vega-deploy:evidence=/p;}}'
c=$(echo "$c" | sed -n 's/^summary: //p' | tail -1)
echo "vega-deploy:config=${{c:-failed}}"
# vegad ends at the new binary: it execs it by itself, install-cli restarted it,
# or it was stopped and starts now (docs/design/vegad.md, Lifecycle).
echo "vega-deploy:relay=$(relay_ensure)"
"#
    );

    let mut failed = 0;
    println!(
        "deployed[{}]{{name,before,after,commit,relay,overrides,config,status}}:",
        chosen.len()
    );
    let mut evidence = Vec::new();
    for m in chosen {
        let started = std::time::Instant::now();
        let (ok, f, err) = match provisioning(&m.target, all) {
            Ok(false) => {
                println!("  {},-,-,-,-,-,-,not provisioned", cell(&m.label));
                history["machines"].as_array_mut().unwrap().push(json!({
                    "machine": m.label, "success": true, "skipped": "not provisioned",
                    "duration_ms": started.elapsed().as_millis()
                }));
                continue;
            }
            Ok(true) => remote(&m.target, &script),
            Err(err) => (false, vec![], err),
        };
        history["machines"].as_array_mut().unwrap().push(json!({
            "machine": m.label, "success": ok, "duration_ms": started.elapsed().as_millis(),
            "commit": optional_field(&f, "revision"),
            "install_success": flag_field(&f, "install_ok"),
            "config_success": flag_field(&f, "config_ok"),
            "relay": optional_field(&f, "relay"),
            "overrides": optional_field(&f, "overrides"),
            "config": optional_field(&f, "config"),
            "units": f.iter().filter(|(k, _)| k == "evidence").map(|(_, v)| v).collect::<Vec<_>>(),
            "error": if ok { None } else { Some(&err) }
        }));
        evidence.extend(
            f.iter()
                .filter(|(k, _)| k == "evidence")
                .map(|(_, v)| (m.label.clone(), v.clone())),
        );
        let status = if ok { "ok".to_string() } else { cell(&err) };
        if !ok {
            failed += 1;
        }
        println!(
            "  {},{},{},{},{},{},{},{}",
            m.label,
            field(&f, "before"),
            field(&f, "after"),
            field(&f, "commit"),
            field(&f, "relay"),
            field(&f, "overrides"),
            cell(field(&f, "config")),
            status
        );
    }
    println!("config_evidence[{}]{{name,unit,event}}:", evidence.len());
    for (name, event) in evidence {
        println!("  {},{}", cell(&name), event);
    }
    Ok(if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    })
}

fn bin() -> String {
    let path = env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "unknown".into());
    match env::var("HOME") {
        Ok(home) if path.starts_with(&home) => format!("~{}", &path[home.len()..]),
        _ => path,
    }
}

/// Quotes a TOON cell when it contains a delimiter or quote.
fn cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\\\"").replace('\n', " "))
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_has_valid_frontmatter() {
        vega_plugin::assert_guide(SKILL, "deploy");
    }

    #[test]
    fn branch_name_accepts_plain_and_rejects_shell_syntax() {
        for ok in ["main", "feat/x-1", "release_1.2"] {
            assert!(branch_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "/x", ".x", "a..b", "a;b", "a b", "$(x)", "a`b`"] {
            assert!(branch_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn from_branch_defaults_to_main() {
        let cli = Cli::try_parse_from(["vega deploy", "apply", "--all"]).unwrap();
        let Some(Cmd::Apply { from_branch, .. }) = cli.cmd else {
            panic!("apply expected")
        };
        assert_eq!(from_branch, "main");
    }

    #[test]
    fn field_reads_parsed_pairs() {
        let f = vec![("arch".to_string(), "arm64".to_string())];
        assert_eq!(field(&f, "arch"), "arm64");
        assert_eq!(field(&f, "vega"), "-");
    }

    /// Runs `relay_ensure` against a fake `vega` that reports `status`
    /// (stopped until `relay start` ran, then current). Returns (output, starts).
    fn ensure_with(status: &str) -> (String, usize) {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().display();
        let fake = format!(
            r#"#!/bin/sh
case "$*" in
  "post relay start") echo x >> "{d}/starts" ;;
  "post relay status")
    if [ -f "{d}/starts" ]; then echo "vegad: running, binary current"
    else echo "{status}"; fi ;;
esac
"#
        );
        let vega = dir.path().join("vega");
        std::fs::write(&vega, fake).unwrap();
        std::fs::set_permissions(&vega, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("{RELAY_STATE}\n{RELAY_ENSURE}\nrelay_ensure"))
            .env("PATH", format!("{d}:/usr/bin:/bin"))
            .output()
            .unwrap();
        let starts = std::fs::read_to_string(dir.path().join("starts"))
            .map(|s| s.lines().count())
            .unwrap_or(0);
        (
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            starts,
        )
    }

    #[test]
    fn relay_ensure_starts_a_stopped_vegad() {
        assert_eq!(ensure_with("vegad: stopped"), ("current".into(), 1));
    }

    #[test]
    fn relay_ensure_leaves_a_current_vegad_alone() {
        assert_eq!(
            ensure_with("vegad: running, binary current"),
            ("current".into(), 0)
        );
    }
}
