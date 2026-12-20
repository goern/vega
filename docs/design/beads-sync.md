# Beads sync: one command per clone, vegad keeps it synced

Status: built, 2026-10-11. Beads: vega-lhc.75, vega-lhc.76 (creating databases), vega-lhc.77 (adopting). Part of [vegad](vegad.md). Code: `crates/vega-bd-sync`
(project store, bd runner, sync cycle, doctor), `plugins/bd` (`vega bd`), `plugins/post/src/bdsync.rs`
(vegad's thread), `shims/bd` (per-worktree actor). Reference setup: spellkave `docs/beads.md`.

## Problem

Beads must sync across machines (proteus, ganymede, Io) without a single-writer rule. spellkave
does it by hand: per-clone server mode, a Dolt remote on titan, `bd dolt pull` at session start and
`bd dolt push` after every write, written into PRIME.md. Agents forget the push and strand work on
one machine; each new project repeats the bootstrap by hand.

## Topology

```
 proteus                      ganymede                     titan (orrery owns the container)
 ┌────────────────────┐       ┌────────────────────┐       ┌──────────────────────────────┐
 │ bd ─► local dolt   │       │ bd ─► local dolt   │       │ dolt sql-server 2.4.0        │
 │       sql-server   │       │       sql-server   │       │  remotesapi :8080 (tailnet)  │
 │ vegad: pull 60 s,  │◄─────►│ vegad: pull 60 s,  │◄─────►│  one database per project    │
 │  push after writes │       │  push after writes │       │  SQL :3306 (CREATE-only user)│
 └────────────────────┘       └────────────────────┘       └──────────────────────────────┘
```

Per clone (all worktrees of a clone share it): `bd init --prefix <p> --database <DB> --remote
<remotesapi>/<DB> --server --stealth --skip-agents --skip-hooks --non-interactive`. bd puts `.beads`
next to the git common dir (the main worktree of a `.git` clone, `.bare/.beads` in a bare layout);
worktrees find it through git. Stealth: nothing enters the repo's git history.

### Estate-wide shared-server variables

A machine may export `BEADS_DOLT_SERVER_HOST`, `_PORT` and `_USER` for every shell (for other
projects that use bd's shared-server mode). They override the per-clone local server, so bd would
look for the database on that remote (`Access denied`, or `database not found`). For a clone
registered with `vega bd init`, vegad's bd runner (`bd::bd`) and the bd shim remove exactly those
three (`bd::REMOTE_SERVER_ENV`) before running bd. Other projects, and bd outside any project,
keep them. `BEADS_DOLT_AUTO_START` and `BEADS_DOLT_SHARED_SERVER` stay: they only switch things off.

### Why not shared-server mode

Every `bd` call talking to one central sql-server is true multi-writer without merges, but
spellkave tried it on 2026-08-10 and reverted the same day: 2-6 s per bd command over the tailnet
against sub-100 ms locally. It also needs the remote for every read. Local server plus replication
keeps bd fast and offline-capable; the price is merges, which bd resolves field by field and which
stop on a true conflict (below).

## Provisioning: `vega bd init`

1. Defaults from the git common dir: database `REPO` (upper case, `_` for other characters),
   prefix `repo`. `--database` and `--prefix` override; the remote base is `VEGA_BD_REMOTE`, else
   `~/.config/vega/bd.remote` (required; for example `http://dolt.<tailnet>:8080`).
2. Already provisioned with the same remote: register again (idempotent). Beads with another or no
   remote: `already_initialized`; `--adopt` moves it (below).
3. Probe the remote without downloading: `dolt fetch` of a branch that does not exist into a
   throwaway repo. An existing database answers `invalid ref spec`, a missing one
   `database not found`. A missing one is created first (below).
4. `bd init` as above. It always clones fresh: never copy a `.beads` dir between machines (its
   server config and lock files travel along, rally-ng 2026-10-11); `vega bd status` flags a
   foreign `dolt-server-config.yaml` and a stale `dolt-server.pid`.
5. Seed only when this init created the remote database. Push its new schema through
   the local server with `CALL DOLT_PUSH` (10 minute deadline). For an
   existing database, discard bd init's metadata commit with
   `CALL DOLT_RESET('--hard', 'origin/main')` when ahead, preserving the remote's repo_id.
6. Register `$XDG_STATE_HOME/vega/bd/projects/v2/<hex(ProjectId)>/<hex(common_dir)>.json`
   with the bd binary: vegad's PATH has no bd. Identity is the normalized fetch
   remote; execution and independent clone state use the local common directory.

### Deregistering a clone

`vega bd deregister [path | --database NAME]` removes one host-local clone registration and
its recorded sync state. The default is the current checkout; linked worktrees select the
shared clone, and a database name must identify a unique local registration. Already absent
is an explicit successful no-op. No bd or Dolt command runs: `.beads` and the remote stay
untouched. `vega bd status` no longer lists the clone; `vega bd init` registers it again.

A per-clone file lock serializes deregistration with a full daemon cycle and registration.
Deregistration waits for an in-flight cycle, then removes the record. The daemon reloads its
listed registration under the same lock, so a stale directory listing cannot sync it after
removal. Lock files remain to preserve inode identity for waiters. Other clone registrations
are independent. Git sync may still know the repository through its UAC claim.

### Creating a missing database

remotesapi cannot create a database (verified against a local dolt 2.4.0 sql-server with
remotesapi, titan's version): a push to a missing one fails `database not found`, with or without
`--user root`, and remotesapi has no other create call. So `vega bd init` creates it over SQL:

- **Endpoint and user**: `VEGA_BD_SQL` or `~/.config/vega/bd.sql` (`host:port`, required for creation;
  for example `dolt.<tailnet>:3306`),
  user `vega` with `GRANT CREATE ON *.*` only (orrery orr-rcg; the tailnet grant for 3306 covers
  proteus and ganymede). No read, write or drop. MySQL has no create-database-only privilege:
  global CREATE also allows `CREATE TABLE` in existing databases; vega never sends that.
- **Statement**: ``CREATE DATABASE IF NOT EXISTS `<DB>` `` and nothing else. The name is checked
  first (ASCII letters, digits, underscores and hyphens; `bd::valid_database`).
  Hyphens are legal in Dolt names but require SQL identifier quoting. Explicit names stay identical
  in the remote URL and local database path; no underscore mapping is applied. Other characters
  stay outside vega's supported URL/path-safe subset. `IF NOT EXISTS` leaves a database
  another clone created a moment earlier untouched; the seed race below handles the rest.
- **Credential**: the vega secret `titan-dolt` (env `VEGA_TITAN_DOLT_PASSWORD`, for `vega-bd`,
  hosts proteus and ganymede; [secrets.md](secrets.md)), read in process with
  `Store::get("titan-dolt", "vega-bd")`. No `vega secrets run` wrapper: the plugin needs the
  value for one call only, and the in-process lookup is the path secrets.md gives vega plugins.
  Not there yet: init stops with `credential_missing`, naming the `vega secrets set titan-dolt
  ...` line for the Slayer. Other secrets errors pass their message and fix on as
  `credential_unavailable`.
- **Client: `dolt sql --host`**, not a Rust MySQL crate. dolt is already required (the probe uses
  it), so this adds no dependency (a MySQL crate brings a large tree, TLS stacks included) and
  speaks the server's own dialect. The password goes through `DOLT_CLI_PASSWORD`, never argv;
  dolt's errors do not echo it (`Access denied for user 'vega'`). Without that variable dolt
  prompts on the TTY, so it is always set. `--no-tls`: titan's sql-server has no TLS (`TLS
  requested but server does not support TLS`); the tailnet encrypts.
- **Errors**: `create_denied` (wrong password or grant), `create_unreachable` (no tailnet grant
  for 3306, server down), `create_failed` (anything else; nothing changed).
- After `CREATE DATABASE`, `bd init --remote` bootstraps from the empty database (it clones the
  initial commit), so the seed push is a fast-forward. spellkave needed one `--force` push only
  because its local database existed before the remote one.
- remotesapi has no authentication: a push to an existing database works anonymously; the tailnet
  grant (`tag:dolt-client` → `tag:dolt:8080`) is the only access control.
- A remote with named users (e.g. a DoltHub-style hub): set `DOLT_REMOTE_USER` and
  `DOLT_REMOTE_PASSWORD`. dolt reads only the password from the environment and defaults the
  user to `root`, so the probe fetch and the `--adopt` fetch and push add `--user
  $DOLT_REMOTE_USER` (`bd::remote_args`). When the variable is set, vegad's pull and
  fast-forward heal run `CALL DOLT_PULL('--user', ...)` and its push `CALL DOLT_PUSH('--user',
  ...)` through bd's server (`bd::pull_sql`, `bd::push_sql`). Without the variable, vegad
  uses `bd dolt pull` and `CALL DOLT_PUSH('origin', 'main')`.
  `relay install` pins the user in `vegad.env`. The password never goes into argv: the server
  reads `DOLT_REMOTE_PASSWORD` from its environment.
- Precondition with `DOLT_REMOTE_USER`: those `CALL`s run inside bd's per-project dolt server,
  which bd starts from whichever process calls bd first (an agent shell or vegad). That process
  must have `DOLT_REMOTE_PASSWORD` set (e.g. the shell profile); vega does not supply it, and
  `vegad.env` holds only the user. A server started without it is denied; `bd dolt stop` lets
  the next bd call start it again. Setups without `DOLT_REMOTE_USER` (titan's remotesapi) are
  unaffected. Delivering the password from vega's secrets store: vega-lhc.222.

Tested: `bd::tests::creates_a_missing_database_with_create_only` runs a local sql-server with
remotesapi and a CREATE-only `vega` user (probe `Missing`, wrong password `Denied`, create, probe
`Exists`, create again `Ok`). A full `vega bd init` against such a server, with a throwaway
secrets store (`XDG_CONFIG_HOME`), created the database, seeded it and reran idempotently.
`bd::tests::user_sql_syncs_as_the_named_user` runs vegad's pull, fast-forward and push SQL
against such a server as a named user; a wrong `DOLT_REMOTE_PASSWORD` is denied for that user.

### The seed race

Two clones that run `bd init` against an empty database before either pushed each write their own
schema and project id. The second one's pull then merges the first one's identity into its
database, and bd refuses to open it (`PROJECT IDENTITY MISMATCH`; reproduced). Hence step 5: the
first `vega bd init` seeds the remote, later ones clone the seeded schema. If a push is rejected
there, init fails with `seed_race`; the clone holds no beads yet, so removing its `.beads` and
rerunning is safe. vegad stops a project whose count fails on an identity mismatch.

### Adopting an existing database: `vega bd init --adopt`

For a project whose beads predate the remote: embedded (vega's own) or server mode, with no
remote or another one (vega-lhc.77, `crates/vega-bd-sync/src/adopt.rs`). One run on the machine
that holds the beads; every other machine then runs plain `vega bd init` and clones.

Before provisioning, `init` (including `--adopt`) checks Git for tracked `.beads`
paths and a local `core.hooksPath` pointing into `.beads/hooks`. It stops with
`beads_git_cleanup_required` and exact cleanup commands if either remains: unset
that legacy hook path, `git rm -r --cached -- .beads`, and ensure `.beads/` is
ignored (use `.git/info/exclude` for a local-only rule). If the latest commit
introduced tracked `.beads` and is still unpushed, amend it with
`git commit --amend --no-edit`; otherwise commit the removal.
Only applicable commands are shown. Files, the index, and custom hook paths stay
untouched; stealth exclusions alone cannot protect a tracked config from exposing
the remote URL. Review existing staged changes before making that cleanup commit,
then rerun the original init command with its database and prefix options.
Linked worktrees also check the checkout holding the resolved database; the error
names the checkout where cleanup is needed.
Fresh init and adoption preserve the repository's existing `.gitignore` bytes
(including local edits), or its absence, even when upstream `bd init` fails.

1. Only a local Dolt repo under `.beads` qualifies (`metadata.json`: `dolt_mode` embedded or
   server, no external `dolt_server_host`); else `adopt_unsupported`. The issue prefix stays the
   database's own (`--prefix` that differs: `usage`).
2. The remote database is probed and created if missing, as in step 3 above.
3. Server mode: `bd dolt stop`, so the dolt CLI owns the files.
4. **Push** (`adopt::push`): a temporary remote `vega-adopt` in the local repo, `dolt fetch`, then
   by the heads:
   - remote head in the local history (or no `main`): plain push;
   - local head in the remote history (an earlier run pushed it): nothing to push;
   - the remote holds only Dolt's initial commit (just created by `CREATE DATABASE`, or never
     pushed to): **one force push**. Unavoidable: the initial commit of a database created on
     the server has no common ancestor with a local history (`no common ancestor`); this is the
     case spellkave hit;
   - anything else: `remote_diverged`, nothing pushed. vega never forces onto foreign history.

   The temporary remote is removed whatever happens. Nothing local changed so far.
5. **Backup**: `cp -pR .beads $XDG_STATE_HOME/vega/bd/backup/<key>-<unix time>/.beads` (outside
   the repo, so `git status` stays clean). Then the backup's and the live repo's `main` must both
   equal the pushed head; a bd write in between fails with `beads_changed` (backup removed,
   nothing changed; rerun). Run it when no agent writes beads.
6. **Clear**: remove the data dir (`embeddeddolt/` or `dolt/`) and the database files
   (`metadata.json`, gate locks, `dolt-server*`) from `.beads`. `config.yaml`, `PRIME.md`,
   `README.md`, `.gitignore` and `backup/` stay.
7. **Clone back**: the same `bd init --server --remote ...` as a fresh clone, so the adopting
   machine ends up exactly like the others: data in `.beads/dolt/<DB>` under the remote's name,
   `origin` the remote (another previous remote is dropped; it is in the backup). bd keeps the
   `project_id` (it is in the cloned database) and rewrites `config.yaml` (a note says so when the
   old one had settings). Then discard bd init's metadata commit by resetting to `origin/main`
   (the adopted history was already pushed), and register.

Why clone back instead of converting in place: bd 1.3.1 has no embedded-to-server migration, and
the clone is the path every other machine takes; an in-place conversion would be a second layout
to keep right. The cost is one round trip of the database over the tailnet.

**Rollback** (the output's last line prints it with the real paths): the history stays on the
remote either way.

```
bd dolt stop                                  # the new server
mv <repo>/.beads <backup>/beads.adopted        # kept for inspection, out of the repo
cp -pR <backup>/.beads <repo>/.beads           # the old database, config and PRIME.md
rm $XDG_STATE_HOME/vega/bd/projects/<key>.json # vegad stops syncing it
```

`<backup>` is `$XDG_STATE_HOME/vega/bd/backup/<key>-<unix time>`. Verified on a throwaway repo:
the restored server-mode database answered `bd ready` as before, with its old remote.

The remote database stays (the `vega` SQL user cannot drop); the Slayer drops it on titan if
wanted. A failure after step 6 names both ways out: plain `vega bd init` (clones the pushed
history) or the rollback.

Tested on throwaway repos against a local sql-server with remotesapi: embedded source onto a
just-created database (forced once, a second clone sees the same `bd ready` and project id, a
write syncs both ways), server-mode source with another remote onto a database holding part of
its history (fast-forward), foreign history (`remote_diverged`, local untouched, no backup),
missing database without the secret (`credential_missing`), rerun (only registers).
`adopt::tests::pushes_into_a_remote_database` covers the push plans against such a server.

## Sync rules (vegad)

Every 5 s vegad's scheduler (`bdsync.rs`) queues one `sync::project_cycle` per
registered clone unless it already has a queued or running job. A separate pool
runs up to four jobs concurrently. A slow transfer occupies one worker. Other
workers keep taking jobs and reporting results across ticks. If all four are
busy, additional clones wait for a free worker. Each job takes the clone lock
without waiting, reloads the registration and holds the lock through the state
write. A busy clone is checked again on a later tick.

- **Pull** every 60 s (`bd dolt pull`), then count ahead/behind with
  `bd sql` (`dolt_log('remotes/origin/main..main')` and the reverse) and **push** if ahead
  and the push retry delay has expired.
- **Local writes**: bd auto-commits every write; Dolt's chunk journal (`noms/vvvv…`) changes on
  each commit, the manifest does not. vegad stats the newest mtime in
  `.beads/dolt/<DB>/.dolt/noms`; a change triggers a count, and when ahead a pull then a push, so
  a write normally starts a sync within about 5 s. The mtime is recorded before vegad's own pull or
  push, so a write in between is never missed; vegad's own journal writes cost one extra count.
- **Never force.** A push rejected as non-fast-forward (another machine pushed between our pull
  and push) retries with a pull on the next tick.
- **Transient push errors** (including an unreachable remote or a timeout)
  put the clone in `error`. Vegad waits 60, 120, 240, then at most 300 s
  after each failed push finishes. It records the delay and earliest retry
  in `sync.push_retry`, visible in `vega bd status --json`. Neither a journal
  change nor a restart bypasses that delay. Periodic pulls and counts
  continue. If the pull or count at the deadline fails transiently, vegad
  keeps the push delay and retries on the normal pull interval. The next
  failed push still increases the delay up to the cap. A successful push or
  a count with nothing ahead clears the delay.
- **Transient pull failure**, no conflict: `cannot merge with uncommitted changes` (an agent's write
  landed between bd's `auto-commit before pull` and its merge), a remote's `http status: 400`,
  `invalid connection` (bd restarted its local server on a new port) or `pull merged nothing but the
  local branch is behind a fast-forwardable remote tip` (a peer pushed after bd's fetch). vegad
  pulls again at once, the last one by a fast-forward through bd's server
  (`bd sql "CALL DOLT_PULL('origin', 'main', '--ff-only')"`, the manual `dolt pull origin main`
  without a server restart); if that fails too, an `error` retried on the next interval, never a
  stop. A stop an older vegad recorded for one of these lifts itself (vega-lhc.111, vega-lhc.130).
- **Push through the server.** A separate `dolt push` process can stall while
  the local sql-server holds the database directory. On each attempt vegad
  asks `bd dolt show --json` for the current loopback endpoint and checks
  that it serves the registered database. It runs `dolt --host … --port …
  --user … --use-db … sql -r json -q …` against that server, using the
  clone's passwordless local account and TLS setting. It looks for `dolt`
  beside the registered `bd` binary, then on PATH. A missing executable is
  a transient error. Restore it and vegad retries automatically. Passworded
  local accounts are unsupported. The client sets `DOLT_CLI_PASSWORD` to
  an empty string to avoid prompting. An access denial stops the clone.
  The server handles any remote credentials.
  The [`DOLT_PUSH`](https://www.dolthub.com/docs/sql-reference/version-control/dolt-sql-procedures/#dolt_push)
  call pushes committed `main` and skips bd's CLI pre-push fsck. Success
  requires both exit 0 and procedure status 0. An ambiguous reply stops the
  clone without falling back to an embedded push.
- **Deadlines.** Pull gets 7 minutes and push gets 20 (10 for a new
  database's seed). Discovery may use up to 30 s of the push budget.
  The remaining time covers the SQL client and its output pipes. Timing
  out the client does not guarantee cancellation of work on the server.
  On rhea, `bd sql` 1.3.4 timed out reading a 12 s query after 10 s even
  with `BEADS_DOLT_POOL_READ_TIMEOUT=20m`. A sync push through `dolt sql`
  2.7.2 completed after a 12 s pause on a temporary remote.
  Vegad runs bd as `BEADS_ACTOR=<host>/vegad` and defaults
  `BEADS_CLI_TRANSFER_TIMEOUT` to 1200 s for bd's CLI transfers and
  `BEADS_FSCK_TIMEOUT` to 15 minutes. Explicit environment overrides win
  within vegad's outer deadlines.

## Conflicts

vegad recovers an append-only `issues.notes` conflict automatically. It reopens bd's aborted
merge against the fetched `origin/main`, inspects every conflict, and requires modified rows
with a common base. Both notes strings must begin with the exact base; the result is base +
their tail + our tail (identical full strings are kept once). Other cells must have an
unambiguous three-way result; `updated_at` takes the later timestamp, as in bd's own field
merge. Any other contested field, row insertion/deletion, schema conflict, or conflict in
another table still stops sync. No text LWW policy is used.

Resolution checks the current issue against the original row before writing, removes a
conflict only after its complete merged row is present, checks no conflicts remain, then
commits and continues the normal count/push cycle. A concurrent edit or SQL error stops with
its reason. Every failed recovery (including a declined conflict, SQL/query failure,
changed conflict set or failed final commit) calls `DOLT_MERGE('--abort')` to restore the
pre-merge working set, matching bd's pull behavior. An abort failure is included in the stop
reason alongside the original error so the UAC can inspect and recover it.


`bd dolt pull` resolves most merges itself (field-level three-way merge of issues, union of
labels, comments and events). A true conflict (the same field changed on two machines) makes it
exit 1: `merge conflicts in issues require operator resolution; merge aborted and working set
restored`. Then, and on a push failure other than the two above:

1. vegad marks the project `stopped` and syncs nothing for it.
2. Attention: a herdr notification (the inbox's list) and, if the project's UAC is registered on
   this host, mail from `tool vega-bd` with the fix.
3. `vega bd status` and `vega uac status` show the state and the reason.
4. The UAC resolves, verified on a throwaway project:
   ```
   cd .beads/dolt/<DB>
   dolt pull origin main
   dolt conflicts cat issues                     # what differs
   dolt conflicts resolve --ours|--theirs issues
   dolt commit -m "resolve: ..."
   vega bd resume                                 # vegad pushes within seconds
   ```
   A resume without a resolution conflicts again and stops again.

   `vega bd resume` without `--project` resumes only the local clone containing
   the current checkout. `--project` accepts a unique project ID or database
   (`VEGA`), or a local checkout/common-directory path. Exact ID/database matches
   take precedence over relative paths. If several clones share that ID or
   database, use the `location` column from status to select one; the others keep
   their stopped state. `~` expansion, trailing slashes, linked checkouts and the
   parent of a `.bare` repository work for local paths.
   If a sync, registration or deregistration holds the clone lock, resume
   returns `sync_busy` (exit 1) without updating the registration. Retry when
   the operation finishes. The lock orders a stop, a resume and any fresh
   rejection even when all three happen in the same second. A transfer
   timeout alone does not resolve an existing stop. Inspect the reason and
   resume once the cause is fixed.

## Status

`vega bd status` (and `vega bd`): grouped by project ID, one row per local clone:
`project,location,database,ahead,behind,last_sync,state`
(`ok`, `pending` before the first sync, `error`, `stopped`), the problems, and doctor findings.
`vega uac status` prints the same table as `beads_sync`. Counts are vegad's last ones. Both also
show vegad's git sync of the same projects ([git-sync.md](git-sync.md)).

Plain `vega bd status` starts a local doctor check as it prints each clone's
row. The checks overlap and each has a 500 ms budget from launch. The CLI
collects findings in project order without joining a blocked worker. The
budget includes metadata, path resolution, file reads and the PID check.
A timeout or an unavailable worker produces an `unknown` doctor finding.

Doctor skips missing `dolt-server-config.yaml` and `dolt-server.pid` files.
It reports `unknown` for unreadable files and skips opening nonregular files
and macOS placeholders marked [`SF_DATALESS`](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/sys/stat.h#L481).
Download the file locally and retry. A doctor finding leaves the recorded
sync state intact. `vega bd status --json` skips doctor entirely.

## Child IDs across writer clones

`bd create --parent` uses a local sequential counter. bd 1.4.0 still has this limitation
(`internal/storage/issueops/child_id.go:GetNextChildIDTx`); upstream tracks it in
[beads #4796](https://github.com/gastownhall/beads/issues/4796). Pulling immediately before
create narrows the stale window but cannot prevent collisions: clones A and B both pull
counter N, both create before either pushes, and both allocate `parent.(N+1)`. A later pull
hits an add/add issue conflict and possibly a counter conflict. The notes resolver declines
these conflicts; the UAC must reconcile the different work.

A shim-local lock cannot serialize hosts. Guaranteed allocation under the existing hierarchical
ID contract needs upstream distributed allocation or a different ID scheme; `--id` and
`--parent` are mutually exclusive in bd 1.4.0. vega does not pretend a pre-create pull solves
this race or silently change the original CLI's child-ID semantics. Until upstream fixes it,
coordinate child creation under a shared parent through one writer; other bead operations
retain the multi-writer topology.

## Claim identity (bd shim)

`shims/bd` replaces the dotfiles' `~/.local/libexec/bd-shim/bd` (spellkave sk-jay0.7.24): it sets
`BEADS_ACTOR=<host>/<worktree dir>` from the directory bd runs in, then execs the real bd, so
`--claim` (a compare-and-swap on the assignee) distinguishes worktrees and machines. Same escape
hatches: a caller-set `BEADS_ACTOR` wins, `--actor` beats both, `BD_REAL` names the binary.
Discovery skips invalid overrides, aliases, links to the current shim, and other vega shim builds.
Child PATH excludes shim directories before helpers and passthrough run. If a wrapper re-enters the shim,
the recursion guard exits 126 and suggests setting `BD_REAL` to the original binary. If the shim cannot identify its executable,
it exits 126 before consulting `BD_REAL` or PATH; invoke the original bd directly by absolute path.
These are documented P2 deviations. With `bd -C <dir>`, the selected directory supplies the worktree identity.

Internal hostname/git metadata probes have a two-second deadline; timeout kills their process
group and reaps the direct child. A failed hostname probe uses `unknown`; a missing git toplevel
leaves just the host actor. Missing git metadata suppresses hints and may prevent project detection
for the manual-sync guard below. The user's actual bd command runs without a shim timeout
and keeps its stdin and exit status. Human-readable issue output on a TTY gets OSC 8
links around bead IDs. JSON and redirected output pass through byte-for-byte.

Difference: vega's shims are agent-only (P3), so a human's shell no longer derives an actor; bd
falls back to `git config user.name` there. Agents do the claiming, so that is acceptable; a human
who claims sets `BEADS_ACTOR` or `--actor`. The dotfiles shim stays until the UAC removes it.

For a group member without a Beads workspace, mux and the bd shim resolve the
coordination project's locally registered database. The member worktree supplies
the actor and Git state. The coordination registration supplies the Dolt guard
and sync status. See [Repo groups](uac-role.md#coordination-beads-in-member-worktrees).

## Manual push and pull (bd shim)

Agents kept running `bd dolt push`/`pull` by hand in synced projects (habit, old PRIME.md files,
skills): they raced vegad, hit the fsck timeout and were rejected as behind (vega-lhc.123). So the
shim, a documented deviation from P2 like the gh shim's `gh run watch` denial, checks
`bd [global flags] dolt push|pull` (not `--help`, `--global`, `--db`, `--database`): when the
project of the current dir (or `-C <dir>`) is provisioned (`projects/<key>.json`, key as above):

- sync not stopped: exit 0 without running bd, one stderr line (vegad pushes within ~5 s, pulls
  every 60 s; `vega bd status`).
- sync stopped: exit 1 with the stop reason; the UAC resolves it (Conflicts above).

`VEGA_BD_MANUAL=1`, unprovisioned projects and every other bd command pass through with the
PATH cleanup and recursion/identification guards described above. If the project metadata probe
fails or times out, project detection returns no project and the manual-sync guard passes through.
vegad and `vega bd init` run the real bd (`Project.bd`), never the shim; the UAC's conflict
resolution uses `dolt` directly.

## Not done here

- Running `vega bd init --adopt` on vega's own `.beads` (embedded, no remote) and rally-ng's,
  and updating vega's `.beads/PRIME.md` storage section: the UAC does that after landing.
- Windows (Io): vegad and the shim are Unix-only today.


Project records use normalized fetch-remote IDs; filesystem execution retains
owner-local locations. The startup journal applies plans before workers start,
preserving per-clone stopped state, timestamps and notification causes.
Interrupted startup replays the saved plan; rollback restores original bytes
while writers stay stopped. Historical bd backups remain untouched. The UAC
coordinates preview, audit, deploy, verify and rollback: see
[the operator runbook](project-registry-cutover.md#operator-runbook-146).
