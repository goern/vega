# vegad: one daemon per machine for delivery, wake-ups and reconciliation

Status: design, 2026-10-08. Epic: vega-lhc. Supersedes the separate designs in vega-lhc.4 (idle
notify) and vega-lhc.12 (registry); both become parts of this daemon.

## Login keychain state (vega-oiwq, 2026-11-10)

`plugins/post/src/keychain.rs` starts one read-only worker on macOS, including while the broker
is unavailable. Every 60 seconds it executes `/usr/bin/security show-keychain-info` with
`$HOME/Library/Keychains/login.keychain-db` as a separate argument, without a shell. Exit 0 means
`unlocked`; exit 36 with stderr containing `User interaction is not allowed` means `locked`;
all other outcomes mean `unknown`. Only state transitions are logged, without command output.

The worker keeps `{state, since, at}` in `keychain-local.json` under vegad's state directory
(`$XDG_STATE_HOME/vega`, default `~/.local/state/vega`). `since` changes only when the state changes
and survives daemon restarts. The registry reconcile publishes that value as `<host>.status.keychain`,
like `<host>.theme`; non-macOS hosts never publish a keychain entry. The normal host registry ACL
covers it. Restricted inbox-only hosts do not reconcile or write the registry. Instead, vegad sends
`vega.cmd.<control>.keychain.<host>` on a state change and every 60 seconds, independently of theme
fetches. The destination is `control` in theme.toml (default proteus). Failures are logged once per
state transition while the local probe continues.

The private receiving vegad takes the sender from the broker-authenticated command subject and
accepts only inbox-only senders. Payloads must be JSON objects of at most 256 bytes, containing
exactly `{state, since, at}`: state is locked/unlocked/unknown, timestamps are positive integers,
`since <= at`, and `at` is at most 180 seconds old or 30 seconds in the future. Arrays, duplicate
fields and extra fields are rejected. A fresh JetStream publish/ack writes only the derived
`<sender>.status.keychain` key, without forwarding any caller headers. Replies must be inside the
sender's `_INBOX_<sender>.>` prefix; arbitrary reply subjects are rejected without publishing.
Rejections are logged by the command dispatcher, without payloads.
This reply-prefix check applies to every command kind and to quarantine, before handler
execution, registry writes, peer delivery or note storage. Missing or foreign reply subjects
receive no reply: even a denial response could launder the receiver's `allow_responses`
permission into another inbox, registry key or JetStream API. Supported clients already use
host-specific inbox prefixes; no rendered authorization change is needed.

After a successful reconcile vegad atomically writes `keychains.json` in the same directory:
`{at, local, rows: [{host, state, since, at}]}`. This is a small local projection of the registry
view, used by the app mod without per-host `hc exec` calls. Samples use their own `at` and do not
require a host beat (inbox-only hosts have none). Samples older than 180 seconds remain in the
projection as `unknown`; the app also ages out a snapshot
older than 180 seconds when vegad or the broker stops. Cache write errors do not fail reconciliation.

Only the UI offers unlock, in a dedicated hc terminal after the Slayer presses Enter. Neither
vegad nor an agent runs unlock. No SSH functional probe and no `vega machine unlock` command are
part of this design. See [herdr-app UI](herdr-app-ui.md#login-keychain-windows-vega-oiwq).

## Problem

Field reports from a UAC coordinator (spellkave, 2026-10-08) and our own evals:

- Fan-in has no primitive. Nine status asks gave nine separate wake-ups, interleaved with user turns,
  each carrying a 4-line footer.
- Two channels: local replies are pasted as prompts (`vega mux send`), remote replies go through
  NATS and a pointer (`vega post`). Two formats, and only post has a correlation id.
- A paste lands mid-turn. A child that finishes without replying is not noticed.
- Who spawned or coordinates whom is invisible across machines; closed panes leave stale records.

## Goal

The same delivery for every agent harness (Claude, Codex, pi, agy), with the fewest tokens:
at most one short pointer per agent turn, and one command to read everything.

Non-goals: a new transport (NATS on titan stays), a herdr fork, harness-specific plugins as the
main path.

## Shape

`vegad` is the existing `vega post relay` service, grown up. One per machine. herdr starts it, it
upgrades itself in place, and the herdr-app mod starts it locally and on connected hc machines (see Lifecycle).

On Silverblue the binaries are built in a toolbox (newer glibc) but herdr's startup hook runs on the
host, where they fail with `GLIBC_x not found`. `relay install` detects a toolbox
(`/run/.toolboxenv`, container name from `/run/.containerenv`) and writes the hook as
`/usr/bin/toolbox run -c <name> <vega-post> relay start`, so vegad runs in the container that built
it. HOME and the herdr socket are shared. No build toolchain change.

Verified (vega-mns.3, 2026-10-10, Fedora Silverblue, toolbox `code`): vegad survives the exit of
`toolbox run`. `relay start` spawns it with `setsid` (own session), stdin from `/dev/null` and output
to the log; `podman exec` does not kill the exec session's leftover processes. Running
`/usr/bin/toolbox run -c code <vega-post> relay start` from the host returned exit 0 after
"relay: started", and the vegad was still alive and answering `relay status` afterwards (own session,
reparented away from the `toolbox run` tree). No code change was needed.

```
            titan: NATS JetStream (mail streams, KV registry)
                 ▲                         ▲
   vega post ... │                         │ reconcile
                 │                         │
  agent ──cli──► vegad (per machine) ◄── herdr events.subscribe (status, pane closed)
    ▲                │
    └── one typed line: "[vega-post] 3 new. Run: vega post inbox"   (behind the input draft guard)
```

Jobs, all in one process:

1. **Deliver mail.** Every message, local or remote, is a post message with a correlation id.
2. **Deliver behind the draft guard.** vegad watches each agent's status. It types the pointer when
   the recipient is `idle`, `done` or `working`, and coalesces everything pending into one line.
   Parent and peer mail both queue while the agent works (vega-0h4c.52); a non-empty input box
   holds the pointer. `--now` is for urgent messages ("stop"). Claude and Codex queue typed input
   as a follow-up, so steering reaches an agent during a long turn. Never while
   `blocked` (a dialog: a stray Enter can approve; herdr also rejects it) or `unknown`, and the
   draft guard stays in front. Exception (vega-lhc.257): a pane the backend lists without a
   status for 5 min (hc lost or never had the agent's status) gets the pointer when its input box
   reads as empty; no input box or any text in it keeps the pointer waiting. Such a pointer stands for the rest of that turn: no second line
   until the inbox is read or a new turn starts. Lost pointers (vega-lhc.73): a turn that ends on
   a provider abort (below) may drop input typed into it (pi does), so the abort clears the
   pointer and unread mail is pending again. After an exhausted quota vegad types no pointer for
   5 minutes (`STALE`), unless the agent works again first (resumed, or another model) or the mail
   is `--now`; then one pointer probes, and a further abort holds again. After an overload or rate
   limit the pointer backs off (vega-lhc.208, `delivery::BACKOFF`): it retries after 2, 5 and
   15 minutes, and a fourth abort in a row holds it until new input; retyping at once only met the
   next 429 (a Codex pane got a pointer every 5 s). New input resets the count: a turn vegad's
   pointer did not start (the human typed, `vega mux send`), a read inbox, or a turn that ends
   without an abort. A working agent lifts any hold; `--now` mail goes through. Safety net: mail
   whose last pointer was typed 5 minutes ago and is still unread gets one more pointer when the
   agent is `idle` or `done` and no hold stands, at most once per 5 minutes; the log marks it
   `again`. It also catches aborts vegad does not detect (a child that reported earlier).

   A live subscription can announce mail before its durable unread count reflects it.
   For 10 seconds after arrival, a zero count keeps the pane pending. A positive
   count resumes normal delivery immediately. The relay logs the first wait for a
   count or an outstanding pointer per arrival, including the count and ack floor.

   **Draft guard (vega-lhc.194).** Before each pointer (also urgent and parent mail) vegad reads the
   pane's screen (`delivery::draft`): a pointer never joins text the user is typing. It knows three
   input boxes: Claude Code (`❯` between two rules), Codex (`›` above its status line) and pi (the
   box between the last two rules, no glyph); a bare glyph (a shell prompt) is no box. A draft holds the pointer; one unchanged for 5 minutes is
   stashed, cleared, the pointer typed and the draft typed back (a draft it cannot type back, such as
   a paste placeholder, a Codex draft or a multi-line pi draft, keeps holding and notifies the user
   once). A screen with no known box (another harness, a full-screen view) is never read as empty:
   the pointer waits until the screen has not changed for 20 s (the user is not typing); one that
   keeps changing for 5 minutes notifies the user once and keeps holding. Residual risk: a draft
   left untouched for 20 s in an unknown harness is joined. Not guarded, by design: `vega mux send
   --now` and its fallbacks (no relay, local mode, broker away) paste directly with `herdr agent
   prompt`.
   hc terminals (vega-0h4c.47, until cores carry herdr-core 3ba03e6; `HC_DRAFT_HOLD` in
   `plugins/post/src/main.rs`) get a lighter guard: the screen comes from `terminal.read` (local
   `tN` or `machine/tN`), a draft holds while its input region changes (Codex: from the prompt
   to the first status line; Claude and pi: within the input rules) and goes after 60 s unchanged
   (`HC_DRAFT_QUIET`), an empty box at once; no stash or restore, as `hc send` submits. `hc read` is
   plain text: known Codex placeholder hints count as empty (the sourced list is
   `CODEX_PLACEHOLDERS` in `delivery.rs`); a Claude suggestion costs one 60 s wait. Transcript and
   footer activity never extend the hold. Parent and peer mail can arrive while Codex works, and the
   relay logs once per hold instead of every draft check. Unlike the rules above, an hc screen with
   no known input box, or one that cannot be read, releases the pointer at once (the 20 s quiet rule
   does not apply), and an unreadable draft sends no notification after 5 minutes (the hold ends
   after 60 s). See hc-migration.md.
3. **Gather.** `vega post ask <targets...> --fields task,branch,bead,blockers` sends one question
   with a correlation id. vegad wakes the asker once: when all answered, or at the deadline.
   `vega post inbox --re <id>` returns one table.
4. **Notice silence.** A child whose status turns `idle`/`done` without having sent anything to its
   parent since its last prompt: one notice to the parent per idle episode.
5. **Reconcile.** Local records (tasks, parents, bead at spawn) are the truth for this machine's
   panes; vegad mirrors them to a NATS KV bucket and removes records of closed panes. `vega uac`
   reads the KV view, or the local view with an explicit "broker unreachable" line.
6. **Show the human.** Mail counts as herdr sidebar tokens; zero agent tokens.

## Message model

- `vega mux send` becomes post plus vegad delivery. The direct paste stays as `--now` and as the
  fallback when vegad is not running.
- The footer shrinks to one line in the inbox listing, not per message: the reply command appears
  once per batch.
- Replies can carry fields (`--field task=... --field blockers=...`) so the asker gets a table, not
  prose to re-parse.
- `adopt`: when a coordinator asks a session it did not spawn and takes it over, it records itself as
  parent. A second coordinator then sees the conflict in `vega uac`.

## herdr integration

What herdr 0.9.3 offers and what we use:

| herdr feature | Use |
|---|---|
| `events.subscribe` (socket, NDJSON stream) | Yes: `pane.agent_status_changed`, `pane.closed`, `pane.exited`, `pane.created`. One stream per vegad. On `events_lost`, resubscribe and resync with `session.snapshot`. |
| `pane.report_metadata` (`tokens`, `ttl_ms`, `source`) | Yes: a mail-count token per agent pane for the sidebar. Needs a sidebar row template that shows the token; verify. |
| `notification.show` | Yes, through `vega_herdr::notes::notify`: the toast plus a note for the inbox list (Notifications). Draft and lost-draft notices today. |
| `agent.prompt` / `pane.send_text` | Yes, the one way to reach the agent: the pointer line. |
| plugin `[[startup]]` | Yes: `relay start` starts vegad detached if it does not run, then exits. The hook stays one-shot; vegad is not its child (see Lifecycle). |
| plugin `[[events]] on = ...` | No: it spawns a process per event; the stream in vegad is cheaper and keeps state. |
| plugin `[[actions]]` / `[[panes]]` | Later: an inbox popup for the human. |

Decision to revisit: we stayed on the herdr CLI because spellkave's own socket client broke on
protocol drift. `events.subscribe` and `pane.report_metadata` have no CLI. vegad therefore needs a
small socket client. Keep it minimal (these two methods plus `session.snapshot`), check
`schema_version` from `herdr api schema` at start, and fall back to polling `herdr agent list` when
the schema is unknown.

Daemon herdr subprocesses have a five-second deadline (including pipe draining),
with their process group killed on timeout and a diagnostic logged. Direct socket
connects, writes and complete JSON replies also have five-second deadlines;
receiving part of a reply does not extend its deadline. The event subscription
resnapshots after 30 seconds without a complete event, so an idle or stalled
subscription cannot leave agent status stale indefinitely. Failed snapshots or
subscription handshakes enter the existing polling fallback. Pointer checks log
before reading the draft, and failures keep mail pending for a later attempt.
Shared caches and deduplicated diagnostics release their locks before I/O.
The socket client uses socket2 for a portable connect deadline on Unix sockets.

## Lifecycle (vega-lhc.54)

vegad needs starting, not supervising. herdr and the real-home herdr-app can start it;
it upgrades itself in place. No login job starts it (amendment vega-0h4c.42; the LaunchAgent and
systemd unit of vega-0h4c.25 are gone, and a corp Mac without GUI login could not load one). The
app host owns startup, like the hc core: the herdr-app vega mod runs `vega-post relay start`
locally (real default homes only) and, through `hc exec --on <machine>`, on every connected hc
machine: at start, when a machine turns connected, then every five minutes. The Unix starter checks
for `$HOME/.local/bin/vega-post` before executing it through `sh -c`, so that host's `vegad.env` pin
(for example `VEGA_POST_HOST=io` on WSL `io-wsl`) applies: `relay start` loads `vegad.env` before
it takes the lock. A failed start retries after one minute; the status line shows
`hc <machine> vegad start failed` after three failures in a row, and nothing blocks the UI.
On native Windows, Git sh identifies its platform via `uname -s`. This signal or hc's
explicit missing-sh error selects direct `vega-post.exe relay start` through the desktop core.
A missing Unix installation (preflight marker and exit 77) or missing native executable
logs `not provisioned` once per episode and retries after five minutes or reconnection.
Other launch errors count towards the failure threshold.
The lock arbitrates simultaneous starts. `relay stop` on a machine holds at most five minutes
while the app host runs; on the app host itself it holds until the next app start, herdr hook or explicit relay start.

`relay install` pins `vegad.env`, links the herdr TUI hook and starts vegad. It writes no login
job and removes `vega.vegad-start.plist` / `vega-vegad-start.service` left by an earlier install
(`relay uninstall` removes them too). `relay status` shows `login_service` only while such an old
job exists; `vega config infra` reports it as the `vegad-start` problem row.

A host with no app (no herdr-app, no TUI) and no hc machine link has no starter: run
`vega post relay start` by hand. Live check after landing: no login job on proteus, ganymede and
io; puck gets `relay install` and its vegad starts from the app host.

**What herdr does with a plugin's children** (herdr 0.9.3 source and a live probe, 2026-10-10):
startup hooks, actions and event hooks are plain child processes of the server (no process group,
no setsid). herdr kills none of their descendants: not when the hook exits, not on server stop,
not on live handoff, not on plugin update. The "cleanup" in herdr's plugin docs reclaims the files
of old GitHub-managed installations; vegad runs `~/.local/bin/vega-post`, outside any plugin root,
and vega.vegad is a linked plugin. One trap: herdr reads a command's stdout/stderr to EOF, so a
descendant that keeps the pipes keeps the hook "running" and holds one of 32 command slots. A
plugin pane is no host either: a PTY, closed by the user, gone after a server restart.

**Who starts it**

- herdr-app (primary, vega-0h4c.42): the `vega` mod runs `vega-post relay start` on its own host
  at app start, and through `hc exec` on every connected hc machine (at start, when a machine
  connects, then every five minutes; that host's `vegad.env` pin applies). Only in the default
  real home: `HERDR_APP_HOME`, `XDG_CONFIG_HOME`, `XDG_STATE_HOME` must be unset or resolve to
  `~/.config/herdr-app`, `~/.config`, `~/.local/state`. Scratch apps never start it; their owner
  must stop any app/core explicitly started for a probe. There is no login job.
- herdr: plugin `vega.vegad` (written and linked by `relay install`) runs `vega-post relay start`
  as its `[[startup]]` hook, at every server start and again on every live handoff.
- By hand: `vega post relay start`.
- Not as a side effect of other commands: a `vega post send` that starts a daemon hides where it
  runs and with which env. `vega mux send` already falls back to a direct paste.

`relay start` is idempotent: if the lock is held it prints the pid. Otherwise it spawns
`vega-post relay` in a new session (setsid), stdin from /dev/null, stdout and stderr appended to
`$XDG_STATE_HOME/vega/post-relay-<host>.log` (moved to `.log.1` above 10 MB at start), and waits
up to 3 s for the lock. Env: the starter's, minus pane variables (`HERDR_PANE_ID`, ...) and the
agent shims on PATH, plus the broker, socket and Dolt values from `vegad.env`
(`$XDG_STATE_HOME/vega/vegad.env`: `VEGA_NATS_URL`, `VEGA_NATS_NKEY`, `HERDR_SOCKET_PATH`,
`DOLT_REMOTE_USER` as `relay install` found them, the values the unit used to pin).
The child always receives `VEGA_POST_HOST` set to the starter's resolved host: a non-empty
process override, then the pinned file value, then the short hostname, normalized as in
[host precedence](../concepts.md). This keeps the starter and child's lock and log names aligned.
The pinned socket keeps a named herdr session from binding vegad to itself.

**One instance**: the existing lock (`post-relay-<host>.lock`). Two racing starts each spawn; the
loser fails on the lock and exits.

**When herdr exits, vegad keeps running.** Following herdr would restart vegad on every live
handoff (the old server exits each herdr update) and drop its delivery state each time. Mail,
commands and the registry do not need herdr; agent status falls back to `herdr agent list` polling
(one log line per outage, not per poll) and retries the stream, so vegad picks up the next server
by itself. After a reboot the herdr-app mod or the herdr hook starts vegad; until then mail waits in
JetStream. The start rescans it.

**Upgrade in place.** vegad records the identity of its executable (device, inode, size, mtime of
`current_exe`) at start and checks it every tick (1 s). When the file changed and is the same on
two ticks in a row (the install finished), and no draft is stashed and no command is in flight,
vegad:

1. writes `post-relay-<host>.handoff.json` (its pid, the time, the delivery state: pending,
   urgent and parent mail, pointer floors, arrival times, pending bounces with sender history,
   already notified senders and close timestamps; the supervision state: last status,
   busy, silent suspects);
2. clears close-on-exec on the lock's fd and names it in `VEGA_RELAY_LOCK_FD`;
3. execs the same path with the same arguments.

The flock belongs to the open file description, which exec keeps: the new image adopts the fd and
never lets go of the lock, so no second vegad can slip in. The pid stays, so the lock file and a
still-installed unit see the same process. The new image reads the handoff only if the pid is its
own and it is younger than 60 s, then deletes it. Connections (NATS, herdr) are made fresh, with a
mail rescan as at any start. Agent statuses come back with the first snapshot; the wake memory is
already on disk. If exec fails (a broken binary), vegad logs it and keeps running the old image
until the file changes again; a binary that execs but then crashes leaves no vegad, which `vega post relay status`
shows as stopped (`vega post relay start` starts it). `cargo install` replaces by rename (new inode); an in-place copy
changes size or mtime. On macOS the first launch of a new file takes a few seconds (seen: 5 s).

**Migration.** `relay install` (the user runs it once per host): stops and removes the launchd
plist / systemd supervising unit if present, writes `vegad.env`, writes and links
plugin vega.vegad when herdr is installed, starts vegad and removes an old login
job. herdr is optional. `relay uninstall`: removes any old login job, stops vegad,
unlinks the plugin, and removes any leftover old supervising unit. Until a host
is migrated, `relay start` with no relay running kickstarts its old unit as before. A relay from
before self-exec does not upgrade itself: `relay status` shows it `stale` until `relay install`.

**Install fallback (vega-lhc.122).** The exec waits for a quiet point (no stashed draft, no command
handler running); on proteus one never came and vegad ran a replaced binary for a day. So
`scripts/install-cli.sh` ends with `scripts/vegad-refresh.sh`: while `relay status` says `stale`
it waits up to 15 s for the self-exec, then runs `relay stop` and `relay start` (the in-memory
state the handoff carries is lost; mail is rescanned at start). A vegad that is not running stays
stopped, except under `vega deploy apply` (below). `mise run install-cli`, `vega upgrade` and
`vega deploy apply` all run it.

**Deploy.** `vega deploy apply <machine>|--all [--from-branch <branch>]` deploys a pushed branch,
defaulting to `main`: fetch, check out the local branch (create it from the fetched commit if missing),
then fast-forward only; a fresh host clones that branch. Divergence fails before install. The target
stays on the selected branch; omit `--from-branch` on the next deploy to return to `main`.
A host whose checkout sits on a feature branch makes gitsync skip main's fast-forward if no other
checkout has main checked out ([git-sync.md](git-sync.md)). Deploy status always compares with pushed
`main`. After install, the deploying host's local config overrides replace the target's and
`vega config apply` runs; config failures never fail the deploy.

`vega deploy apply` restarts no running vegad itself: it re-execs into the new binary,
or install-cli's fallback restarts it. A stopped vegad is started once (`relay start`, with
`~/.local/bin` on PATH; vega-lhc.142): a dead vegad blanks herdr tokens and stops mail. It reports
`relay=current|stale|stopped`, waiting up to 10 s for `current`.

## Fallback

The tailnet is almost always up, but the design must not depend on it:

- Broker unreachable: vegad keeps a local queue and delivers local mail itself; remote mail waits.
  Every view says "broker unreachable" instead of showing a partial picture as whole.
- vegad not running: `vega mux send` pastes directly (today's behavior) and says so.
- No broker at start: local mode (below), once this host's identity migration
  completed. Before that, vegad stays alive in identity quiesce, with project
  workers/publication off and the cutover error in its log/status. It retries
  every five seconds and retains self-exec; a missing approved plan or rollback
  intent is also quiesced rather than a service crash loop.

## Local mode (vega-lhc.118)

For a host with a completed identity migration, an occasional user outside the estate has no broker, and a vegad that exits at once would also drop the jobs
that need only herdr, among them the upgrade proposal (upgrade.md). So when the connect at start fails with
`broker_unreachable` (none configured, or the configured one down), vegad
stays up in local mode (`local()` in plugins/post/src/main.rs):

An unmigrated or failed-cutover host instead remains alive in identity quiesce
before this local loop or any project worker starts. It reports each changed
error once and retries without workers; self-exec is available. A completed
online rejoin that detects mixed versions or reappeared legacy keys uses the
same quiesce. Once repaired, it automatically continues startup. While quiesced, each retry still
labels this herdr's panes from herdr's layout alone (`report_quiesced`): `$host`, `$kind`, `$project`
(the workspace label) and `$label` (tab label, else the kind), so the host's agent rows are not blank in
the Slayer's sidebar (vega-lhc.200). UAC badges, sentinel names, `$git` and workspace tokens need the
identity and stay off.

- On: herdr status events, sidebar metadata, attention and parent wakes for local panes, parks, the upgrade
  check, git sync, theme follow, the self-exec upgrade (the handoff also carries undelivered tool mail).
- Off: the mail relay (pointers, `vega post`), the registry, commands, quarantine; beads sync and the CI poller
  (both deliver by mail) when vegad started without a broker. Started by an earlier broker loop, those two
  keep running through an outage and their mail is typed locally (Broker outage, below). `relay status` says so once: `broker: local (no broker configured: …)` or `local
  (broker <url> unreachable)`, then `off: <jobs>`. The state is `post-relay-<host>.broker` (`connected` or
  `local (…)`); `vega_herdr::state::relay_local` reads it, so `vega mux send` pastes at once instead of
  trying the broker first, and `vega bd` / `vega ci watch` say their job is off.
- Local delivery: tool mail for a pane on this host (today only the upgrade proposal) is typed as one line,
  `[<tool>] <text>` with the lines joined by ` | ` (a multi-line paste can stay staged in Claude's input),
  when the agent is `idle`/`done`, behind the draft guard. A closed pane drops its mail.
- A probe connects off the loop, bounded by 60 s, with backoff: after 2 s, then doubling up to every 60 s.
  Once a broker answers, vegad switches to the broker loop and hands it the delivery and supervision state
  plus undelivered tool mail (published as mail then, or delivered locally on inbox-only hosts).
- A configured broker that is unreachable is noted for the human (below).
- `--once` still needs a broker.

### Slow broker acknowledgements (vega-0h4c.65)

Titan's HDD can pause the broker for 2–11 s; that delay is accepted. Shared post connection and
request setup, JetStream contexts (including registry bucket/stream lookup), inbox fetch/show,
and both archive stall waits use `vega_registry::BROKER_WAIT` (60 s). `cmd` defaults to 60 s;
an explicit `--timeout` still controls its answer deadline. Inbox fetches use NATS `no_wait`
without a server expiry and a 60 s client bound, so a partial batch returns promptly too.

`send` and `done` keep the same headers and `Nats-Msg-Id` through retries. Publication has a
60 s total budget, including queueing, ack waits and 250 ms retry delays; each attempt gets at
most 20 s, leaving room to retry an ack that was lost after storage. Ack timeouts, broken reply
pipes and transient broker errors retry with one stderr line per retry. Missing streams,
message-size errors and sequence/id precondition failures retain their immediate error contract.
JetStream's default two-minute deduplication window covers the whole publication budget. The
connect retry window and each setup/read operation have their own 60 s limit; this is not a
60 s deadline for the entire multi-step command. Background history spooling still bounds each
publish to 5 s and retains failed receipts for a later round; it does not decide broker health.

Vegad uses the same 60 s call limit and disconnected grace. Ten-second connection pings remain,
so a dead TCP peer is noticed in about 30 s, followed by a bounded grace period before local
mode. This tolerates a 10 s pause without an outage note or repeated reconnect setup, while a
sustained outage still switches to local mode within roughly 1–2 minutes after disconnect is
observed. Registry rounds retain their 30 s outer limit and background catalog rounds their
120 s bound. The longer broker wait can delay one broker loop step; it cannot hang it forever.

Tests discard the first publish ack after storing mail in a local JetStream, then verify the
retry returns sequence 1 with the duplicate flag and exactly one stored message. Another case
delays an ack for 6 s (past the old default). The outage integration test stops its own broker
process for 11 s, verifies a waiting archive read succeeds and the relay stays connected, then
checks genuine outage detection and recovery as before.

### Broker outage (vega-lhc.205)

On 2026-10-25 the broker went down and every vegad hung silently for hours: alive, 0 % CPU, no sidebar
labels, no badges. Cause: async-nats bounds a request's answer, not its queueing. While it reconnects it
stops reading its command channel (2048 slots); each timed-out count stayed queued there, and once the
channel was full the next broker call waited forever, taking the single-threaded loop with it. So:

- Every broker call in the broker loop is bounded (`outage::CALL`, 60 s; a registry round 30 s): setup,
  the rescan, each pane's count, bounces, tool mail, command and quarantine replies. The catalog thread's
  rounds are bounded too (120 s).
- While the client is not `Connected`, the loop makes no broker call: counts, registry, bounces and tool
  mail wait (mail candidates stay pending). The herdr-side work (sidebar metadata, badges, attention,
  wakes, herdr events, the upgrade check, theme) runs on.
- A broker away for `outage::LOST_AFTER` (60 s) ends the broker loop. The clock starts when the loop
  next sees the client disconnected. A registry round or bounce in flight is cut short within 0.5 s of
  the disconnect (`while_up`) and the count loop stops at the next pane; any other call in flight (one
  count, a tool mail, a setup step) ends within `outage::CALL` (60 s). So the switch comes 60 s after the
  disconnect at best and about 120 s at worst. vegad logs once
  `broker: lost (<url> unreachable for 60 s); switching to local mode` and runs local mode with its
  state. A broker lost during setup (stream or subscription right after the connect) goes the same way.
  Only a completed setup ends the outage: it writes `connected`, clears the note and resets the probe
  backoff, so a broker that accepts connections but fails the setup keeps the one note and is probed
  ever more rarely.
- The human sees it: `relay status` says `broker: local (broker <url> unreachable)`, and a herdr toast
  plus a host note (`kind: broker`, counted on the vega UAC's badge) say mail, registry and commands are
  off. One note per outage, also across a vegad restart; it resolves when vegad connects again
  (`broker: outage note cleared` in the log).
- Bounces wait: a pane that closes with unread mail while the broker is away (or whose bounce times
  out, or whose herdr does not answer) keeps its bounce through local mode and upgrade execs, and the broker loop retries
  it every 30 s once the broker is back. A pane herdr lists again is not bounced. The reconnect's mail
  rescan only marks known panes pending; it adds no sender-less arrival that would trim the real sender
  off the bounce. Each sender is told once: the bounce remembers whom it told, and its `Nats-Msg-Id` (pane, close
  time, sender host, pane and agent) is stable, so the broker drops a retry whose ack was lost but never
  another sender's bounce or a later close of the same pane id.
- Recovery: the probe's backoff (above), then `broker: reachable, leaving local mode`, a fresh
  connection and a mail rescan. The CI poller and beads sync, once started by a broker loop, keep running
  through local mode; their mail is typed locally there.
- The relay's connection pings every 10 s (default 60 s), so a broker host that vanishes without closing
  the TCP connection is noticed within about 30 s.
- Test: `plugins/post/tests/broker_outage.rs` kills a local nats-server mid-run and starts it again. Each
  wait covers the full probe backoff, because a phase can meet any step; the sidebar renewal takes 60 s of
  local mode, so a run takes about 135 s.

`vega onboard` therefore recommends `vega post relay install` on every host.

## Security

- Each host writes only its own KV keys and its own sender subjects (as today for mail).
- puck is inbox-only (user decision). Cross-host replies use quarantine (Slayer decision
  2026-10-12, vega-lhc.83); same-host messages use local herdr delivery (vega-lhc.248).

### JetStream backup grant

`vega post auth-config --backup-user U...` renders an opt-in grant for orrery
using a dedicated user public key. The subscription grant is
`_INBOX_orrery_nats_backup.*`. The client uses explicit reply and snapshot
subjects with one token after the prefix. A client that multiplexes request
replies with a `.>` subscription needs exact per-request reply subscriptions
to use this grant. It can publish `$JS.API.STREAM.NAMES` for
discovery and the following subjects for each approved stream.

- `$JS.API.STREAM.SNAPSHOT.<stream>`
- `$JS.SNAPSHOT.ACK.<stream>.*.*.*`
- `$JS.API.STREAM.MSG.GET.<stream>`

The approved streams are `VEGA_HISTORY`, `KV_VEGA_REGISTRY`,
`OBJ_VEGA_LANISTA` and the `VEGA_INBOX_<host>` archives of proteus,
ganymede, io-win, io, deimos, puck and rhea. Changes to the configured host
accounts do not extend this list. The allowlist excludes direct publication to
`vega.*` and `$KV.*` subjects, stream info, consumer APIs and dynamic responses.
Use a client that issues the snapshot API request directly. The
`nats stream backup` command requires `STREAM.INFO`.

The grant is for configuration preparation only. NATS 2.14.7 publishes snapshot
chunks to the client-supplied delivery subject outside the client's publish ACLs,
which can expose archive data or cause indirect publication. Activation is a
separate Slayer decision in the orrery backup plan.

### Quarantine (inbox-only replies)

An inbox-only host may message its own agents through herdr. Cross-host replies require an
operator pair grant to reach an agent; otherwise they become human notices:

- Broker: `auth-config --inbox-only puck --quarantine puck` lets puck publish only
  `vega.quarantine.*.*.puck` (still no `vega.inbox.*`); every other host may subscribe
  `vega.quarantine.<self>.>` and answers through its existing `allow_responses`. No stream, no
  provisioning.
- Local send (vega-lhc.248): on a host in the inbox-only list (`VEGA_POST_INBOX_ONLY`, else
  `$XDG_CONFIG_HOME/vega/inbox-only`, else `puck`), same-host `vega post send` and `done`
  deliver direct herdr prompts with local reply tokens and parent/child supervision. No broker
  access, pair grant or inbox archive is involved. `--uac` resolves open local v2 UAC claims,
  including IDs, aliases and `.`; remote UAC enumeration and `--uber` remain unavailable.
  `vega mux` lists local agents. `--now` also uses this direct local path.
- Relay tool mail: hygiene, CI, beads sync and upstream upgrade proposals use `deliver_local`
  even while connected to the broker. They never publish to this host's inbox: the body is typed
  as one line (capped at 1200 characters) when the pane is free, behind local mode's draft guard. Failed
  delivery waits for another pass; `bad_pane` is dropped. Pending mail survives broker/local
  transitions and self-exec. Uber asks and digest generation are skipped without registry rights.
- Cross-host send: `vega post send --host <other-host> <pane>` and cross-host `done` make a core NATS
  request to `vega.quarantine.<to>.<pane>.<self>` (at most 4 KiB). The target's vegad writes a note
  (kind `quarantine`, title `puck (quarantine) to <pane>: ...`, toast plus `vega post notes` and the
  inbox) and answers `stored`. Without a live pair grant it never enters delivery or an ask's
  fan-in. No vegad there: `no_responder`, nothing stored. `ask` from such a host is refused.
- Operator pair grant (vega-lhc.237): on the **receiving** vegad host run
  `vega uac grant puck:w15W:p2 proteus:w3V:p1 --expires 2h`. Expiry is mandatory
  (positive integer with `s`, `m`, `h` or `d`); one literal pair per grant, no wildcards.
  `vega uac revoke puck:w15W:p2 proteus:w3V:p1` revokes it idempotently; `vega uac grants`
  and the `vega uac` home view list live, expired and revoked pairs with Unix timestamps.
  Grants live in `$XDG_STATE_HOME/vega/mail-grants` (default `~/.local/state/vega/mail-grants`),
  one atomic JSON file per pair, read for each request: no restart. Use vegad's HOME and
  XDG_STATE_HOME. A pair may name hc terminals instead of herdr panes: `vega uac grant
  puck:t1 proteus:t6p --expires 7d` lets the hc UAC on puck mail its parent (the quarantine
  matcher compares the literal sender pane claim and target pane, so `tN` works like `w:p`).
  Regrant replaces the pair's prior record; revocation retains a timestamp.
  A matching sender host + claimed sender pane + target host/pane with an unexpired,
  unrevoked grant delivers peer inbox mail; every other request keeps the quarantine note.
  The receiver republishes under its own host identity into its existing inbox archive and
  confirms `delivered` only after the archive acknowledges. No broker/NATS authorization changes.
  Inbox output marks the original inbox-only host and the claimed sender pane, with a reply
  command to that peer. The broker authenticates the **host**, not the pane: the sender pane
  is the inbox-only host's own claim. This is host trust plus a pane label, **never Slayer
  approval**. Parent/task, done, urgency, Uber and ask fan-in control headers are stripped or
  bypassed; these messages remain ordinary peer requests. The reverse direction uses normal mail.
- Errors: a denied `vega.inbox` publish says "inbox-only by design" without the broker-config hint;
  a denied quarantine publish (grant not rolled out) says so and tells the agent to tell the user.
- Fan-in: `vega post ask` sends the question to agents on inbox-only hosts but does not wait for them.
  Their reply lines (`vega post inbox`, `vega mux` footers) say quarantine note unless a live
  operator pair grant delivers peer inbox mail; granted replies still do not enter the fan-in.
- Trade-off: no archive and no retry for ungranted quarantined replies (the sender sees whether it was stored);
  a stream would need admin provisioning and per-host consumer grants.
- Broker pointer text is fixed by vegad; broker message bodies never get typed into a pane.
  The same-host inbox-only path above delivers the body directly through herdr.
- Uber answers (`Vega-Kind: uber.answer`): vegad verifies them before the addressed UAC sees them, through its
  own durable consumer of the host stream; `inbox` and `log` print them withheld
  ([uber-uac.md](uber-uac.md) §4).

## Token budget

- Pointer: about 15 tokens, at most once per agent turn.
- `vega post inbox`: TOON table, bodies truncated with `--full` on demand, reply command once per batch.
- A gather of N answers: one wake-up and one call, instead of N pasted prompts.

## Claude hook shadow state

`vega mux hook state` reads Claude's hook JSON from stdin and records SessionStart,
UserPromptSubmit, Stop, Notification and SessionEnd in
`$XDG_STATE_HOME/vega/pane-state/<key>.jsonl` (default `~/.local/state`). The key uses
`state_file_on`'s local machine and pane encoding, e.g. `local_hc-74317a.jsonl` for `t1z`.
Each record contains `event`, wall-clock `ts` in milliseconds and `session_id`; Notification
adds `notification_type`, SessionStart adds `source`, and only Stop adds `question: bool`.
The question flag uses the same trailing-question-mark heuristic as screen turn-end detection,
applied to `last_assistant_message`. Prompt, assistant, notification, title and transcript text
are never stored. Input is limited to 1 MiB and metadata strings to 256 bytes. A nonblocking
writer lock and atomic replacement retain the latest 200 lines; all errors print nothing and
exit successfully. A contending writer may drop an event rather than hold up Claude.

In shadow mode vegad periodically reads the newest line for each local supervised hc Claude
pane, alongside hc status, including panes whose hc status remains unknown. Known spawn session
IDs must match; missing or malformed records are ignored. SessionStart/Stop imply idle,
UserPromptSubmit working, SessionEnd gone; Notification permission_prompt/elicitation_dialog
imply blocked and idle_prompt implies idle. Other notification types give no state evidence.
A Stop question flag is telemetry only; Stop still compares as idle. `done` and `idle` agree.
Each changed disagreement logs once, e.g. `hooks: t1z hc=unknown hook=idle (Stop 12 s ago)`;
age alone never repeats a log. Hook state does not affect mail delivery, supervision, attention
or wakes. Old events are diagnostic evidence, not proof that a pane still has that state.
Hooks do not run before Claude workspace trust is accepted; trust and hook permission prompts
remain user actions. Deploy and apply the `claude.hooks` config unit to collect events, then
restart Claude sessions. This change does not install or approve hooks by itself.

## Supervision (from orca orchestration)

Lessons from orca (repos/orca/skill-guides/orchestration*, src/shared/orchestration-fleet-attention.ts):

- **Completion is explicit.** A sentinel reports exactly once with an outcome:
  `vega post done --outcome succeeded|failed "<summary>"` to its parent (the spawn footer says so).
  Failure is never only prose. Reports arrive as durable mail, without an additional attention
  wake. Spawn briefs request only done, blocked, or a CI verdict the parent asked for: no
  acknowledgement or progress mail.
- **Absence proves nothing.** No status, an old status or an unchanged screen is `unverifiable`:
  keep waiting or inspect, never stop, retry or clean up. Act only on proof: the pane closed or the
  agent exited, or the sentinel went idle/done after its prompt without sending `done`.
- **Attention is computed centrally**, per sentinel, with a literal next command:

| Attention | Source |
|---|---|
| `input` | herdr status `blocked` (approval or other UI) |
| `asking` | a question dialog, or idle after its prompt without `done` or reply, and the last output paragraph of the turn ends with `?` (the question shows in `vega uac`) |
| `quota` | idle after its prompt without `done`, and the turn ended on a provider abort (below) |
| `failure` | `done --outcome failed`; delivered by mail, no duplicate attention wake |
| `waiting` | would be `silent`, but a local CI watch still owes a verdict mail (docs/design/ci-watch.md), or a local gate review awaits a verdict; no wake. Removed or expired gate records stop suppressing silence |
| `unanswered` | a known idle child is an unresolved post ask target; requires a resolved host and positive current-name mode record; wakes once per actionable transition |
| `silent` | idle/done since its last prompt, no `done` sent, and it owes the parent an answer: the last brief (spawn, adopt, mail from the parent) is newer than its last message to the parent (`state::owes`). A turn the user typed into a headed pane after the child answered stays unflagged; `vega mux dismiss` drops the silence and counts the brief as answered (vega-0h4c.56). Its last 1-2 lines show in `vega uac` |
| `exited` | `pane.closed`, `pane.exited`, or the agent left the pane |
| `completed` | `done --outcome succeeded`, waiting for the parent to land or release it; delivered by mail, no duplicate attention wake |
| `parked` | the parent parked it on an open decision bead (`vega uac park`) or explicitly held it without a bead (`vega uac hold`); no wake |
| `decided` | its park's bead closed: the parent resumes or settles it |
| `all_done` | every sentinel of a parent is completed |

- **Headed panes** (vega-lhc.68). A headed child (`vega mux mode`: the owner works in
  it) addresses `asking`, `unanswered`, `silent` and `input` to the owner, not the parent: the owner sees the
  question, the idle turn end or the dialog in the pane, and the parent must not answer an
  approval or trust dialog anyway. vegad keeps them out of the wake set (`state::for_user`), so
  they never wake the parent; `vega uac` still lists them with next `for the user (headed pane,
  no wake)`. TUI `exited`, unreported `quota` and `decided` still wake. A reported child only
  adds a wake for fresh input, a closed decision or an unanswered explicit ask; both succeeded
  and failed reports themselves arrive by mail. hc owns exit notes: closed hc terminals do
  not add attention wakes. Explicit holds suppress all attention wakes in either mode.
- **Provider aborts** (vega-lhc.58, `plugins/post/src/quota.rs`). A turn that ends on a rate limit,
  overload or used-up quota looks like `silent`, but the next step differs. When vegad confirms a
  silent child on its machine, it reads the agent's session log (vega-transcript): an error as the
  log's last entry is the abort; without a log or an error there (Codex does not log its usage
  limit), the last lines above the input box. Transient (overloaded, `529`, rate limited, at
  capacity, `429 Too Many Requests`): retry soon. Exhausted (usage/plan limit, `quota exceeded`,
  out of credits, a reset duration next to a 424/429): wait for the reset. The reset comes from
  the text (`resets in 2h33m`, `try again at <clock>`, `resets 3pm (Europe/Berlin)`, Claude's
  `|<unix>`) as a local clock, else from token-burn's binding window (`… (token-burn)`; pi's
  provider is guessed from the error). Ordinary failures (5xx, gateway, context too long, login)
  stay `silent`. The `silent/` record keeps it (`quota: {transient, error, resets}`), the registry
  link carries it to the parent's host, and `vega uac` shows the error with the reset and the
  next step: retry (`vega mux send <pane> "continue"`), or move the work to another kind/provider.
  A child on another machine is confirmed without a screen or log: no quota. A pane that is no
  child is checked the same way (screen and log, no `silent/` record) when a turn ends while a
  pointer it has not read stands. The pointer then backs off (above); when the retries are used
  up, a child's parent already sees attention `quota`, and a pane without a parent gets a note for
  the human (`vegad: <pane> keeps hitting the provider limit`).
- **Stale reports.** The parent's machine records when it last briefed each sentinel (`briefs` state:
  spawn, adopt, or `vega post send` to it). A `done` sent before that brief reports on earlier work: vegad
  does not record it as the outcome, and `vega post inbox` marks it `stale: sent before your newer brief of
  <time>`. A pasted `vega mux send --now` is not recorded as a brief.
- **Settlement.** After a `done`, the parent decides exactly one: give the sentinel follow-up work,
  keep it, or close it. `vega uac` lists sentinels that still wait for this decision.
- **No heartbeats.** herdr's status events give liveness without worker tokens.
- **Parking** (vega-lhc.32). A sentinel waiting on a Slayer decision can leave the actionable
  attention set. `vega uac park <pane> --bead <id> [--machine <m>]` writes a `parked/` record
  on the parent's machine (bead, title, the checkout and the `bd` binary that found it: vegad's
  PATH has no bd). A park hides every attention but `exited` and `input`, and the relay keeps
  `parked` out of the wake set, so the earlier attention leaves the `woke/` memory as any vanished
  attention does. On the metadata clock (15 s) vegad runs one `bd show` per open bead park, none
  for holds or without parks; a closed bead marks the record closed, the attention turns `decided`, which is
  new, so the parent gets one line (`a decision closed; resume your parked sentinel`). A bead bd
  cannot show proves nothing: the park stays, logged once. New work from the parent (the settle
  that clears `done`, `silent`, `replied`) removes the park, so a resumed sentinel is supervised
  as before; so do `vega uac unpark` and `vega mux close`. Polling over hooks: `vega uac answer`
  does not close the bead and `bd close` has no hook, so only vegad sees every close. Auto-park
  (an open decision bead naming the pane) is not built: a bead does not name panes reliably.
- **Hold** (vega-0h4c.23). `vega uac hold <pane> [--machine <m>]` writes a `parked/` record
  with `held: true` and no decision bead. Old records without `held` remain bead parks. Holds
  suppress every attention wake, including blocked input, until `vega uac unpark` or new parent
  work clears the record; live status remains inspectable. Holds never poll bd. The UAC view
  labels an idle held child `on hold`, and orchestration routes its next step to `unpark`.

vegad wakes the parent, never mid-turn: when the parent is idle/done and at least one of its
sentinels has new actionable attention, it types one line, e.g.
`[vega] 2 sentinels need you. Run: vega uac. Act, record, reply in ≤10 words; longer only for urgent blockers.`,
or with a question before the same command and reminder.
`vega uac` shows an `attention` column and the next command per row. One notice per new attention
state; nothing repeats while the state is unchanged. The set contains child identities and
attention kinds, not a count: a different actionable child can wake even at the same count;
reported, waiting and held children do not inflate that set.

## Order of work

1. M1 (done, vega-lhc.17): relay plus herdr event stream; deliver-when-free and coalescing for post.
2. M2 (done, vega-lhc.20/.21/.23): `vega post done --outcome`, attention in vegad, waking the parent,
   the attention column and next commands in `vega uac`, quiet UAC, `vega uac status`, `ask`/gather.
3. M3 (done, vega-lhc.25, vega-lhc.18): `vega mux send` through post (with `--now` and the direct
   fallback), one-line footer, and the `vega post cmd` command channel.
4. M4 (done, vega-lhc.12): registry in NATS KV with reconcile (crates/vega-registry), supervision,
   `uac claim` and `adopt --machine` across machines; sidebar metadata; the herdr startup hook.

vegad uses the command and registry rights in titan's authorization. Until those rights and
the provisioned registry are available, it logs "commands: not served" and "registry: off"
and keeps mail and local supervision running.

## Registry (M4)

### One-time TTL enablement (vega-lhc.246)

The operator temporarily renders the usual `vega post auth-config` with
`--admin U... --create registry-ttl`, reloads the broker, runs
`vega post provision registry --ttl`, then renders without `--create registry-ttl`
and reloads again, even if provisioning fails. Enabling `allow_msg_ttl` is
irreversible on NATS 2.14.7. The bucket must already exist; an enabled bucket is
a no-op without any UPDATE request. No other target can be combined with `--ttl`.

The temporary admin grant is exactly `STREAM.UPDATE.KV_VEGA_REGISTRY`, absent
from default admin and all host renders. NATS cannot limit UPDATE to one field:
the grant can also enable republishing, so keep the window short. Provisioning
preserves raw JSON values from STREAM.INFO (including unknown server fields),
checks that only `allow_msg_ttl` changes before sending, and checks the returned
config (allowing only the server-generated metadata `_nats.req.level` transition
from `"0"` to `"1"` in the response). The outgoing metadata stays verbatim.
Run with no concurrent stream administration: NATS offers no config CAS.
A post-update mismatch reports failure; it does not attempt a dangerous rollback.


Bucket VEGA_REGISTRY, keys start with the writing host's token: `<host>.beat`, `<host>.agent.<pane>`
(status, name, kind, cwd, repo, finished turns, and `waiting` {status, since} while the agent waits for
the Slayer: [mux-next.md](mux-next.md)), `<host>.link.<child host>.<pane>` (lineage and
done/silent/replied of children that host spawned or adopted), `<host>.uac.v2.<hex(id)>`,
`<host>.note.<id>` and `<host>.notes.seen.<source>` (Notifications), `<host>.theme` (theme.md),
`<host>.janitor` (janitor.md: the state read skips it, vegad pulls the other hosts' every 5 min into
files). Agent entries add `schema: 2` and the full remote-derived `project` ID
when local resolution succeeds; repo/cwd remain location metadata. UAC payloads
carry `schema: 2`, the full ID, pane/host/claim time and published aliases.
Readers validate the key against that ID. Old UAC keys and non-v2 payloads do
not participate. vegad reconciles every 15 s. Ordinary reconcile preserves
legacy UAC/pin keys until the backed-up owner cutover explicitly deletes them;
see [project-registry-cutover.md](project-registry-cutover.md).
Registry removals publish a subject-rollup `KV-Operation: PURGE` marker with
`Nats-TTL: 3600`, discarding prior revisions and expiring the subject after one
hour. The bucket must have `allow_msg_ttl` enabled; a TTL-disabled rejection
falls back to plain KV delete and logs once per process. Other broker errors
remain errors. Hosts already have publish rights on their own
`$KV.VEGA_REGISTRY.<host>.>` subjects; no stream purge or wider ACL is needed.
Existing tombstones are not deleted again, including pruned notes, asks and waits.
Once per vegad lifetime, after a successful ordinary reconcile, each full host
snapshots its own subject names and checks at most 32 every 15 seconds, converting
old delete/purge markers to expiring purge markers. Reconnects retain progress;
a restart begins a new snapshot. Actual KV operations distinguish dead subjects
from live notes and janitor summaries whose bodies the normal read skips.
Revision guards preserve values concurrently republished by another local CLI.
Long-lived live pins, claims and other values have no new expiry.

Readers use the stream's subject list and direct gets, no consumers; the state read skips the note
keys (only their names count, for the badge and for deleting pruned notes). A host
without a fresh beat (90 s) proves nothing; a remote child counts as gone only once its host
reconciled 40 s after our record. Inbox-only hosts get no registry rights (decision vega-nic.1), except
single keys granted read-only with `auth-config --registry-read <host>=<key>` (vega-lhc.90): one
last-by-subject direct get each, no stream info, put or watch. Such a host's vegad runs no reconcile;
it reads only `<control>.theme` (theme.md). Keychain reporting is the explicit command exception
(Slayer 2026-11-10, vega-oiwq.1): add `--cmd-grant puck=vega.cmd.proteus.keychain.puck` to titan's
existing auth-config arguments, keeping puck in `--inbox-only`. This also grants only the named
private recipient publish on `$KV.VEGA_REGISTRY.puck.status.keychain`; other private hosts receive
no extra write right. No inbox-only host gets KV publish, stream info, new reads or watch rights.
Never grant an inbox-only host even one KV subject: NATS authorizes subjects rather than headers,
and `Nats-Rollup: all` on any allowed key can erase the shared bucket. The relay reconstructs the
write, ignoring hostile Rollup, KV-Operation and TTL headers. Readers allowlist the exact
keychain and badge status keys in an inbox-only host's status namespace.
Regenerating and applying titan's authorization is a separate Slayer step.

## Reachability (vega-lhc.129)

Field report 2026-10-18: a session on ganymede mailed a proteus UAC pane closed the night before. send
succeeded, vegad dropped the pointer, the sender heard nothing and took `herdr machine list` (only the
machines ganymede saved) for "proteus is offline". Who is reachable is vega post and the registry.

- **send checks the target** (plugins/post/src/reach.rs): two direct gets on send's own connection,
  at once (`<host>.beat`, `<host>.agent.<pane>`). A fresh host without the pane: `pane_gone`, nothing
  sent, and the hint names the project's live UAC (the gone pane's UAC registration, else the
  sender's checkout; one more registry read, on this error path only). A stale or unknown host, no
  answer within 2 s, or no registry right: a `warning:` line, and the mail goes. A local target the
  registry does not show open is checked in herdr, the truth for its own panes (the registry trails a
  new pane by up to one reconcile, and is off in local mode); a remote child whose record is newer
  than its host's beat (+40 s) is not proven gone. For a machine-qualified hc target,
  the machine must first match a registry host. If its fresh registry omits the terminal,
  send asks hc `terminal.get` for `machine/tN` with a 2 s deadline; a live terminal
  allows mail immediately, closing the post-spawn registry lag window. Finished, missing,
  unavailable or malformed hc results do not override the registry's absence. TUI targets
  keep the existing checks. Tool mail
  (`--from-tool`) is not checked by the registry. Inbox-only hosts check local targets in herdr;
  explicit cross-host targets use quarantine as described above.
- **Bounce**: delivery keeps each unread mail's sender (host, pane, agent) next to its arrival time.
  When a pane closes, vegad asks the broker how many of its mails are unread and confirms herdr no
  longer lists it (a restarting herdr may report every pane gone), then mails each sender of the
  unread ones once, as `tool vega-post` without a reply path, with the same hint. Mail from the user
  without a pane (the inbox) becomes a note on this host; tool mail is not bounced. In local mode
  (no broker) bounces wait for the broker (Broker outage, above).
- **By role**: `vega post send --uac <project> "<text>"` reads beats, agents and UAC registrations
  of every host (one read) and mails the one live UAC: a registration on a fresh host whose pane its
  agent entry still lists. `<project>` is the full project ID (for example
  `github.com/durandom/orrery`), its repository name (`orrery`), a published
  `folder_name`, `origin_name` or merged alias, or `.` (this checkout's resolved
  ID). A clone at `~/src/orrery/main/.git` can publish folder `main` and origin
  `orrery`; these are aliases, never identities. Readers compare published
  aliases without opening remote hosts' paths. Deduplicated aliases do not add
  candidates. Legacy path keys and old registry payloads are not accepted.
  None: `no_uac`; several: `ambiguous_uac` lists full IDs and host/pane, including
  collisions between aliases. Use the full ID or explicit host/pane to
  disambiguate. Outside a Git repo, `--uac .` reports `no_uac`.

Local filesystem consumers use `state::uac_records`/`uac_of`, which project the
owner's `common_dir` metadata from the same v2 claim files. Registry and UAC
routing use `project_uac_records`/`project_uac_of` for IDs. Neither view reads
legacy claim files; hosts in claims and comparisons use the registry host
identity (`post_host`), while bd actors retain their local host contract.

## Sidebar

hc terminals receive the same tokens as `vega.*` labels, on change only, without
herdr's TTL renewal. See [herdr-app UI](herdr-app-ui.md) for the label and badge data paths.

vegad reports herdr pane metadata every 15 s (tokens expire after 5 min without vegad; see Sidebar cost): a sentinel
shows its spawn name, its task or done report as title, `$attention` and `$parent`; the UAC pane
shows `<atom> UAC` and `$role`, plus its badges (see Badges); a pane
with unread mail gets `$mail`, and `mail_since` (Unix ms of the
oldest unread arrival, as vegad saw it; since its restart for older mail), which `vega uac` shows as
the `unread_mail` age, also shown by `vega mux show`. Both accept string or numeric
timestamps, show `pending` when only `$mail` is available, and `unknown` when
neither is available. These are relay observations, not broker counts: expired
metadata cannot prove an empty inbox. Use `vega post log --pane <pane>` on the
owning host to inspect broker read status without acknowledging mail.
herdr renders `$name` tokens
only where the sidebar rows name them. Snippet for `~/.config/herdr/config.toml` (host-managed on legacy herdr hosts; vega no longer renders this file):

```toml
[ui.sidebar.agents]
rows = [
  ["state_icon", "agent", "state_text", "$mail", { token = "$attention", bold = true, rules = [
    { equals = "failure", fg = "#f38ba8" },
    { equals = "exited", fg = "#f38ba8" },
    { equals = "input", fg = "#f9e2af" },
    { equals = "asking", fg = "#f9e2af" },
    { equals = "quota", fg = "#fab387" },
    { equals = "silent", fg = "#fab387" },
    { equals = "completed", fg = "#a6e3a1" },
    { equals = "decided", fg = "#a6e3a1" },
    { equals = "parked", fg = "#9399b2" },
    { equals = "waiting", fg = "#9399b2" },
  ] }],
  ["terminal_title_stripped"],
  ["workspace", "tab", "$parent"],
]
```

### Sidebar cost (vega-lhc.212)

On a loaded host (proteus, load 50–93, 36 panes, 33 checkouts) one metadata refresh took 8 s on
average and up to 97 s (`slow: metadata took`); loops up to 72 s outlived the old 60 s TTL and the
sidebar flickered. A read-only replay of one refresh's process work (its `git` and `herdr` calls, in
order) took 18 s at load 50 and 7.4 s at load 10: project resolution 3.3–7.8 s (four `git` calls per
path), `git status` 3.3–10 s, one `report-metadata` per pane and workspace 0.8–1.7 s. Now:

- **TTL 5 min** (`sidebar::TTL_MS`), far above the renewal below.
- **Sidebar thread** (`plugins/post/src/sidebar.rs`): a refresh hands its commands over and goes
  on. The thread sends a row when it changed and renews unchanged ones every 60 s, so a loop stalled
  on the registry, the broker or a slow refresh keeps its labels. A row a refresh no longer names is
  cleared at once (every token, display agent and title it set: herdr has no clear-all), not left to
  the TTL (a failed clear is retried every 5 s, logged once); a target herdr no longer knows is
  dropped until a refresh names it again.
- **Cached project resolution** (`plugins/post/src/probes.rs`): per path, reused while the
  repository's common `config` is unchanged (10 min at most); a failure is retried after 60 s, or at
  once when the path changes. It still runs on the loop: a miss (a new path, the first refresh)
  costs its four `git` calls there.
- **`git status` off the loop** (`probes.rs`): one thread reads each checkout a refresh asked
  about, new ones first, then each every 30 s; the refresh takes the last value (no `$git` until the
  first read). A checkout no refresh named for 2 min is dropped.
- **Gate sweep thread** (`plugins/post/src/gatesweep.rs`): every 60 s ends gate reviews whose
  reviewer exited or ran past its timeout (kill, beads `abandoned`, one author mail; gate.md section 7,
  Sweep). Its bd calls and hc kills never run on the loop; a review kept by a bd error is logged once.
- **Agents below vegad**: `vega mux spawn` renices the pane shell to 10 before the agent starts
  (local spawns); the agent and its tools inherit it, vegad stays at 0. Not `taskpolicy -b`: it
  confines builds to the efficiency cores.

Measured in-process against the live herdr at load 10: `Layout::read` with project resolution took
3.5–4.3 s on the first refresh, 35–154 ms after; `git status` and the reports no longer run on the
loop. A slow refresh logs `slow: metadata phases: sentinels …, notes …, layout …, uac badges …,
panes …, hygiene …`; a slow send round logs `slow: sidebar sent N rows in … ms`.

Not changed: a typed pointer costs a constant ~305 ms (p10 304, p90 309) inside herdr's own
`agent prompt`, independent of load. Before TTL purge cleanup, the registry read listed every key
ever written (3731 keys for 95 live entries: delete markers kept their subjects), 5–15 s under load.

### Loop budget health (vega-lhc.244)

vegad measures completed local/broker loop work (excluding the idle select), registry reads and
reconciliation, metadata and its subphases, live theme, Uber asks, janitor pulls and sidebar sends.
The budget is 5 s per observation. Three consecutive overruns of the same phase trigger attention;
one observation within budget clears that phase. A phase keeps its evidence until it runs again.
This is diagnostic evidence, not a timeout or cancellation policy.

The completed loop saves local `vegad-health.json` in the vega state directory at most every 15 s.
`vega uac` (including `status`) and `vega janitor` (home and `report`) show the active phases,
last duration, budget and consecutive count. Missing, invalid, future-dated or older-than-120-s
reports are unknown, never healthy. Only loop completion refreshes the timestamp: sidebar workers
cannot conceal a stalled loop. This report is local to the host running the command.

All `slow:` log diagnostics share a 10-minute limiter: the first is printed immediately, later
ones are counted, and the next diagnostic after the interval includes the suppressed count.
Health observations continue for every measurement even when its log line is suppressed.

The proposed watch cache is deferred: current registry ACLs prohibit consumer creation, and NATS
subject permissions cannot enforce ephemeral-only consumers or restrict their delivery subjects.
Marker cleanup is owned by titan/orrery; no bucket configuration or ACL changes accompany this work.
Request handling remains on the existing dispatch path pending a separate extraction.

## Notifications

herdr keeps one toast and no history, so vega keeps its own (vega-pqr). The model is macOS: the
herdr toast is the banner, the herdr-app inbox's Inbox (`N`) the list, the UAC pane's name the badge.

- Writer: `vega_herdr::notes::notify` shows the toast and writes a note to this host's store
  (`$XDG_STATE_HOME/vega/notes/<id>.json`, id = Unix ms; 7 days, at most 200, except open asks). vegad uses it for
  draft and lost-draft notices; other events can follow.
- Store: local state is the truth, as for agents. vegad reconciles the notes into the registry as
  `<host>.note.<id>` and deletes pruned ones; no auth change, each host writes only its keys. An
  inbox-only host (puck) has no registry rights: its notes stay in the local store, which
  `vega post notes` reads the same way.
- Read state: per viewing host, a watermark per source host (last id read, last id cleared) in
  `notes/seen.json`, published as `<viewer>.notes.seen.<source>`. `vega post notes read|clear`
  moves it; the herdr-app inbox invokes these commands for read/clear actions.
- Badge: vegad counts this host's unread notes plus the other hosts' unread ones (the registry read
  fetches only the bodies of notes above the viewer's watermark) and shows them as the email badge on
  the UAC pane (see Badges). vegad redraws at once when the notes directory changes, so opening the
  list clears the badge within a second.
- Project: a note may carry `project` (the project key); the badge of that project's UAC counts it.
  Notes without one (quarantine, drafts, notes from before the field) and notes of a project without a
  UAC on this host count only on the vega UAC: the project of the checkout in `install.json`. Without
  that record or a UAC for it, every UAC counts them.
- Self-resolving: a note may carry `cause`; the source host's vegad sets `resolved` (Unix s) when the
  cause clears, and a resolved note is read for every viewer (still listed, `unread: resolved`). Causes:
  `bd-sync:<DB>`, cleared when the project's beads sync completes after the note;
  `ask:<key>`, cleared by explicit resolve or pane/bead closure (origin metadata refresh).
- Blocking asks: `vega notify` stores `kind: ask` notes with `level`, `key`, `cmd`, `bead` and
  `acked` (Unix seconds). Open asks are exempt from pruning and cannot be hidden by clear watermarks;
  reading still clears their unread badge. Resolve/ack by qualified ID routes to the origin through
  the `notify` command handler. See [notify](notify.md) for dedupe and staged delivery support.
- Ordinary notes stay in herdr. Blocking asks also support macOS Notification Centre on the elected
  seat, with cross-host delivery receipts and suppression; see [notify](notify.md).

## Badges

The UAC pane's sidebar name (`--display-agent`) is `<atom> UAC` plus a badge per non-zero count, in
this order, one space after every symbol, e.g. `\u{F0768} UAC \u{F01EE} 1 \u{F05D1} 2 \u{F256} 3`. The
symbols come from `[symbols]` in `~/.config/vega/theme.toml` ([theme-symbols.md](theme-symbols.md):
set `nerd` by default or `emoji`, `☢️ UAC 🔔 1 🗳️ 2 ✋ 3`, plus per-topic overrides).
`vega_herdr::theme` reads them, `vega_herdr::badges` formats the label; the inbox consumes the saved badge data. vegad
re-reads the file on every label refresh and logs its mistakes once per change. With the label it
reports the sidebar tokens `$uac`, `$notes`, `$decisions` and `$waiting` (a zero badge cleared), which
a herdr `[ui.sidebar.agents]` row colours from `[symbols.colors]` ([theme-symbols.md](theme-symbols.md),
Colours and herdr sidebar tokens).

| Badge | nerd | emoji | Count |
|---|---|---|---|
| UAC marker | md atom U+F0768 | ☢️ U+2622 U+FE0F | - |
| notes | md email U+F01EE | 🔔 U+1F514 | unread, unresolved notes of every host for the project; host-level ones on the vega UAC (Notifications) |
| decisions | md scale_balance U+F05D1 | 🗳️ U+1F5F3 U+FE0F | open `slayer-decision` children of the project's one open `uac-tracker` epic, as the herdr-app inbox's decisions view counts them |
| waiting | fa hand_paper_o U+F256 | ✋ U+270B | this host's headed sentinels of the project whose attention is asking, silent or input: the rows `vega uac` marks `for the user` |

- Decisions: vegad runs `bd list --label-any uac-tracker,slayer-decision --json` in the UAC checkout.
  It uses the registered bd for that clone, or bd on its PATH when an unprovisioned checkout has
  a `.beads` directory. Successful lookups are cached for 60 s and a provisioned project's Dolt
  journal change triggers an earlier refresh. Without decision data, vegad still saves notes and
  waiting, with the last saved decision count and texts if available or zero decisions on a cold start.
- Waiting: local panes only (vegad knows remote panes' mode and attention only through their host).
- vegad saves each project's counts to `$XDG_STATE_HOME/vega/badges/v2/<hex(ProjectId)>.json` every 15 s;
  the herdr-app inbox reads them for its top bar (stale after 60 s: no badges while vegad is down).
- Each private vegad reconciles fresh saved rows as `<host>.badges.v2.<hex(ProjectId)>`.
  The registry puts changed rows and renews the beat. The ordinary registry read
  lists the keys. vegad separately pulls peers with a beat no older than 60 s
  and atomically mirrors their rows under `badges/remote/<host>/`; rows keep
  the source timestamp and expire after 60 s as well.
- An inbox-only vegad sends its bounded snapshot to its existing private theme
  control host via `vega.cmd.<control>.badges.<host>`. Deploy with
  `--cmd-grant puck=vega.cmd.proteus.badges.puck` added to titan's existing
  `vega post auth-config` arguments, retaining puck in `--inbox-only`.
  Only the granted receiver can write `$KV.VEGA_REGISTRY.puck.status.badges`.
  It validates the sender, schema, freshness, limits, local hc pane IDs and
  display text, and creates a fresh publish. The snapshot carries counts and
  waiting details. Checkout paths and decision cards stay on puck. The cache
  expires the snapshot and its rows by their timestamps since puck has no
  registry beat. Applying the regenerated authorization is a separate
  Slayer-approved operation.

## CI watch

vegad also polls GitHub CI for the PRs and branches agents register with `vega ci watch`, with conditional
requests, and mails each watcher on a new verdict: one poller per host instead of a `gh run watch` loop per
sentinel. See [ci-watch.md](ci-watch.md).

## PagerDuty

A separate thread on the configured polling host (default proteus) runs pdc every 15 min.
It reads committed service mappings from locally known projects, resolves their UACs through
the registry on any host, and sends incident/status mail plus four-hour reminders. Unmapped
services, duplicate ownership or no live UAC produce durable inbox notes. Failures log
once without stopping vegad; state survives restarts and delivery is at-least-once. See
[pagerduty.md](pagerduty.md) for host selection, config and agent rights.

## Beads sync

vegad also keeps the beads of every project `vega bd init` provisioned on this host in sync with the
configured Dolt remote: a pull every 60 s, a push within seconds of a local write, a stop plus an
attention for the UAC on a conflict. See [beads-sync.md](beads-sync.md).

## Git sync

vegad also fetches the git repos of the same projects (and of every UAC claim) every 5 min,
fast-forwards a clean main checkout at most every 15 min, and records how far each worktree is
behind; the bd shim tells the agents. See [git-sync.md](git-sync.md).

## lanista catalog

vegad on the builder host (ganymede) runs `lanista fetch` daily and puts the index into the broker's object
store; every other vegad copies a newer one by direct gets, no consumer. See
[lanista-catalog.md](lanista-catalog.md).

## Theme

vegad also follows the OS dark/light mode: a thread applies each change to every TUI's config and publishes
`<host>.theme`; headless hosts follow their control host's entry; idle Claude panes get `/config theme=<mode>`
typed once. See [theme.md](theme.md).

## Upstream check

vegad also checks, at most once per 24 h and off the relay loop, whether the vega checkout this host was
installed from is behind its upstream, and mails one vega session once per new upstream state. See
[upgrade.md](upgrade.md).

## Schedule

Proposed, not built (vega-lhc.204): a timer thread for timed tasks. Reminders are `vega post` messages
delivered at a time, once or daily/weekly (`vega post send --at|--in|--daily|--weekly`), without approval;
jobs are repo scripts declared in a committed `.vega/schedule.toml`, run from the repo root only after the
host approved each job's hash, with catch-up after sleep and result mail to the project UAC. Design:
[schedule.md](schedule.md).

## Hygiene

Badges pile up when nobody settles them (vega-lhc.126, `plugins/post/src/hygiene.rs`). On the metadata
clock vegad mails each project's live UAC pane on this host, as `tool vega-hygiene`:

- Waiting pane: a headed pane in the Waiting badge for 24 h with the same attention, once per such state.
  The UAC records the question as a `slayer-decision` bead and closes the pane.
- Hygiene list: the project's stale items, at most once per 24 h and only when the list changed since the
  last one: open decisions at least 24 h old (`created_at`), panes waiting over 24 h, panes with mail unread
  over 24 h (the UAC's own excepted) and unread notes older than 24 h. The UAC asks the Slayer once,
  batched (close / keep?).

The memory (when each pane started waiting, whether its UAC heard, each UAC's last list) lives in
`$XDG_STATE_HOME/vega/hygiene.json`, so a restart neither repeats a mail nor resets a clock. vegad only
reports: it never closes a bead or a pane. Unread mail ages count from vegad's start (Sidebar, `mail_since`).

## Open questions

- Urgent delivery: is `--now` enough, or should `blocked` peers get priority?
- A herdr upgrade that changes the socket schema while vegad runs: vegad checks the schema once at
  start and polls if it is unknown; it does not re-check after a live handoff.


Project records use normalized fetch-remote IDs; filesystem execution retains
owner-local locations. The startup journal applies plans before workers start,
preserving per-clone stopped state, timestamps and notification causes.
Interrupted startup replays the saved plan; rollback restores original bytes
while writers stay stopped. Historical bd backups remain untouched. The UAC
coordinates preview, audit, deploy, verify and rollback: see
[the operator runbook](project-registry-cutover.md#operator-runbook-146).

## Central event history

A dedicated worker publishes spawn/mux/mail and lineage events to VEGA_HISTORY through
a bounded transient outbox. Live delivery never reads it. Inbox retention migration,
permissions, capacity and recovery limits: [history](history.md). Local publication
evidence is available without privileged keys through `vega history status`.
The optional metadata-only OTLP log sink uses shared `vega/otlp.toml` configuration
and a separate bounded worker; missing or disabled config leaves it off.
