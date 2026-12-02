//! Inbox-only vegad relays a bounded display snapshot through its private control host.
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use vega_herdr::{pane::is_hc_id, project::encode_component, state};
use vega_registry as registry;

const MAX_PAYLOAD: usize = 256 * 1024;
const MAX_PROJECTS: usize = 128;
const MAX_WAITERS: usize = 64;
const MAX_PROJECT_BYTES: usize = 125;
const MAX_NAME: usize = 120;
const MAX_TITLE: usize = 512;
const MAX_COUNT: u64 = 65_535;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema: u8,
    at: i64,
    rows: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    schema: u8,
    project: String,
    at: i64,
    notes: u64,
    decisions: u64,
    waiting: u64,
    waiting_panes: Vec<Waiter>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Waiter {
    pane: String,
    name: String,
    title: String,
    attention: String,
}

fn local_pane(pane: &str) -> bool {
    pane.len() <= 32 && is_hc_id(pane.strip_prefix("hc:").unwrap_or(pane))
}

fn waiting_attention(s: &str) -> bool {
    matches!(s, "asking" | "silent" | "input")
}

fn display_text(s: &str, max: usize) -> bool {
    s.chars().count() <= max && !s.chars().any(char::is_control)
}

fn project_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_PROJECT_BYTES && !s.chars().any(char::is_control)
}

fn decode(payload: &[u8]) -> Result<Snapshot, String> {
    // Struct deserialization also accepts arrays. Require named fields at every level.
    if payload.len() > MAX_PAYLOAD {
        return Err("badge payload too large".into());
    }
    let snapshot: Snapshot =
        serde_json::from_slice(payload).map_err(|_| "invalid badge snapshot")?;
    let object: Value = serde_json::from_slice(payload).map_err(|_| "invalid badge snapshot")?;
    if !object.is_object()
        || object["rows"].as_array().is_none_or(|rows| {
            rows.iter().any(|row| {
                !row.is_object()
                    || row["waiting_panes"]
                        .as_array()
                        .is_none_or(|panes| panes.iter().any(|w| !w.is_object()))
            })
        })
    {
        return Err("badge snapshot must use named fields".into());
    }
    let mut projects = HashSet::new();
    if snapshot.schema != 2
        || snapshot.rows.len() > MAX_PROJECTS
        || snapshot.rows.iter().any(|row| {
            row.schema != 2
                || !project_id(&row.project)
                || !projects.insert(&row.project)
                || !crate::badges::fresh(row.at, snapshot.at)
                || [row.notes, row.decisions, row.waiting]
                    .into_iter()
                    .any(|n| n > MAX_COUNT)
                || row.waiting_panes.len() > MAX_WAITERS
                || row.waiting_panes.len() as u64 > row.waiting
                || row.waiting_panes.iter().any(|w| {
                    !local_pane(&w.pane)
                        || !waiting_attention(&w.attention)
                        || !display_text(&w.name, MAX_NAME)
                        || !display_text(&w.title, MAX_TITLE)
                })
        })
    {
        return Err("invalid badge row".into());
    }
    Ok(snapshot)
}

pub fn cached_rows(payload: &[u8], now: i64) -> Result<Vec<(String, Value)>, String> {
    let snapshot = decode(payload)?;
    if !crate::badges::fresh(snapshot.at, now) {
        return Ok(Vec::new());
    }
    snapshot
        .rows
        .into_iter()
        .filter(|row| crate::badges::fresh(row.at, now))
        .map(|row| {
            let key = encode_component(&row.project);
            serde_json::to_value(row)
                .map(|value| (key, value))
                .map_err(|e| e.to_string())
        })
        .collect()
}

pub async fn receive(
    client: &async_nats::Client,
    receiver: &str,
    from: &str,
    payload: &[u8],
) -> Result<(), (&'static str, String)> {
    if from.is_empty()
        || from != registry::token(from)
        || !state::is_inbox_only(from)
        || state::is_inbox_only(receiver)
    {
        return Err((
            "denied",
            "badge relay requires an inbox-only sender and private receiver".into(),
        ));
    }
    let snapshot = decode(payload).map_err(|why| ("denied", why))?;
    if !crate::badges::fresh(snapshot.at, vega_ci_watch::unix_now()) {
        return Err(("denied", "stale badge snapshot".into()));
    }
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        let key = registry::relayed_badges_key(from);
        registry::broker_context(client.clone())
            .publish(
                format!("$KV.{}.{key}", registry::BUCKET),
                serde_json::to_vec(&snapshot)
                    .map_err(|e| e.to_string())?
                    .into(),
            )
            .await
            .map_err(|e| e.to_string())?
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>(())
    })
    .await
    .unwrap_or_else(|_| Err("publish timed out".into()));
    result.map_err(|why| ("handler_failed", why))
}

fn sample(root: &Path, host: &str, now: i64) -> Result<Vec<u8>, String> {
    let rows = crate::badges::local_entries(root, host, now).map_err(|e| e.to_string())?;
    let text = |v: &Value, max| {
        v.as_str()
            .unwrap_or_default()
            .chars()
            .take(max)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect()
    };
    let rows = rows
        .values()
        .filter_map(|row| {
            let project = row["project"]
                .as_str()
                .filter(|p| project_id(p))?
                .to_string();
            let count = |key: &str| row[key].as_u64().unwrap_or(0).min(MAX_COUNT);
            // The snapshot carries counts and display text. Checkout paths and
            // decision cards stay on the source host, where they can drive actions.
            let waiting_panes = row["waiting_panes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|w| {
                    let pane = w["pane"].as_str().filter(|p| local_pane(p))?;
                    let attention = w["attention"].as_str().filter(|s| waiting_attention(s))?;
                    Some(Waiter {
                        pane: pane.to_string(),
                        name: text(&w["name"], MAX_NAME),
                        title: text(&w["title"], MAX_TITLE),
                        attention: attention.to_string(),
                    })
                })
                .take(MAX_WAITERS.min(count("waiting") as usize))
                .collect();
            Some(Row {
                schema: 2,
                project,
                at: row["at"].as_i64()?,
                notes: count("notes"),
                decisions: count("decisions"),
                waiting: count("waiting"),
                waiting_panes,
            })
        })
        .collect::<Vec<_>>();
    if rows.len() > MAX_PROJECTS {
        return Err("too many badge projects for relay".into());
    }
    let body = serde_json::to_vec(&Snapshot {
        schema: 2,
        at: now,
        rows,
    })
    .map_err(|e| e.to_string())?;
    if body.len() > MAX_PAYLOAD {
        return Err("badge payload too large".into());
    }
    Ok(body)
}

#[derive(Default)]
pub struct Publisher {
    next: Option<Instant>,
    failed: bool,
}

impl Publisher {
    pub async fn run(&mut self, client: &async_nats::Client, host: &str) {
        if self.next.is_some_and(|next| Instant::now() < next) {
            return;
        }
        let started = Instant::now();
        let result = async {
            let env = vega_theme_sync::Env::from_env().ok_or("no theme config environment")?;
            let control = vega_theme_sync::prefs::load(&env)?.control;
            let root = crate::badges::root().ok_or("no state directory")?;
            Self::publish(client, &control, host, &root).await
        }
        .await;
        self.next = Some(
            started
                + if result.is_ok() {
                    crate::REGISTRY_EVERY
                } else {
                    Duration::from_secs(60)
                },
        );
        if let Err(why) = &result {
            if !self.failed {
                crate::log(&format!("badges: status relay failed ({why})"));
            }
        }
        self.failed = result.is_err();
    }

    pub(crate) async fn publish(
        client: &async_nats::Client,
        control: &str,
        host: &str,
        root: &Path,
    ) -> Result<(), String> {
        if control.is_empty()
            || control != registry::token(control)
            || state::is_inbox_only(control)
        {
            return Err("invalid private control host".into());
        }
        let payload = sample(root, host, vega_ci_watch::unix_now())?;
        tokio::time::timeout(Duration::from_secs(5), async {
            let answer = client
                .request(crate::cmd::subject(control, "badges", host), payload.into())
                .await
                .map_err(|e| e.to_string())?;
            let reply: Value =
                serde_json::from_slice(&answer.payload).map_err(|e| e.to_string())?;
            if reply["ok"] != true {
                return Err("badge relay refused status".into());
            }
            Ok(())
        })
        .await
        .unwrap_or_else(|_| Err("relay timed out".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn samples_are_bounded_display_data_with_source_timestamps() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("v2");
        fs::create_dir_all(&local).unwrap();
        let project = "git.example/team/repo";
        let file = local.join(format!("{}.json", encode_component(project)));
        fs::write(
            file,
            json!({
                "schema":2, "project":project, "at":123, "notes":1, "decisions":1, "waiting":2,
                "waiting_panes":[
                    {"pane":"hc:t7","name":"Agent","title":"Two\nlines","attention":"asking"},
                    {"pane":"hc:proteus/t8","name":"Foreign","title":"Ignore","attention":"input"}
                ],
                "checkout":"/corp/project", "decision_texts":[{"question":"Private"}]
            })
            .to_string(),
        )
        .unwrap();
        let bytes = sample(dir.path(), "puck", 124).unwrap();
        let rows = cached_rows(&bytes, 124).unwrap();
        assert_eq!(
            rows,
            vec![(
                encode_component(project),
                json!({
                    "schema":2, "project":project, "at":123, "notes":1, "decisions":1, "waiting":2,
                    "waiting_panes":[{"pane":"hc:t7","name":"Agent","title":"Two lines","attention":"asking"}]
                })
            )]
        );
        assert!(cached_rows(&bytes, 184).unwrap().is_empty());
        assert!(decode(&vec![b' '; MAX_PAYLOAD + 1]).is_err());
        assert!(decode(br#"[2,124,[]]"#).is_err());
    }
}
