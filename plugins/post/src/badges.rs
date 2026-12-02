//! Publish saved v2 rows and mirror live peer rows for herdr-app.
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use vega_herdr::{badges::STALE_SECS, project::encode_component, state};
use vega_registry::{self as registry, View};

const MAX_ROW_BYTES: u64 = 512 * 1024;

pub fn root() -> Option<PathBuf> {
    Some(vega_herdr::platform::state_home()?.join("vega/badges"))
}

pub fn fresh(at: i64, now: i64) -> bool {
    (-30..=STALE_SECS).contains(&now.saturating_sub(at))
}

/// Use the original row timestamp so a stopped writer cannot renew a row.
pub fn local_entries(root: &Path, host: &str, now: i64) -> io::Result<BTreeMap<String, Value>> {
    let dir = root.join("v2");
    let mut entries = BTreeMap::new();
    for entry in list(&dir)?.into_iter().filter(|e| is_row(&e.path())) {
        let path = entry.path();
        let mut body = Vec::new();
        if let Err(e) =
            fs::File::open(&path).and_then(|f| f.take(MAX_ROW_BYTES + 1).read_to_end(&mut body))
        {
            if e.kind() != io::ErrorKind::NotFound {
                crate::log(&format!("badges: {}: {e}", path.display()));
            }
            continue;
        }
        if body.len() as u64 > MAX_ROW_BYTES {
            crate::log(&format!(
                "badges: {} exceeds {MAX_ROW_BYTES} bytes",
                path.display()
            ));
            continue;
        }
        let Ok(row) = serde_json::from_slice::<Value>(&body) else {
            continue;
        };
        let Some(project) = row["project"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        if valid_row(&row, now)
            && path.file_stem().and_then(|s| s.to_str()) == Some(&encode_component(project))
        {
            entries.insert(registry::badge_key(host, project), row);
        }
    }
    Ok(entries)
}

fn valid_row(row: &Value, now: i64) -> bool {
    row["schema"] == 2 && row["at"].as_i64().is_some_and(|at| fresh(at, now))
}

pub async fn pull(
    root: &Path,
    kv: &async_nats::jetstream::kv::Store,
    view: &View,
    host: &str,
    now: i64,
) -> io::Result<()> {
    let own = registry::token(host);
    let inbox_only = state::inbox_only_hosts();
    let gets = view.keys.iter().filter_map(|key| {
        let (peer, project) = if let Some((peer, project)) = registry::parse_badge_key(key) {
            if inbox_only.iter().any(|h| h == peer)
                || !view.beat_at(peer).is_some_and(|at| fresh(at, now))
            {
                return None;
            }
            (peer, Some(project))
        } else {
            let peer = registry::relayed_badges_host(key)?;
            if !inbox_only.iter().any(|h| h == peer) {
                return None;
            }
            (peer, None)
        };
        (peer != own).then_some(async move {
            let rows = match kv.get(key).await {
                Ok(Some(body)) => match project {
                    Some(project) => native_row(&body, project, now),
                    None => crate::badge_relay::cached_rows(&body, now),
                },
                Ok(None) => Ok(Vec::new()),
                Err(e) => Err(e.to_string()),
            };
            (peer, rows)
        })
    });
    let mut gets = stream::iter(gets).buffer_unordered(32);
    let dir = root.join("remote");
    let mut failed = BTreeMap::new();
    let mut keep = HashSet::new();
    while let Some((peer, rows)) = gets.next().await {
        match rows {
            Ok(rows) => {
                for (project, row) in rows {
                    let path = dir.join(peer).join(format!("{project}.json"));
                    if let Err(e) = write(&path, &row) {
                        failed.insert(peer.to_string(), e.to_string());
                    }
                    keep.insert(path);
                }
            }
            Err(e) => {
                failed.insert(peer.to_string(), e);
            }
        }
    }
    for entry in list(&dir)? {
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let peer = entry.file_name().to_string_lossy().into_owned();
        if failed.contains_key(&peer) {
            continue;
        }
        let removed = (|| -> io::Result<()> {
            for entry in list(&entry.path())? {
                let path = entry.path();
                if is_row(&path) && !keep.contains(&path) {
                    fs::remove_file(path)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = removed {
            failed.insert(peer, e.to_string());
        }
    }
    let errors = dir.join("errors.json");
    if failed.is_empty() {
        return match fs::remove_file(errors) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }
    write(&errors, &json!({"at": now, "errors": failed}))
}

fn native_row(body: &[u8], project: &str, now: i64) -> Result<Vec<(String, Value)>, String> {
    let row: Value = serde_json::from_slice(body).map_err(|e| e.to_string())?;
    if row["schema"] != 2
        || row["project"]
            .as_str()
            .is_none_or(|id| encode_component(id) != project)
        || !row["at"].is_i64()
    {
        return Err("invalid badge row".into());
    }
    Ok(valid_row(&row, now)
        .then(|| (project.to_string(), row))
        .into_iter()
        .collect())
}

fn list(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    match fs::read_dir(path) {
        Ok(entries) => entries.collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn is_row(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
}

fn write(path: &Path, value: &Value) -> io::Result<()> {
    let body = value.to_string();
    if fs::read(path).is_ok_and(|old| old == body.as_bytes()) {
        return Ok(());
    }
    fs::create_dir_all(path.parent().expect("badge cache directory"))?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, body)?;
    vega_herdr::platform::replace(tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reconciles_project_rows_and_mirrors_fresh_peer_badges() {
        let temp = tempfile::tempdir().unwrap();
        let (_server, url) = crate::registry_read_test::start(temp.path(), "");
        let client = async_nats::connect(url).await.unwrap();
        let kv = async_nats::jetstream::new(client.clone())
            .create_key_value(async_nats::jetstream::kv::Config {
                bucket: registry::BUCKET.into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let now = vega_ci_watch::unix_now();
        let origin = temp.path().join("origin");
        let viewer = temp.path().join("viewer");
        let project = "git.example/team/repo";
        let project_file = format!("{}.json", encode_component(project));
        let local = origin.join("v2").join(&project_file);
        let cached = viewer.join("remote/ganymede").join(&project_file);
        let row = json!({
            "schema": 2, "project": project, "at": now, "notes": 1, "decisions": 1,
            "waiting_panes": [{"pane": "hc:t7"}],
            "decision_texts": [{"id":"b-1","question":"What next?"}],
            "checkout":"/remote/worktree"
        });
        write(&local, &row).unwrap();
        write(&origin.join("v2/bogus.json"), &row).unwrap();
        let desired = local_entries(&origin, "ganymede", now).unwrap();
        let key = registry::badge_key("ganymede", project);
        assert_eq!(desired, BTreeMap::from([(key.clone(), row.clone())]));
        let last = registry::reconcile(&kv, "ganymede", desired.clone(), &BTreeMap::new(), &[])
            .await
            .unwrap();
        let revision = kv.entry(&key).await.unwrap().unwrap().revision;
        registry::reconcile(&kv, "ganymede", desired, &last, &[])
            .await
            .unwrap();
        assert_eq!(
            kv.entry(&key).await.unwrap().unwrap().revision,
            revision,
            "an unchanged row only renews the beat"
        );

        let mut view = registry::read(&client, &kv).await.unwrap();
        assert!(view.keys.contains(&key));
        assert!(!view.entries.contains_key(&key));
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&cached).unwrap()).unwrap(),
            row
        );

        kv.put(&key, "{}".into()).await.unwrap();
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        assert!(cached.exists(), "a failed source keeps its last row");
        let errors: Value =
            serde_json::from_slice(&fs::read(viewer.join("remote/errors.json")).unwrap()).unwrap();
        assert!(errors["errors"]["ganymede"].is_string());

        kv.put(&key, row.to_string().into()).await.unwrap();
        let beat = registry::beat_key("ganymede");
        view.entries.insert(beat.clone(), json!({"at": now + 15}));
        pull(&viewer, &kv, &view, "proteus", now + STALE_SECS + 1)
            .await
            .unwrap();
        assert!(
            !cached.exists(),
            "an old row expires even if the beat was renewed"
        );
        assert!(!viewer.join("remote/errors.json").exists());
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        view.entries
            .insert(beat.clone(), json!({"at": now - STALE_SECS - 1}));
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        assert!(!cached.exists(), "a stale beat expires even a fresh row");
        view.entries.insert(beat, json!({"at": now}));
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        assert!(cached.exists());
        registry::reconcile(&kv, "ganymede", BTreeMap::new(), &last, &view.keys)
            .await
            .unwrap();
        pull(&viewer, &kv, &view, "proteus", now).await.unwrap();
        assert!(!cached.exists(), "a deleted row leaves no cache file");
    }
}
