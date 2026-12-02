//! `auth-config --registry-read` against a real broker (vega-lhc.90): a local
//! nats-server in a temp dir with the rendered authorization block and
//! throwaway keys. The inbox-only host reads its one key and nothing else,
//! and cannot write; vegad's theme path resolves the control host's mode.

use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use async_nats::jetstream;
use serde_json::{json, Value};
use vega_theme_sync::{state, Env, Mode, Watcher};

use crate::auth::{self, Entry};
use crate::theme;

pub struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A local nats-server with JetStream in `dir` and the rendered
/// authorization block; returns it (killed on drop) and its URL once it is
/// ready. A port picked free can be taken by a parallel test's broker before
/// this one binds it; that nats-server exits, and another port is tried.
pub fn start(dir: &std::path::Path, authz: &str) -> (Server, String) {
    let conf = dir.join("nats.conf");
    let log = dir.join("nats.log");
    for _ in 0..5 {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        std::fs::write(
            &conf,
            format!(
                "listen: 127.0.0.1:{port}\njetstream {{ store_dir: \"{}\", max_file_store: 64G }}\n{authz}",
                dir.join("js").display()
            ),
        )
        .unwrap();
        let mut child = Server(
            Command::new("nats-server")
                .arg("-c")
                .arg(&conf)
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&log).unwrap())
                .spawn()
                .expect("nats-server not on PATH: run the tests via `mise run check`"),
        );
        // Its own log, not a connect: a connect may reach the other broker.
        let until = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < until {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            if text.contains("Server is ready") {
                return (child, format!("nats://127.0.0.1:{port}"));
            }
            if child.0.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        eprintln!(
            "nats-server on {port} not ready, retrying:\n{}",
            std::fs::read_to_string(&log).unwrap_or_default()
        );
    }
    panic!("no local nats-server came up in {}", dir.display());
}

pub fn user() -> (String, String) {
    let kp = nkeys::KeyPair::new_user();
    (kp.seed().unwrap(), kp.public_key())
}

pub async fn connect(url: &str, seed: &str, inbox: &str) -> async_nats::Client {
    // A deadline, not a try count: on a loaded host nats-server's start and
    // each connect attempt take longer. Only a broker that never comes up
    // waits it out.
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < until {
        if let Ok(c) = async_nats::ConnectOptions::with_nkey(seed.into())
            .custom_inbox_prefix(inbox)
            .request_timeout(Some(Duration::from_millis(500)))
            .connect(url)
            .await
        {
            return c;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("local nats-server did not come up at {url}");
}

/// Denied publishes are dropped by the server: the request times out.
pub async fn denied(c: &async_nats::Client, subject: &str, payload: &str) -> bool {
    c.request(subject.to_string(), payload.to_string().into())
        .await
        .is_err()
}

/// Observe the broker's actual ACL rejection instead of waiting for every
/// denied request to time out. Positive requests retain a generous deadline.
struct PermissionProbe {
    client: async_nats::Client,
    errors: tokio::sync::mpsc::UnboundedReceiver<String>,
    reply: String,
}

impl PermissionProbe {
    async fn connect(url: &str, seed: &str, inbox: &str) -> Self {
        let (errors, receiver) = tokio::sync::mpsc::unbounded_channel();
        let client = async_nats::ConnectOptions::with_nkey(seed.into())
            .custom_inbox_prefix(inbox)
            .request_timeout(Some(Duration::from_secs(5)))
            .event_callback(move |event| {
                let errors = errors.clone();
                async move {
                    if let async_nats::Event::ServerError(error) = event {
                        let _ = errors.send(error.to_string());
                    }
                }
            })
            .connect(url)
            .await
            .unwrap();
        Self {
            client,
            errors: receiver,
            reply: format!("{inbox}.permission-probe"),
        }
    }

    async fn rejected(&mut self, action: &str, subject: &str) {
        let error = tokio::time::timeout(Duration::from_secs(5), self.errors.recv())
            .await
            .expect("broker did not report the expected permission violation")
            .expect("permission event channel closed");
        assert!(
            error.contains("Permissions Violation")
                && error.contains(action)
                && error.contains(&format!("\"{subject}\"")),
            "{action} {subject}: {error}"
        );
    }

    async fn publish_denied(
        &mut self,
        subject: &str,
        headers: async_nats::HeaderMap,
        payload: &str,
    ) {
        self.client
            .publish_with_reply_and_headers(
                subject.to_string(),
                self.reply.clone(),
                headers,
                payload.to_string().into(),
            )
            .await
            .unwrap();
        self.rejected("Publish", subject).await;
    }
}

#[test]
fn registry_read_is_one_key_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let (admin_seed, admin) = user();
    let (proteus_seed, proteus) = user();
    let (ganymede_seed, ganymede) = user();
    let (deimos_seed, deimos) = user();
    let entries = vec![
        Entry {
            host: "proteus".into(),
            key: proteus,
        },
        Entry {
            host: "ganymede".into(),
            key: ganymede,
        },
        Entry {
            host: "deimos".into(),
            key: deimos,
        },
    ];
    let reads = vec![auth::parse_registry_read("deimos=proteus.theme").unwrap()];
    let authz = auth::render(
        &entries,
        Some(&admin),
        &["registry".into()],
        &["deimos".into()],
        None,
        &[],
        &[],
        &reads,
        None,
        &[],
        None,
    );
    let (_server, url) = start(dir.path(), &authz);

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            // The admin creates the bucket as `vega post provision registry` does.
            let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
            jetstream::new(a)
                .create_key_value(jetstream::kv::Config {
                    bucket: vega_registry::BUCKET.into(),
                    history: 1,
                    max_bytes: 64 << 20,
                    ..Default::default()
                })
                .await
                .unwrap();
            let p = connect(&url, &proteus_seed, "_INBOX_proteus").await;
            let pkv = jetstream::new(p.clone())
                .get_key_value(vega_registry::BUCKET)
                .await
                .unwrap();
            pkv.put("proteus.theme", json!({"mode": "dark"}).to_string().into())
                .await
                .unwrap();
            pkv.put("proteus.beat", json!({"at": 1}).to_string().into())
                .await
                .unwrap();
            let g = connect(&url, &ganymede_seed, "_INBOX_ganymede").await;
            jetstream::new(g)
                .get_key_value(vega_registry::BUCKET)
                .await
                .unwrap()
                .put(
                    "ganymede.theme",
                    json!({"mode": "light"}).to_string().into(),
                )
                .await
                .unwrap();

            // Controls: the same calls succeed with a full host's grant, so a
            // failure below is the permission, not the probe.
            assert!(vega_registry::get_one(&p, "ganymede.theme")
                .await
                .unwrap()
                .is_some());
            assert!(!denied(&p, "$KV.VEGA_REGISTRY.proteus.x", "{}").await);
            assert!(
                !denied(
                    &p,
                    "$JS.API.STREAM.INFO.KV_VEGA_REGISTRY",
                    r#"{"subjects_filter":">"}"#
                )
                .await
            );

            let d = connect(&url, &deimos_seed, "_INBOX_deimos").await;
            // The granted key.
            assert_eq!(
                vega_registry::get_one(&d, "proteus.theme").await.unwrap(),
                Some(json!({"mode": "dark"}))
            );
            // No other key, also not through the bare direct get or stream info.
            assert!(vega_registry::get_one(&d, "ganymede.theme").await.is_err());
            assert!(vega_registry::get_one(&d, "proteus.beat").await.is_err());
            assert!(
                denied(
                    &d,
                    "$JS.API.DIRECT.GET.KV_VEGA_REGISTRY",
                    r#"{"last_by_subj":"$KV.VEGA_REGISTRY.ganymede.theme"}"#
                )
                .await
            );
            assert!(
                denied(
                    &d,
                    "$JS.API.STREAM.INFO.KV_VEGA_REGISTRY",
                    r#"{"subjects_filter":">"}"#
                )
                .await
            );
            assert!(jetstream::new(d.clone())
                .get_key_value(vega_registry::BUCKET)
                .await
                .is_err());
            // A payload on the granted subject never yields another key.
            for body in [
                r#"{"seq":1}"#,
                r#"{"last_by_subj":"$KV.VEGA_REGISTRY.ganymede.theme"}"#,
            ] {
                if let Ok(m) = d
                    .request(
                        vega_registry::direct_get_subject("proteus.theme"),
                        body.into(),
                    )
                    .await
                {
                    let subj = m
                        .headers
                        .as_ref()
                        .and_then(|h| h.get("Nats-Subject"))
                        .map(|v| v.as_str().to_string());
                    assert!(
                        subj.is_none()
                            || subj.as_deref() == Some("$KV.VEGA_REGISTRY.proteus.theme"),
                        "{body}: {subj:?}"
                    );
                }
            }
            // No put, delete or purge, of the granted key or its own.
            assert!(denied(&d, "$KV.VEGA_REGISTRY.proteus.theme", r#"{"mode":"light"}"#).await);
            assert!(denied(&d, "$KV.VEGA_REGISTRY.deimos.theme", r#"{"mode":"light"}"#).await);
            let mut del = async_nats::HeaderMap::new();
            del.insert("KV-Operation", "DEL");
            assert!(d
                .request_with_headers("$KV.VEGA_REGISTRY.proteus.theme", del, "".into())
                .await
                .is_err());
            assert!(denied(&d, "$JS.API.STREAM.PURGE.KV_VEGA_REGISTRY", "{}").await);
            // No watch: neither a consumer nor a plain subscription.
            assert!(denied(&d, "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY", "{}").await);
            assert!(
                denied(
                    &d,
                    "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY.w.$KV.VEGA_REGISTRY.>",
                    "{}"
                )
                .await
            );
            let mut sub = d.subscribe("$KV.VEGA_REGISTRY.>").await.unwrap();
            d.flush().await.unwrap();
            pkv.put("proteus.beat", json!({"at": 2}).to_string().into())
                .await
                .unwrap();
            use futures_util::StreamExt;
            // Silent or closed by the server; never a message.
            if let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(500), sub.next()).await
            {
                panic!("deimos watched {}", m.subject);
            }
            assert_eq!(
                vega_registry::get_one(&d, "proteus.theme").await.unwrap(),
                Some(json!({"mode": "dark"}))
            );

            // vegad's path on the inbox-only host: the control mode, applied.
            let modes = theme::mode_of(&d, "proteus").await.unwrap();
            assert_eq!(modes.get("proteus"), Some(&Mode::Dark));
            let home = tempfile::tempdir().unwrap();
            let env = Env::at(home.path());
            let remote: theme::Remote = Default::default();
            *remote.lock().unwrap() = modes;
            let mut w = Watcher::default();
            let mut err = String::new();
            assert!(theme::step(&env, None, &mut w, &remote, &mut err).is_some());
            let applied = state::read(&env).unwrap();
            assert_eq!(
                (applied.mode, applied.source.as_str()),
                (Mode::Dark, "registry:proteus")
            );

            // A deleted key reads as nothing, not as an error.
            pkv.delete("proteus.theme").await.unwrap();
            assert_eq!(
                vega_registry::get_one(&d, "proteus.theme").await.unwrap(),
                None::<Value>
            );
            assert!(theme::mode_of(&d, "proteus").await.unwrap().is_empty());
        });
}

#[test]
fn registry_read_needs_an_inbox_only_host() {
    let (_, p) = user();
    let (_, d) = user();
    let entries = [format!("proteus={p}"), format!("deimos={d}")];
    let err = crate::auth_config(
        &entries,
        None,
        None,
        &[],
        &[],
        None,
        &[],
        &[],
        &["deimos=proteus.theme".into()],
        None,
        &[],
        None,
    )
    .unwrap_err();
    assert!(
        err.message.contains("only inbox-only hosts"),
        "{}",
        err.message
    );
    assert!(crate::auth_config(
        &entries,
        None,
        None,
        &[],
        &["deimos".into()],
        None,
        &[],
        &[],
        &["deimos=proteus.*".into()],
        None,
        &[],
        None,
    )
    .is_err());
}

#[test]
fn project_pins_cross_hosts_under_rendered_grants() {
    use vega_registry::pins::{self, Pin};
    let dir = tempfile::tempdir().unwrap();
    let (admin_seed, admin) = user();
    let (pseed, pkey) = user();
    let (gseed, gkey) = user();
    let (dseed, dkey) = user();
    let entries = vec![
        Entry {
            host: "proteus".into(),
            key: pkey,
        },
        Entry {
            host: "ganymede".into(),
            key: gkey,
        },
        Entry {
            host: "puck".into(),
            key: dkey,
        },
    ];
    let project = "github.com/durandom/vega";
    let k = pins::key("proteus", project, "agents", "codex", "budget");
    let uk = vega_registry::uac_key("proteus", project);
    let reads = vec![
        auth::parse_registry_read(&format!("puck={k}")).unwrap(),
        auth::parse_registry_read(&format!("puck={uk}")).unwrap(),
    ];
    let authz = auth::render(
        &entries,
        Some(&admin),
        &["registry".into()],
        &["puck".into()],
        None,
        &[],
        &[],
        &reads,
        None,
        &[],
        None,
    );
    let (_server, url) = start(dir.path(), &authz);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
            jetstream::new(a)
                .create_key_value(jetstream::kv::Config {
                    bucket: vega_registry::BUCKET.into(),
                    history: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            let p = connect(&url, &pseed, "_INBOX_proteus").await;
            let g = connect(&url, &gseed, "_INBOX_ganymede").await;
            let d = connect(&url, &dseed, "_INBOX_puck").await;
            // Cutover uses only an owner's snapshotted keys. Foreign legacy
            // keys survive this owner's apply; replay uses the same backup.
            let legacy = "proteus.lanista.old";
            let old_project = "~/src/vega/.git";
            let old_pin = json!({"project":old_project,"seat":"agents","lane":"codex","tier":"budget","model":null,"at":7,"expires":1});
            let kv = vega_registry::bucket(&p).await.unwrap();
            kv.put(legacy, old_pin.to_string().into()).await.unwrap();
            let gkv = vega_registry::bucket(&g).await.unwrap();
            gkv.put("ganymede.uac.old", json!({"project":old_project,"pane":"old"}).to_string().into()).await.unwrap();
            let snapshot = std::collections::BTreeMap::from([(legacy.into(), old_pin), ("ganymede.uac.old".into(), json!({"project":old_project,"pane":"old"}))]);
            let ids = std::collections::BTreeMap::from([(old_project.into(), serde_json::from_value(json!(project)).unwrap())]);
            let migrated = std::collections::BTreeMap::from([(uk.clone(), json!({"schema":2,"host":"proteus","pane":"w1:p1","project":project,"at":1,"folder_name":"vega"}))]);
            let owned_old_uac = "proteus.uac.old";
            kv.put(owned_old_uac, json!({"project":old_project,"pane":"old"}).to_string().into()).await.unwrap();
            // Notify's worker owns its receipts independently of the metadata clock.
            let sent_key = "proteus.notify.sent";
            let sent = json!({"receipts":{"ganymede=123/toast/raise":{"at":100,"level":"action"}},"acked":{}});
            kv.put(sent_key, sent.to_string().into()).await.unwrap();
            vega_registry::reconcile(&kv,"proteus",Default::default(),&Default::default(),&[legacy.into(),owned_old_uac.into(),sent_key.into()]).await.unwrap();
            assert_eq!(vega_registry::get_one(&p,sent_key).await.unwrap(),Some(sent));
            assert!(vega_registry::get_one(&p,legacy).await.unwrap().is_some());
            assert!(vega_registry::get_one(&p,owned_old_uac).await.unwrap().is_some());
            let plan = vega_registry::cutover::Plan::prepare("proteus", &snapshot, &ids, migrated).unwrap();
            vega_registry::cutover::validate(std::slice::from_ref(&plan)).unwrap();
            plan.apply(&kv).await.unwrap();
            plan.apply(&kv).await.unwrap();
            assert!(vega_registry::get_one(&p, legacy).await.unwrap().is_none());
            assert!(vega_registry::get_one(&p, "ganymede.uac.old").await.unwrap().is_some());
            assert_eq!(vega_registry::get_one(&d, &uk).await.unwrap().unwrap()["project"], project);
            assert!(vega_registry::get_one(&d, "ganymede.uac.old").await.is_err());
            assert!(denied(&d, &format!("$KV.VEGA_REGISTRY.{uk}"), "{}").await);
            assert!(denied(&d, &format!("$JS.API.STREAM.INFO.KV_{}", vega_registry::BUCKET), "{}").await);
            let record = Pin {
                schema: 2,
                project: serde_json::from_value(json!(project)).unwrap(),
                seat: "agents".into(),
                lane: "codex".into(),
                tier: "budget".into(),
                model: None,
                at: 0,
                expires: Some(100),
            };
            let resolve = |v: &vega_registry::View, now| {
                pins::latest(v, project, "agents", "codex", "budget")
                    .and_then(|(h, p)| p.active(now).map(|m| (h, m.to_string())))
            };
            pins::access_with(
                &p,
                "proteus",
                record.clone(),
                Some(Some("test-model".into())),
                None,
                10,
            )
            .await
            .unwrap();
            let view = pins::access_with(&g, "ganymede", record.clone(), None, None, 10)
                .await
                .unwrap();
            assert_eq!(
                resolve(&view, 10),
                Some(("proteus".into(), "test-model".into()))
            );
            assert!(pins::latest(&view, "~/other/.git", "agents", "codex", "budget").is_none());
            assert!(pins::latest(&view, project, "agents", "codex", "flagship").is_none());
            // vegad must not delete independently managed pins on restart/reconcile.
            let kv = vega_registry::bucket(&p).await.unwrap();
            vega_registry::reconcile(
                &kv,
                "proteus",
                Default::default(),
                &Default::default(),
                std::slice::from_ref(&k),
            )
            .await
            .unwrap();
            assert!(vega_registry::get_one(&g, &k).await.unwrap().is_some());
            // An inbox-only host reads precisely its granted key, without stream info.
            let hosts = ["proteus".to_string()];
            let view = pins::access_with(&d, "puck", record.clone(), None, Some(&hosts), 10)
                .await
                .unwrap();
            assert_eq!(resolve(&view, 10).unwrap().1, "test-model");
            assert!(
                pins::access_with(&d, "puck", record.clone(), None, None, 10)
                    .await
                    .unwrap().entries.is_empty()
            );
            assert!(denied(&g, &format!("$KV.VEGA_REGISTRY.{k}"), "{}").await);
            // At the reset, owner prunes the payload but preserves a tombstone.
            let view = pins::access_with(&p, "proteus", record.clone(), None, None, 100)
                .await
                .unwrap();
            assert_eq!(resolve(&view, 100), None);
            let pruned = vega_registry::get_one(&p, &k).await.unwrap().unwrap();
            assert!(pruned["model"].is_null());
            assert!(pruned["at"].as_u64().unwrap() > 0);
            // A new set from another host wins; a clear on the first host wins next.
            let mut never = record.clone();
            never.expires = None;
            pins::access_with(
                &g,
                "ganymede",
                never.clone(),
                Some(Some("other-model".into())),
                None,
                101,
            )
            .await
            .unwrap();
            let view = pins::access_with(&p, "proteus", never, Some(None), None, 102)
                .await
                .unwrap();
            assert_eq!(resolve(&view, 102), None);
            assert_eq!(
                pins::latest(&view, project, "agents", "codex", "budget")
                    .unwrap()
                    .0,
                "proteus"
            );
            let view = pins::access_with(&g, "ganymede", record, None, None, 102)
                .await
                .unwrap();
            assert_eq!(resolve(&view, 102), None);
        });
}

/// Host ACLs permit TTL rollups only on their own keys, with no stream purge
/// right. Exercise both server TTL settings and the daemon's startup cleanup.
#[test]
fn registry_ttl_removal_and_owner_cleanup() {
    for ttl in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (admin_seed, admin) = user();
        let (seed, public) = user();
        let (other_seed, other_public) = user();
        let authz = auth::render(
            &[
                Entry {
                    host: "proteus".into(),
                    key: public,
                },
                Entry {
                    host: "other".into(),
                    key: other_public,
                },
            ],
            Some(&admin),
            &["registry".into()],
            &[],
            None,
            &[],
            &[],
            &[],
            None,
            &[],
            None,
        );
        let (_server, url) = start(dir.path(), &authz);
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
                let js = jetstream::new(a);
                let stream = js
                    .create_stream(jetstream::stream::Config {
                        name: "KV_VEGA_REGISTRY".into(),
                        subjects: vec!["$KV.VEGA_REGISTRY.>".into()],
                        max_messages_per_subject: 10,
                        allow_rollup: true,
                        allow_direct: true,
                        deny_delete: true,
                        allow_message_ttl: ttl,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let c = connect(&url, &seed, "_INBOX_proteus").await;
                let kv = jetstream::new(c.clone())
                    .get_key_value(vega_registry::BUCKET)
                    .await
                    .unwrap();
                let other = connect(&url, &other_seed, "_INBOX_other").await;
                let other_kv = jetstream::new(other)
                    .get_key_value(vega_registry::BUCKET)
                    .await
                    .unwrap();
                other_kv
                    .put("other.agent.dead", "old".into())
                    .await
                    .unwrap();
                other_kv.delete("other.agent.dead").await.unwrap();
                let foreign_revision = other_kv
                    .entry("other.agent.dead")
                    .await
                    .unwrap()
                    .unwrap()
                    .revision;
                // Every removal kind used by reconcile, with history to roll up.
                for key in [
                    "proteus.agent.gone",
                    "proteus.note.1",
                    "proteus.ask.a",
                    "proteus.wait.w",
                ] {
                    kv.put(key, "old".into()).await.unwrap();
                    kv.put(key, "new".into()).await.unwrap();
                    vega_registry::reconcile(
                        &kv,
                        "proteus",
                        Default::default(),
                        &Default::default(),
                        &[key.into()],
                    )
                    .await
                    .unwrap();
                    let entry = kv.entry(key).await.unwrap().unwrap();
                    assert_eq!(
                        entry.operation,
                        if ttl {
                            jetstream::kv::Operation::Purge
                        } else {
                            jetstream::kv::Operation::Delete
                        }
                    );
                    assert!(kv.get(key).await.unwrap().is_none());
                    let raw = jetstream::new(c.clone())
                        .get_stream("KV_VEGA_REGISTRY")
                        .await
                        .unwrap()
                        .direct_get_last_for_subject(format!("$KV.VEGA_REGISTRY.{key}"))
                        .await
                        .unwrap();
                    if ttl {
                        assert_eq!(raw.headers.get("Nats-TTL").unwrap().as_str(), "3600");
                        assert_eq!(raw.headers.get("Nats-Rollup").unwrap().as_str(), "sub");
                        assert_eq!(raw.headers.get("KV-Operation").unwrap().as_str(), "PURGE");
                    }
                    // Repeated note removal must not renew the tombstone.
                    vega_registry::remove(&kv, key).await.unwrap();
                    assert_eq!(
                        kv.entry(key).await.unwrap().unwrap().revision,
                        entry.revision
                    );
                }
                kv.put("proteus.agent.dead", "old".into()).await.unwrap();
                kv.delete("proteus.agent.dead").await.unwrap();
                kv.put("proteus.note.2", "live note".into()).await.unwrap();
                kv.put("proteus.janitor", "live summary".into())
                    .await
                    .unwrap();
                kv.put("proteus.agent.revived", "live again".into())
                    .await
                    .unwrap();
                // A foreign subject must never even be attempted (ACL would reject it).
                let mut keys = [
                    "proteus.agent.dead",
                    "proteus.note.2",
                    "proteus.janitor",
                    "proteus.agent.revived",
                    "other.agent.dead",
                ]
                .map(str::to_owned)
                .to_vec();
                if ttl {
                    // Larger than one batch. An immediate second run must not
                    // drain the remainder, even on a burst of waiting events.
                    for n in 0..33 {
                        let key = format!("proteus.agent.batch{n:02}");
                        kv.put(&key, "old".into()).await.unwrap();
                        kv.delete(&key).await.unwrap();
                        keys.push(key);
                    }
                }
                // Batches 3 s apart, not 15 s: long enough for the immediate second
                // run below to fall inside one, short enough to wait one out.
                let pace = Duration::from_secs(3);
                let mut cleanup = vega_registry::DeadSubjects::paced(pace);
                cleanup.run(&kv, "proteus", &keys).await.unwrap();
                let dead = kv.entry("proteus.agent.dead").await.unwrap().unwrap();
                assert_eq!(
                    dead.operation,
                    if ttl {
                        jetstream::kv::Operation::Purge
                    } else {
                        jetstream::kv::Operation::Delete
                    }
                );
                for key in &keys[1..4] {
                    assert!(
                        kv.get(key).await.unwrap().is_some(),
                        "live value removed: {key}"
                    );
                }
                cleanup.run(&kv, "proteus", &keys).await.unwrap();
                assert_eq!(
                    kv.entry("proteus.agent.dead")
                        .await
                        .unwrap()
                        .unwrap()
                        .revision,
                    dead.revision
                );
                assert_eq!(
                    other_kv
                        .entry("other.agent.dead")
                        .await
                        .unwrap()
                        .unwrap()
                        .revision,
                    foreign_revision
                );
                if ttl {
                    assert_eq!(
                        kv.entry("proteus.agent.batch32")
                            .await
                            .unwrap()
                            .unwrap()
                            .operation,
                        jetstream::kv::Operation::Delete
                    );
                    // This key appeared after the one-time snapshot.
                    kv.put("proteus.agent.late", "old".into()).await.unwrap();
                    kv.delete("proteus.agent.late").await.unwrap();
                    tokio::time::sleep(pace).await;
                    cleanup.run(&kv, "proteus", &keys).await.unwrap();
                    assert_eq!(
                        kv.entry("proteus.agent.batch32")
                            .await
                            .unwrap()
                            .unwrap()
                            .operation,
                        jetstream::kv::Operation::Purge
                    );
                    assert_eq!(
                        kv.entry("proteus.agent.late")
                            .await
                            .unwrap()
                            .unwrap()
                            .operation,
                        jetstream::kv::Operation::Delete
                    );
                    assert_eq!(
                        kv.entry("proteus.agent.dead")
                            .await
                            .unwrap()
                            .unwrap()
                            .revision,
                        dead.revision
                    );
                }
                // Own-subject restriction still enforced for the actual TTL headers.
                assert!(kv
                    .purge_with_ttl("other.agent.dead", Duration::from_secs(3600))
                    .await
                    .is_err());
                if ttl {
                    use futures_util::StreamExt;
                    let mut subjects = stream
                        .info_with_subjects("$KV.VEGA_REGISTRY.proteus.>")
                        .await
                        .unwrap();
                    while let Some(subject) = subjects.next().await {
                        let (name, count) = subject.unwrap();
                        if !name.ends_with(".beat") && !name.ends_with(".late") {
                            assert_eq!(count, 1, "{name} retained old revisions");
                        }
                    }
                }
            });
    }
}

/// An inbox-only host cannot mutate the shared registry, even using rollup
/// headers. Its one command grant delegates a validated, header-free write.
#[test]
fn commands_relay_status_without_registry_rights() {
    use futures_util::StreamExt;
    let dir = tempfile::tempdir().unwrap();
    let (admin_seed, admin) = user();
    let (reader_seed, reader) = user();
    let (puck_seed, puck) = user();
    let authz = auth::render(
        &[
            Entry {
                host: "proteus".into(),
                key: reader,
            },
            Entry {
                host: "puck".into(),
                key: puck,
            },
        ],
        Some(&admin),
        &["registry".into()],
        &["puck".into()],
        None,
        &["keychain", "badges"]
            .map(|kind| auth::parse_grant(&format!("puck=vega.cmd.proteus.{kind}.puck")).unwrap()),
        &[],
        &[("puck".into(), "proteus.theme".into())],
        None,
        &[],
        None,
    );
    let (_server, url) = start(dir.path(), &authz);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
            jetstream::new(a)
                .create_key_value(jetstream::kv::Config {
                    bucket: vega_registry::BUCKET.into(),
                    history: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            let r = connect(&url, &reader_seed, "_INBOX_proteus").await;
            let kv = vega_registry::bucket(&r).await.unwrap();
            let theme = json!({"mode":"dark"});
            kv.put("proteus.theme", theme.to_string().into())
                .await
                .unwrap();
            kv.put("proteus.beat", json!({"at":1}).to_string().into())
                .await
                .unwrap();
            let mut probe = PermissionProbe::connect(&url, &puck_seed, "_INBOX_puck").await;
            let p = probe.client.clone();
            let mut sub = r.subscribe("vega.cmd.proteus.>").await.unwrap();
            let server = r.clone();
            let worker = tokio::spawn(async move {
                while let Some(req) = sub.next().await {
                    crate::cmd::respond(&server, "proteus", &req).await;
                }
            });
            // flush() only writes socket bytes. A request on the same
            // connection as SUB is ordered after it at the broker, and its
            // answer proves both registration and the worker are ready
            // before puck sends on a different connection. No retry/sleep.
            let ready = r
                .request("vega.cmd.proteus.shell.proteus", "{}".into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&ready.payload).unwrap()["code"],
                "denied"
            );
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let badge_key = vega_registry::relayed_badges_key("puck");
            let badge = json!({
                "schema":2,"at":at,"rows":[{"schema":2,"project":"example.test/team/repo",
                "at":at,"notes":2,"decisions":1,"waiting":1,"waiting_panes":[
                    {"pane":"hc:t7","name":"Agent","title":"Ready?","attention":"asking"}
                ]}]
            });
            let cache = dir.path().join("badges");
            let filename = format!(
                "{}.json",
                vega_herdr::project::encode_component("example.test/team/repo")
            );
            std::fs::create_dir_all(cache.join("v2")).unwrap();
            std::fs::write(cache.join("v2").join(&filename), badge["rows"][0].to_string())
                .unwrap();
            use crate::badge_relay::Publisher;
            assert_eq!(
                Publisher::publish(&p, "puck", "puck", &cache).await.unwrap_err(),
                "invalid private control host"
            );
            assert_eq!(
                Publisher::publish(&r, "proteus", "proteus", &cache).await.unwrap_err(),
                "badge relay refused status"
            );
            Publisher::publish(&p, "proteus", "puck", &cache).await.unwrap();
            let relayed = vega_registry::get_one(&r, &badge_key).await.unwrap().unwrap();
            assert_eq!(relayed["rows"], badge["rows"]);
            probe.publish_denied(
                &format!("$KV.VEGA_REGISTRY.{badge_key}"),
                async_nats::HeaderMap::new(),
                &badge.to_string(),
            ).await;
            let badge_command = "vega.cmd.proteus.badges.puck";
            let mut headers = async_nats::HeaderMap::new();
            headers.insert("Nats-Rollup", "all");
            headers.insert("KV-Operation", "PURGE");
            let answer = p.request_with_headers(badge_command, headers, badge.to_string().into())
                .await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"], true);
            let badge_entry = kv.entry(&badge_key).await.unwrap().unwrap();
            assert_eq!(badge_entry.operation, jetstream::kv::Operation::Put);
            let stored = r.request(vega_registry::direct_get_subject(&badge_key), "".into()).await.unwrap();
            assert!(stored.headers.as_ref().unwrap().get("Nats-Rollup").is_none());
            for (field, value) in [
                ("checkout", json!("/wrong")),
                ("waiting_panes", json!([{"pane":"hc:proteus/t7","name":"Agent","title":"Ready?","attention":"asking"}])),
                ("project", json!("../".repeat(60))),
            ] {
                let mut invalid = badge.clone();
                invalid["rows"][0][field] = value;
                let answer = p.request(badge_command, invalid.to_string().into()).await.unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&answer.payload).unwrap()["code"], "denied");
            }
            assert_eq!(kv.entry(&badge_key).await.unwrap().unwrap().revision, badge_entry.revision);
            let view = vega_registry::read(&r, &kv).await.unwrap();
            assert!(view.keys.contains(&badge_key));
            assert!(!view.entries.contains_key(&badge_key), "badge payloads use the dedicated pull");
            let row_path = cache.join("remote/puck").join(filename);
            crate::badges::pull(&cache, &kv, &view, "proteus", at as i64).await.unwrap();
            let got: Value = serde_json::from_slice(&std::fs::read(&row_path).unwrap()).unwrap();
            assert_eq!(got, badge["rows"][0]);
            crate::badges::pull(&cache, &kv, &view, "proteus", at as i64 + 61).await.unwrap();
            assert!(!row_path.exists(), "the inbox-only sample expires without a beat");

            let key = "puck.status.keychain";
            let value = json!({"state":"locked","since":at,"at":at});
            let mut publisher = crate::keychain::Publisher::default();
            publisher
                .publish(&p, Ok("proteus"), "puck", value.clone())
                .await;
            assert_eq!(
                vega_registry::get_one(&r, key).await.unwrap(),
                Some(value.clone())
            );
            let seq = kv.entry(key).await.unwrap().unwrap().revision;
            publisher
                .publish(&p, Ok("proteus"), "puck", value.clone())
                .await;
            assert_eq!(kv.entry(key).await.unwrap().unwrap().revision, seq);
            let changed = json!({"state":"unlocked","since":at,"at":at});
            publisher
                .publish(&p, Ok("proteus"), "puck", changed.clone())
                .await;
            assert_eq!(
                vega_registry::get_one(&r, key).await.unwrap(),
                Some(changed)
            );
            kv.put("proteus.beat", json!({"at":1}).to_string().into())
                .await
                .unwrap();
            let view = vega_registry::read(&r, &kv).await.unwrap();
            assert!(view.entries.contains_key(key));
            assert!(!view.entries.contains_key("puck.beat"));
            // The actual relay ignores all request headers and reconstructs JSON.
            let mut headers = async_nats::HeaderMap::new();
            headers.insert("Nats-Rollup", "all");
            headers.insert("KV-Operation", "PURGE");
            headers.insert("Nats-TTL", "1");
            let subject = "vega.cmd.proteus.keychain.puck";
            let answer = p
                .request_with_headers(subject, headers, value.to_string().into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"],
                true
            );
            assert_eq!(
                vega_registry::get_one(&r, key).await.unwrap(),
                Some(value.clone())
            );
            assert_eq!(
                vega_registry::get_one(&r, "proteus.theme").await.unwrap(),
                Some(theme.clone())
            );
            assert_eq!(
                kv.entry(key).await.unwrap().unwrap().operation,
                jetstream::kv::Operation::Put
            );
            // Inspect stored headers directly instead of waiting for a
            // forwarded TTL to expire. This keeps header stripping covered
            // even when the permission probes complete in milliseconds.
            let stored = r
                .request(vega_registry::direct_get_subject(key), "".into())
                .await
                .unwrap();
            for header in ["Nats-Rollup", "KV-Operation", "Nats-TTL"] {
                assert!(
                    stored
                        .headers
                        .as_ref()
                        .and_then(|h| h.get(header))
                        .is_none(),
                    "forwarded {header}"
                );
            }
            // A hostile reply subject must not exploit allow_responses to
            // turn the acknowledgement into a write to an unrelated key.
            let revision = kv.entry(key).await.unwrap().unwrap().revision;
            p.publish_with_reply(
                subject,
                "$KV.VEGA_REGISTRY.proteus.beat",
                value.to_string().into(),
            )
            .await
            .unwrap();
            p.publish_with_reply(subject, "_INBOX_proteus.stolen", value.to_string().into())
                .await
                .unwrap();
            // Same-connection ordering makes this a barrier after both probes.
            let answer = p.request(subject, value.to_string().into()).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"],
                true
            );
            assert_eq!(kv.entry(key).await.unwrap().unwrap().revision, revision + 1);
            assert_eq!(
                vega_registry::get_one(&r, "proteus.beat").await.unwrap(),
                Some(json!({"at":1}))
            );
            // Bad fields, timestamps, states and sizes are rejected without writes.
            let revision = kv.entry(key).await.unwrap().unwrap().revision;
            for body in [
                json!({"state":"bad","since":at,"at":at}).to_string(),
                json!({"state":"locked","since":at,"at":at,"key":"proteus.beat"}).to_string(),
                json!({"state":"locked","since":at+1,"at":at}).to_string(),
                " ".repeat(257),
            ] {
                let answer = p.request(subject, body.into()).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&answer.payload).unwrap()["code"],
                    "denied"
                );
            }
            let private_sender = r
                .request(
                    "vega.cmd.proteus.keychain.proteus",
                    value.to_string().into(),
                )
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&private_sender.payload).unwrap()["code"],
                "denied"
            );
            let unknown_kind = r
                .request("vega.cmd.proteus.shell.proteus", "{}".into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&unknown_kind.payload).unwrap()["code"],
                "denied"
            );
            assert_eq!(kv.entry(key).await.unwrap().unwrap().revision, revision);
            for command in [
                "vega.cmd.proteus.shell.puck",
                "vega.cmd.ganymede.keychain.puck",
                "vega.cmd.proteus.keychain.proteus",
            ] {
                probe
                    .publish_denied(command, Default::default(), &value.to_string())
                    .await;
            }
            // Existing exact reads remain intact; no new reads or stream info.
            assert_eq!(
                vega_registry::get_one(&p, "proteus.theme").await.unwrap(),
                Some(theme.clone())
            );
            for k in [key, "proteus.beat"] {
                probe
                    .publish_denied(
                        &vega_registry::direct_get_subject(k),
                        Default::default(),
                        "",
                    )
                    .await;
            }
            for api in [
                "$JS.API.STREAM.INFO.KV_VEGA_REGISTRY",
                "$JS.API.DIRECT.GET.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.MSG.GET.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.MSG.DELETE.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.PURGE.KV_VEGA_REGISTRY",
                "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY",
                "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY.w.$KV.VEGA_REGISTRY.>",
            ] {
                probe.publish_denied(api, Default::default(), "{}").await;
            }
            // All mutation forms, including stream-wide rollup headers, are
            // denied even on the sender's own status subject.
            for key in [
                "puck.status.keychain",
                "puck.status.x",
                "puck.beat",
                "puck.agent.x",
                "puck.uac.v2.61",
                "proteus.status.keychain",
                "proteus.beat",
            ] {
                let subject = format!("$KV.VEGA_REGISTRY.{key}");
                probe
                    .publish_denied(&subject, Default::default(), "{}")
                    .await;
                for operation in ["DEL", "PURGE", "ROLLUP-ALL"] {
                    let mut headers = async_nats::HeaderMap::new();
                    if operation == "ROLLUP-ALL" {
                        headers.insert("Nats-Rollup", "all");
                    } else {
                        headers.insert("KV-Operation", operation);
                    }
                    if operation == "PURGE" {
                        headers.insert("Nats-Rollup", "sub");
                    }
                    probe.publish_denied(&subject, headers, "").await;
                }
            }
            // No plain watch subscription either.
            let _watch = p.subscribe("$KV.VEGA_REGISTRY.>").await.unwrap();
            probe.rejected("Subscription", "$KV.VEGA_REGISTRY.>").await;
            assert_eq!(
                vega_registry::get_one(&r, "proteus.theme").await.unwrap(),
                Some(theme)
            );
            assert_eq!(vega_registry::get_one(&r, key).await.unwrap(), Some(value));
            worker.abort();
        });
}

/// An inbox-only host cannot mutate the shared registry, even using rollup
/// headers. Its one command grant delegates a validated, header-free write.
#[test]
fn lanista_command_relays_host_pins_without_registry_rights() {
    use futures_util::StreamExt;
    let dir = tempfile::tempdir().unwrap();
    let (admin_seed, admin) = user();
    let (reader_seed, reader) = user();
    let (puck_seed, puck) = user();
    let authz = auth::render(
        &[
            Entry {
                host: "proteus".into(),
                key: reader,
            },
            Entry {
                host: "puck".into(),
                key: puck,
            },
        ],
        Some(&admin),
        &["registry".into()],
        &["puck".into()],
        None,
        &[auth::parse_grant("puck=vega.cmd.proteus.lanista.puck").unwrap()],
        &[],
        &[("puck".into(), "puck.lanista.host".into())],
        None,
        &[],
        None,
    );
    let (_server, url) = start(dir.path(), &authz);
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
            jetstream::new(a)
                .create_key_value(jetstream::kv::Config {
                    bucket: vega_registry::BUCKET.into(),
                    history: 1,
                    ..Default::default()
                })
                .await
                .unwrap();
            let r = connect(&url, &reader_seed, "_INBOX_proteus").await;
            let kv = vega_registry::bucket(&r).await.unwrap();
            let theme = json!({"mode":"dark"});
            kv.put("proteus.theme", theme.to_string().into())
                .await
                .unwrap();
            kv.put("proteus.beat", json!({"at":1}).to_string().into())
                .await
                .unwrap();
            let mut probe = PermissionProbe::connect(&url, &puck_seed, "_INBOX_puck").await;
            let p = probe.client.clone();
            let mut sub = r.subscribe("vega.cmd.proteus.>").await.unwrap();
            let server = r.clone();
            let worker = tokio::spawn(async move {
                while let Some(req) = sub.next().await {
                    crate::cmd::respond(&server, "proteus", &req).await;
                }
            });
            // flush() only writes socket bytes. A request on the same
            // connection as SUB is ordered after it at the broker, and its
            // answer proves both registration and the worker are ready
            // before puck sends on a different connection. No retry/sleep.
            let ready = r
                .request("vega.cmd.proteus.shell.proteus", "{}".into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&ready.payload).unwrap()["code"],
                "denied"
            );
            let key = "puck.lanista.host";
            let change = json!({"lane":"codex","tier":"budget","model":"gpt-6.1-sol","until":null});
            let value = json!({"schema":1,"seats":{"herdr-agents":{"codex":{"budget":{"model":"gpt-6.1-sol","until":null}}}}});
            let answer = p.request("vega.cmd.proteus.lanista.puck", change.to_string().into()).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"], true);
            assert_eq!(vega_registry::get_one(&p, key).await.unwrap(), Some(value.clone()));
            // Private CLI write path uses the exact derived foreign grant too.
            let c: vega_lanista::hosts::Change = serde_json::from_value(change.clone()).unwrap();
            vega_lanista::hosts::write(&r, "puck", &c).await.unwrap();
            vega_lanista::hosts::write(&r, "proteus", &c).await.unwrap();
            vega_lanista::hosts::write_default(&r, "proteus", "proteus", &c).await.unwrap();
            assert!(vega_lanista::hosts::write_default(&p, "puck", "proteus", &c).await.is_err());

            vega_registry::reconcile(&kv, "proteus", Default::default(), &Default::default(), &["proteus.lanista.host".into(), "proteus.lanista.default".into()]).await.unwrap();
            assert_eq!(vega_registry::get_one(&r, "proteus.lanista.host").await.unwrap(), Some(value.clone()));

            kv.put("proteus.beat", json!({"at":1}).to_string().into()).await.unwrap();
            let view = vega_registry::read(&r, &kv).await.unwrap();
            assert!(view.entries.contains_key(key));
            assert!(!view.entries.contains_key("puck.beat"));
            // The actual relay ignores all request headers and reconstructs JSON.
            let mut headers = async_nats::HeaderMap::new();
            headers.insert("Nats-Rollup", "all");
            headers.insert("KV-Operation", "PURGE");
            headers.insert("Nats-TTL", "1");
            let subject = "vega.cmd.proteus.lanista.puck";
            let answer = p
                .request_with_headers(subject, headers, change.to_string().into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"],
                true
            );
            assert_eq!(
                vega_registry::get_one(&r, key).await.unwrap(),
                Some(value.clone())
            );
            assert_eq!(
                vega_registry::get_one(&r, "proteus.theme").await.unwrap(),
                Some(theme.clone())
            );
            assert_eq!(
                kv.entry(key).await.unwrap().unwrap().operation,
                jetstream::kv::Operation::Put
            );
            // Inspect stored headers directly instead of waiting for a
            // forwarded TTL to expire. This keeps header stripping covered
            // even when the permission probes complete in milliseconds.
            let stored = r
                .request(vega_registry::direct_get_subject(key), "".into())
                .await
                .unwrap();
            for header in ["Nats-Rollup", "KV-Operation", "Nats-TTL"] {
                assert!(
                    stored
                        .headers
                        .as_ref()
                        .and_then(|h| h.get(header))
                        .is_none(),
                    "forwarded {header}"
                );
            }
            // A hostile reply subject must not exploit allow_responses to
            // turn the acknowledgement into a write to an unrelated key.
            let revision = kv.entry(key).await.unwrap().unwrap().revision;
            p.publish_with_reply(
                subject,
                "$KV.VEGA_REGISTRY.proteus.beat",
                change.to_string().into(),
            )
            .await
            .unwrap();
            p.publish_with_reply(subject, "_INBOX_proteus.stolen", change.to_string().into())
                .await
                .unwrap();
            // Same-connection ordering makes this a barrier after both probes.
            let answer = p.request(subject, change.to_string().into()).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"],
                true
            );
            assert_eq!(kv.entry(key).await.unwrap().unwrap().revision, revision + 1);
            assert_eq!(
                vega_registry::get_one(&r, "proteus.beat").await.unwrap(),
                Some(json!({"at":1}))
            );
            // Bad fields, timestamps, states and sizes are rejected without writes.
            let revision = kv.entry(key).await.unwrap().unwrap().revision;
            for body in [
                json!({"lane":"unknown","tier":"budget","model":"gpt-6.1-sol"}).to_string(),
                json!({"lane":"codex","tier":"budget","model":"evil"}).to_string(),
                json!({"lane":"codex","tier":"budget","model":"gpt-6.1-sol","host":"proteus"}).to_string(),
                json!({"lane":"codex","tier":"budget","model":"gpt-6.1-sol","key":"proteus.beat"}).to_string(),
                json!({"lane":"codex","tier":"budget","model":"gpt-6.1-sol","until":1}).to_string(),
                " ".repeat(4097),
            ] {
                let answer = p.request(subject, body.into()).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<Value>(&answer.payload).unwrap()["code"],
                    "denied"
                );
            }
            let private_sender = r
                .request(
                    "vega.cmd.proteus.lanista.proteus",
                    change.to_string().into(),
                )
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&private_sender.payload).unwrap()["code"],
                "denied"
            );
            let unknown_kind = r
                .request("vega.cmd.proteus.shell.proteus", "{}".into())
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&unknown_kind.payload).unwrap()["code"],
                "denied"
            );
            assert_eq!(kv.entry(key).await.unwrap().unwrap().revision, revision);
            for command in [
                "vega.cmd.proteus.shell.puck",
                "vega.cmd.ganymede.lanista.puck",
                "vega.cmd.proteus.lanista.proteus",
            ] {
                probe
                    .publish_denied(command, Default::default(), &value.to_string())
                    .await;
            }
            assert_eq!(vega_registry::get_one(&p, key).await.unwrap(), Some(value.clone()));
            for k in ["proteus.lanista.default", "proteus.lanista.host", "proteus.theme", "proteus.beat", "puck.lanista.v2.61.62.63.64"] {
                probe.publish_denied(&vega_registry::direct_get_subject(k), Default::default(), "").await;
            }
            for api in [
                "$JS.API.STREAM.INFO.KV_VEGA_REGISTRY",
                "$JS.API.DIRECT.GET.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.MSG.GET.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.MSG.DELETE.KV_VEGA_REGISTRY",
                "$JS.API.STREAM.PURGE.KV_VEGA_REGISTRY",
                "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY",
                "$JS.API.CONSUMER.CREATE.KV_VEGA_REGISTRY.w.$KV.VEGA_REGISTRY.>",
            ] {
                probe.publish_denied(api, Default::default(), "{}").await;
            }
            // All mutation forms, including stream-wide rollup headers, are
            // denied even on the sender's own status subject.
            for key in [
                "puck.lanista.host",
                "puck.status.x",
                "puck.beat",
                "puck.agent.x",
                "puck.uac.v2.61",
                "proteus.lanista.host",
                "proteus.beat",
            ] {
                let subject = format!("$KV.VEGA_REGISTRY.{key}");
                probe
                    .publish_denied(&subject, Default::default(), "{}")
                    .await;
                for operation in ["DEL", "PURGE", "ROLLUP-ALL"] {
                    let mut headers = async_nats::HeaderMap::new();
                    if operation == "ROLLUP-ALL" {
                        headers.insert("Nats-Rollup", "all");
                    } else {
                        headers.insert("KV-Operation", operation);
                    }
                    if operation == "PURGE" {
                        headers.insert("Nats-Rollup", "sub");
                    }
                    probe.publish_denied(&subject, headers, "").await;
                }
            }
            // No plain watch subscription either.
            let _watch = p.subscribe("$KV.VEGA_REGISTRY.>").await.unwrap();
            probe.rejected("Subscription", "$KV.VEGA_REGISTRY.>").await;
            assert_eq!(
                vega_registry::get_one(&r, "proteus.theme").await.unwrap(),
                Some(theme)
            );
            assert_eq!(vega_registry::get_one(&r, key).await.unwrap(), Some(value.clone()));
            assert_eq!(vega_registry::get_one(&r, "proteus.lanista.default").await.unwrap(), Some(value.clone()));
            let clear_default = vega_lanista::hosts::Change { model:None, clear:true, ..c.clone() };
            vega_lanista::hosts::write_default(&r, "proteus", "proteus", &clear_default).await.unwrap();
            let defaults = vega_lanista::hosts::Config::parse(vega_registry::get_one(&r, "proteus.lanista.default").await.unwrap().unwrap()).unwrap();
            assert!(defaults.active("herdr-agents","codex","budget",0).is_none());
            let other = json!({"lane":"pi","tier":"budget","model":"google/gemini-3.8-flash","until":null});
            let answer = p.request(subject, other.to_string().into()).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"], true);
            let clear = json!({"lane":"codex","tier":"budget","clear":true});
            let answer = p.request(subject, clear.to_string().into()).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&answer.payload).unwrap()["ok"], true);
            let config = vega_lanista::hosts::Config::parse(vega_registry::get_one(&p, key).await.unwrap().unwrap()).unwrap();
            assert!(config.active("herdr-agents", "codex", "budget", 0).is_none());
            assert!(config.active("herdr-agents", "pi", "budget", 0).is_some());
            worker.abort();
        });
}

/// Exercise the daemon response paths with an inbox-only caller's real grants.
#[test]
fn response_subjects_cannot_launder_permissions() {
    use futures_util::StreamExt;
    let dir = tempfile::tempdir().unwrap();
    let (admin_seed, admin) = user();
    let (receiver_seed, receiver) = user();
    let (corp_seed, corp) = user();
    let authz = auth::render(
        &[
            Entry {
                host: "proteus".into(),
                key: receiver,
            },
            Entry {
                host: "puck".into(),
                key: corp,
            },
        ],
        Some(&admin),
        &["registry".into()],
        &["puck".into()],
        None,
        &[auth::parse_grant("puck=vega.cmd.proteus.notify.puck").unwrap()],
        &["puck".into()],
        &[],
        None,
        &[],
        None,
    );
    let (_server, url) = start(dir.path(), &authz);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let a = connect(&url, &admin_seed, crate::ADMIN_INBOX).await;
        jetstream::new(a).create_key_value(jetstream::kv::Config {
            bucket: vega_registry::BUCKET.into(), ..Default::default()
        }).await.unwrap();
        let r = connect(&url, &receiver_seed, "_INBOX_proteus").await;
        let kv = vega_registry::bucket(&r).await.unwrap();
        kv.put("proteus.beat", "original".into()).await.unwrap();
        let p = connect(&url, &corp_seed, "_INBOX_puck").await;
        let mut foreign = r.subscribe("_INBOX_proteus.stolen").await.unwrap();
        let mut commands = r.subscribe("vega.cmd.proteus.>").await.unwrap();
        let mut quarantines = r.subscribe("vega.quarantine.proteus.>").await.unwrap();
        let server = r.clone();
        let worker = tokio::spawn(async move {
            loop {
                tokio::select! {
                    Some(req) = commands.next() => { crate::cmd::respond(&server, "proteus", &req).await; }
                    Some(req) = quarantines.next() => {
                        crate::respond_quarantined(&server, req, "proteus".into(), &jetstream::new(server.clone())).await;
                    }
                    else => break,
                }
            }
        });
        // Ordered registration barrier on the receiver's connection.
        r.request("vega.cmd.proteus.shell.proteus", "{}".into()).await.unwrap();
        for subject in ["vega.cmd.proteus.notify.puck", "vega.quarantine.proteus.invalid.puck"] {
            // Invalid payload/pane still produces the fixed denial response.
            p.publish_with_reply(subject, "_INBOX_proteus.stolen", "not-json".into()).await.unwrap();
            p.publish_with_reply(subject, "$KV.VEGA_REGISTRY.proteus.beat", "not-json".into()).await.unwrap();
            let normal = p.request(subject, "not-json".into()).await.unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&normal.payload).unwrap()["code"], "denied");
            assert_eq!(kv.get("proteus.beat").await.unwrap().unwrap().as_ref(), b"original");
            assert!(tokio::time::timeout(Duration::from_millis(100), foreign.next()).await.is_err());
            p.publish_with_reply(subject, "$JS.API.STREAM.DELETE.KV_VEGA_REGISTRY", "not-json".into()).await.unwrap();
            p.request(subject, "not-json".into()).await.unwrap();
            assert_eq!(kv.get("proteus.beat").await.unwrap().unwrap().as_ref(), b"original");
        }
        worker.abort();
    });
}
