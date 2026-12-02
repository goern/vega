//! Target transport. Explicit addresses and durable records precede caller context.
use super::*;
use serde_json::json;
use std::sync::OnceLock;
use vega_herdr::hc::{hc_local, own_terminal, Terminal};
use vega_herdr::pane::{parse, Backend};
static OVERRIDE: OnceLock<Option<String>> = OnceLock::new();
pub fn set_override(value: Option<String>) {
    let _ = OVERRIDE.set(value);
}
pub fn spawn_hc() -> Result<bool, Failure> {
    if let Some(b) = OVERRIDE.get().and_then(|v| v.as_deref()) {
        return Ok(b == "hc");
    }
    caller_hc()
}
fn caller_hc() -> Result<bool, Failure> {
    if env::var_os("HERDR_PANE_ID").is_some_and(|v| !v.is_empty()) {
        return Ok(false);
    }
    if env::var_os("HC_TERMINAL_ID").is_some_and(|v| !v.is_empty()) {
        return own_terminal().map(|t| matches!(t, Terminal::Hc(_)));
    }
    Ok(false)
}
pub fn is_hc_target(target: &str) -> Result<bool, Failure> {
    if let Some(p) = parse(target) {
        return Ok(p.backend == Backend::Hc);
    }
    if target.starts_with("hc:") {
        return Ok(true);
    }
    if target.starts_with("herdr:") {
        return Ok(false);
    }
    let records: Vec<_> = vega_herdr::state::spawn_records()
        .into_iter()
        .filter(|r| r.name == target)
        .collect();
    if records.len() == 1 {
        return Ok(records[0].backend == "hc");
    }
    // Prefer the caller's namespace, but names in the other world remain usable.
    if caller_hc()? {
        match info(target) {
            Ok(_) => Ok(true),
            Err(f) if f.code == "pane_not_found" => {
                herdr(&["agent", "get", target])?;
                Ok(false)
            }
            Err(f) => Err(f),
        }
    } else {
        match herdr(&["agent", "get", target]) {
            Ok(_) => Ok(false),
            Err(f) if f.code == "agent_not_found" => {
                info(target)?;
                Ok(true)
            }
            Err(f) => Err(f),
        }
    }
}
pub fn address(target: &str) -> String {
    let t = target.strip_prefix("hc:").unwrap_or(target);
    match machine() {
        Some(m) if !t.contains('/') => format!("{m}/{t}"),
        _ => t.into(),
    }
}
pub fn info(target: &str) -> Result<Value, Failure> {
    hc_local(&["get", &address(target)])
}
pub fn normalize(t: &Value) -> Value {
    let kind = match t["status"]["app"]
        .as_str()
        .or(t["labels"]["vega.harness"].as_str())
        .or(t["labels"]["vega.kind"].as_str())
        .unwrap_or("")
    {
        "claude-code" => "claude",
        k => k,
    };
    let pane = t["address"].as_str().unwrap_or("");
    let name = t["name"].as_str().unwrap_or("");
    let session =
        vega_herdr::state::spawn_of_on(machine(), pane, name, kind).and_then(|r| r.session);
    let argv: Vec<String> = t["argv"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    let model = t["labels"]["vega.model"]
        .as_str()
        .map(String::from)
        .or_else(|| tier::explicit_model(&argv));
    json!({"parent":t["parent"].as_str().or(t["labels"]["vega.parent"].as_str()),
        "tier_why":t["labels"]["vega.tier-why"],"bead":t["labels"]["vega.bead"],
        "mode":t["labels"]["vega.mode"],"tier":t["labels"]["vega.tier"],"model":model,
        "pane_id":pane,"name":name,"agent":kind,"agent_status":t["status"]["state"],"backend":"hc",
        "cwd":t["foreground"]["cwd"].as_str().or(t["cwd"].as_str()).unwrap_or(""),
        "agent_session":{"value":session},"completion_seq":t["turn"]})
}
pub fn agent(target: &str) -> Result<Value, Failure> {
    if is_hc_target(target)? {
        Ok(json!({"result":{"agent":normalize(&info(target)?)}}))
    } else {
        herdr(&[
            "agent",
            "get",
            target.strip_prefix("herdr:").unwrap_or(target),
        ])
    }
}
pub fn read(target: &str, lines: u32) -> Result<String, Failure> {
    let v = hc_local(&["read", &address(target), "--lines", &lines.to_string()])?;
    v["text"].as_str().map(String::from).ok_or_else(|| {
        Failure::new(
            "hc_bad_output",
            "terminal read has no text",
            "check hc --version",
        )
    })
}
pub fn body(text: &str, footer: Footer, remote: bool) -> Result<String, Failure> {
    let caller = own_terminal()?;
    let (origin, reply, host) = reply_origin(caller.pane(), remote);
    let f = footer_text(
        footer,
        caller.pane(),
        &reply,
        host.as_deref(),
        machine().is_some_and(vega_herdr::state::is_inbox_only),
    );
    Ok(format!("{text}\n\n---\n[vega-mux] from {origin}{f}"))
}
pub fn send(target: &str, text: &str, footer: Footer) -> Result<(), Failure> {
    let t = info(target)?;
    let pane = str_of(&t, "address");
    let caller = own_terminal()?;
    if pane == caller.pane() && machine().is_none() {
        return Err(Failure::new(
            "self_send",
            "target is your own terminal",
            "run `vega mux` to list other agents",
        ));
    }
    let remote = machine().is_some() || parse(pane).is_some_and(|p| p.machine.is_some());
    wait_for_empty_input(pane)?;
    let sent = hc_local(&["send", pane, &body(text, footer, remote)?])?;
    // vega-rzxt: Codex on Windows ConPTY can keep a long multiline paste in its
    // composer; hc then reports started:false. One Enter submits it.
    if unsubmitted(&sent, &info(pane)?) {
        hc_local(&["keys", pane, "enter"])?;
    }
    Ok(())
}
/// Never type into a person's unsent draft: hc's own key-count gate is off
/// (vega config unit hc.config, `draft_wait = 0`), so wait until the visible
/// input box is empty, at most `VEGA_MUX_DRAFT_WAIT_MS` (default 60 s). A
/// screen without a known input box (shell, unreadable) goes ahead.
fn wait_for_empty_input(pane: &str) -> Result<(), Failure> {
    let wait = env::var("VEGA_MUX_DRAFT_WAIT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60_000);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(wait);
    loop {
        let shown = hc_local(&["read", "--lines", "0", pane])
            .ok()
            .and_then(|v| v["text"].as_str().map(String::from));
        if !shown.as_deref().is_some_and(holds_draft) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            return Err(Failure::new(
                "draft_pending",
                format!("{pane} has an unsent draft in its input box"),
                "retry later, or `vega post send` (it waits until the input box is clear)",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(1000));
    }
}
fn holds_draft(screen: &str) -> bool {
    use vega_herdr::draft::{draft, Draft};
    matches!(draft(screen), Draft::Text(_) | Draft::Opaque)
}
/// The send did not start a turn and the agent is still idle at that turn.
fn unsubmitted(sent: &Value, now: &Value) -> bool {
    sent["started"] == false
        && sent["status"] != "working"
        && now["status"]["state"] != "working"
        && now["turn"] == sent["turn"]
}
pub fn close(target: &str) -> Result<(), Failure> {
    let t = match info(target) {
        Ok(t) => t,
        Err(f) if f.code == "pane_not_found" => {
            println!("closed: {target} (already absent)");
            return Ok(());
        }
        Err(f) => return Err(f),
    };
    let pane = str_of(&t, "address");
    if machine().is_none() && own_terminal().is_ok_and(|c| c.pane() == pane) {
        return Err(Failure::new(
            "self_close",
            "refusing to close your own terminal",
            "close another agent",
        ));
    }
    reopen::snapshot(&normalize(&t));
    let placeholder = t["labels"]["vega.worktree-placeholder"]
        .as_str()
        .filter(|p| vega_herdr::pane::is_hc_id(p));
    if let Some(p) = placeholder {
        let all = vega_herdr::hc::terminal_list()?;
        if let Some(shell) = worktree_placeholder(&t, &all) {
            if shell["state"] == "live" {
                hc_local(&["kill", p])?;
            }
            hc_local(&["rm", p])?;
        }
    }
    if t["state"] == "live" {
        hc_local(&["kill", pane])?;
    }
    hc_local(&["rm", pane])?;
    forget(pane);
    println!("closed: {pane}");
    Ok(())
}

// A worktree space starts with a shell created by space.new. Only remove that
// explicitly owned placeholder, and only when nobody else uses its space.
fn worktree_placeholder<'a>(worker: &Value, all: &'a Value) -> Option<&'a Value> {
    let rows = all["terminals"].as_array()?;
    let pane = worker["address"].as_str()?;
    let space = worker["labels"]["herdr.space"].as_str()?;
    let id = worker["labels"]["vega.worktree-placeholder"].as_str()?;
    let shell = rows.iter().find(|t| {
        t["address"] == id
            && t["labels"]["vega.worktree-owner"] == pane
            && t["labels"]["herdr.space"] == space
    })?;
    if rows.iter().any(|t| {
        t["state"] == "live"
            && t["labels"]["herdr.space"] == space
            && t["address"] != pane
            && t["address"] != id
    }) {
        return None;
    }
    // A shell now running another program belongs to its user.
    let basename = |s: &str| {
        s.rsplit('/')
            .next()
            .unwrap_or(s)
            .trim_start_matches('-')
            .to_string()
    };
    let launch = shell["argv"][0].as_str().map(basename);
    let foreground = shell["foreground"]["name"]
        .as_str()
        .or(shell["foreground"]["argv"][0].as_str())
        .map(basename);
    if foreground.is_some() && foreground != launch {
        return None;
    }
    Some(shell)
}

pub fn home(all: bool) -> Result<(), Failure> {
    if machine().is_some() {
        return Err(Failure::new(
            "unsupported_scope",
            "hc home has no machine scope",
            "run `vega mux` on that machine",
        ));
    }
    let list = vega_herdr::hc::terminal_list()?;
    let own = own_terminal().ok();
    let caller = own.as_ref().and_then(|o| info(o.pane()).ok());
    let space = caller
        .as_ref()
        .and_then(|v| v["labels"]["herdr.space"].as_str());
    let rows: Vec<_> = list["terminals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| {
            t["state"] == "live"
                && (all || space.is_none() || t["labels"]["herdr.space"].as_str() == space)
        })
        .map(normalize)
        .collect();
    if rows.is_empty() {
        println!("agents: 0 live agents");
    } else {
        for line in agent_table(&rows.iter().collect::<Vec<_>>()) {
            println!("{line}");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_unstarted_send_to_an_idle_agent_needs_one_enter() {
        let idle = json!({"status":{"state":"idle"},"turn":3});
        assert!(unsubmitted(&json!({"started":false,"status":"done","turn":3}), &idle));
        let claude = |input: &str| {
            format!("transcript\n────────\n❯ {input}\n────────\n  ? for shortcuts\n")
        };
        assert!(holds_draft(&claude("half a sentence")));
        assert!(!holds_draft(&claude("")));
        assert!(!holds_draft("~\n❯ ls\n"), "a shell prompt is no input box");
        assert!(!unsubmitted(&json!({"started":true,"status":"working","turn":4}), &idle));
        let working = json!({"status":{"state":"working"},"turn":3});
        assert!(!unsubmitted(&json!({"started":false,"status":"done","turn":3}), &working));
        let next = json!({"status":{"state":"idle"},"turn":4});
        assert!(!unsubmitted(&json!({"started":false,"status":"done","turn":3}), &next));
    }
    #[test]
    fn worktree_cleanup_only_takes_owned_unshared_placeholder() {
        let worker =
            json!({"address":"t8","labels":{"herdr.space":"sp2","vega.worktree-placeholder":"t9"}});
        let shell = json!({"address":"t9","state":"live","argv":["/bin/zsh","-l"],"foreground":{"name":"zsh","argv":["-zsh"],"cwd":"/repo"},"labels":{"herdr.space":"sp2","vega.worktree-owner":"t8"}});
        let mut all = json!({"terminals":[worker,shell]});
        assert!(worktree_placeholder(&worker, &all).is_some());
        all["terminals"][1]["labels"]["vega.worktree-owner"] = "other".into();
        assert!(worktree_placeholder(&worker, &all).is_none());
        all["terminals"][1] = shell.clone();
        all["terminals"]
            .as_array_mut()
            .unwrap()
            .push(json!({"address":"t10","state":"live","labels":{"herdr.space":"sp2"}}));
        assert!(worktree_placeholder(&worker, &all).is_none());
        all["terminals"].as_array_mut().unwrap().pop();
        all["terminals"][1]["foreground"] = json!({"argv":["vim"]});
        assert!(worktree_placeholder(&worker, &all).is_none());
    }
}
