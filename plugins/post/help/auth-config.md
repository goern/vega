--viewer U...: a read-only user for a UI such as NUI (seed generated where the UI runs; only the public key here).
It may list streams and read stream info, messages (STREAM.MSG.GET, DIRECT.GET) and consumer lists; it may not
publish, ack, fetch, create consumers, delete, purge, update or create. The UI connection must use inbox prefix
_INBOX_viewer and browse without consumers (NUI edge 46bef72 or later, not NUI v0.9.3).

--backup-user U... adds a dedicated orrery JetStream backup key. Use reply and snapshot
subscriptions with one token after _INBOX_orrery_nats_backup. For requests, use an exact
reply subscription per request, since a client's default reply multiplexer can use .>.
The grant covers stream discovery, snapshots and message gets for VEGA_HISTORY, the agreed
inbox archives, the registry and the catalog. Use a client that issues SNAPSHOT directly.
The nats stream backup command requires STREAM.INFO, which this grant excludes.
This grant is for preparation only.
The broker's snapshot delivery can bypass the client's publish ACLs.

The admin user may list consumers and read stream info of all hosts, and create streams only for --create hosts.
Keep --create empty in steady state: a create right on a missing stream lets the admin make it a mirror of
another host's stream that republishes all mail to the admin.

--retired-host <host> (repeatable): retain exactly the existing admin/viewer read subjects for a retired
host's VEGA_INBOX_<host> archive, without a host user/nkey or host grants. Remove its host=U... entry
(including from --file), --inbox-only and all its grants. A host cannot be both active and retired.
The admin keeps stream info and consumer list; the viewer keeps stream info/message get/direct get
and consumer list/names/info. Shared VEGA_HISTORY reads stay unchanged. Neither role gains fetch/ack,
consumer create or write rights. --create archive updates active inboxes only, never retired ones.
Retired inbox archives still reserve storage; include them in the broker's capacity planning.

Adding a host: config with --create <host>, reload, `vega post provision <host>`, config without --create, reload.

--quarantine <host> (inbox-only hosts only): may publish vega.quarantine.*.*.<host>, request/reply, no stream; the
target host's vegad notes it for the human unless a live receiver-local operator pair grant delivers peer inbox mail. Every other host serves
vega.quarantine.<self>.> for that.

--registry-read <host>=<key> (inbox-only hosts only; repeat): one last-by-subject direct get of that registry key
($JS.API.DIRECT.GET.KV_VEGA_REGISTRY.$KV.VEGA_REGISTRY.<key>); no stream info (it would list the keys), put,
delete or watch. With <control>.theme there, the host's vegad follows its control host's dark/light mode.

Keychain or badge status from an inbox-only host uses an exact command grant, e.g.
--cmd-grant puck=vega.cmd.proteus.keychain.puck or --cmd-grant puck=vega.cmd.proteus.badges.puck.
Only its private recipient (proteus) also gets publish on the matching registry key
($KV.VEGA_REGISTRY.puck.status.keychain or $KV.VEGA_REGISTRY.puck.status.badges)
to relay strictly validated display samples.
Puck gets no registry write, stream info, new read or watch right. Never grant an inbox-only host
any KV publish subject: Nats-Rollup: all can erase the entire shared bucket, even from one key.

The lanista catalog: every host (inbox-only ones too) may direct-get OBJ_VEGA_LANISTA, no consumer; --lanista-writer
<host> (the builder) may also put it. The bucket: --create lanista, then `vega post provision lanista`.

Examples:
  vega post auth-config proteus=UABC... ganymede=UDEF... --admin UXYZ...
  vega post auth-config --file hosts.txt --admin UXYZ... --create ganymede
  vega post auth-config --file hosts.txt --admin UXYZ... --inbox-only puck --quarantine puck \
      --registry-read puck=proteus.theme
  vega post auth-config --file hosts.txt --admin UXYZ... --viewer UVIEW... --retired-host deimos
  vega post auth-config --file hosts.txt --backup-user UBACKUP...
  (hosts.txt: active host=U... lines, # comments)

One-time registry TTL migration: `--create registry-ttl` grants the admin only
`STREAM.UPDATE.KV_VEGA_REGISTRY`. Run `vega post provision registry --ttl`, then
regenerate without this grant and reload even on failure. UPDATE can enable
republishing; the broker cannot enforce TTL-only changes. Never leave it enabled.

History: all hosts, including inbox-only hosts, may publish only vega.history.<self>.>.
The viewer can read VEGA_HISTORY via stream info/message get, never create consumers.
`--create history` temporarily permits creating VEGA_HISTORY (`provision history`).
`--create archive` temporarily permits updating listed inboxes (`provision <host> --archive`)
to no age expiry and 10 GiB. Remove both grants and reload immediately afterwards.
Reserve history's additional 10 GiB plus inboxes and other streams before provisioning.
