# vega in the herdr-app UI

Slice 5b of the [hc migration](hc-migration.md) (vega-0h4c.10): what vega shows in herdr-app and how the
Slayer acts on it. Decided with the Slayer on 2026-11-07. Background: the herdr TUI sidebar (machines tree,
priority-sorted agents list, vega tokens from `report-metadata`) and the former dashboard Inbox (preserved at `herdr-tui-final`).

## Remote sentinel placement (vega-nic.27)

A headed `vega mux spawn --machine <target> --cwd <folder>` starts a pane in
its own target-machine tab. Mux reuses a space on that machine with the exact
folder (including a remotely prepared worktree), or creates one. Both
`space.new` and `tab.new` use `focus:false`. Machine-local IDs from the response
become `herdr.space` and `herdr.tab` labels on `terminal.run`, with `keep:true`.
Herdr adopts labelled terminals automatically; no user `terminal.keep` is needed.
The placeholder shell is removed only after the window reports the child's pane;
if confirmation fails, it remains with a warning rather than risking the space.

The spawning host need not run the window: mux tries local `herdr-app ls`, then
saved hc machines in inventory order, observing the command-direction policy.
Remote probes use bounded `machine.exec` with direct `herdr-app` argv; commands
run on the selected window host, not automatically on the child host. Thus a
UAC on ganymede can ask the window on proteus to place a child on io or io-win.
If the window itself runs on the target, its local spaces and bare IDs are used.
The window must have the target saved under the same hc machine name; there is
no hard-coded window host and no shell dependency on Windows. Discovery targets
the default app home on remote hosts (the local CLI honours `HERDR_APP_HOME`).

Without a reachable window, or after a failed placement command, spawning still
succeeds without layout labels and prints a placement hint. A lost mutation
response is not retried on another window, avoiding duplicate spaces. Headless
remote children deliberately skip placement and discovery. Native hc parent
lineage is unchanged: the sidebar's existing parent-address tree keeps children
under the UAC even when they have panes in other spaces or on other machines.
Tests use fake hc/herdr-app only; no live layout mutations are needed.

## Profile windows (vega-0h4c.85, vega-0h4c.86)

`config/herdr-app/profiles/<name>.toml` declares `layout`, `mods`, `[settings]`,
`[shared]` seeds and `[[tab]]` groups (`name`, one or two `[[tab.terminals]]`
entries with `name`, `machine`, `argv`, optional `optional = true`). Terminal slot
names are unique across groups. Legacy flat `[[terminals]]` remains supported;
a profile cannot mix flat terminals and groups. The personal
`herdr-app.profiles` config unit resolves embedded defaults and local overrides
under `$XDG_CONFIG_HOME/vega/config`, and writes `$XDG_CONFIG_HOME/herdr-app-<name>`.
Like the other herdr-app units, it skips hosts without `$XDG_CONFIG_HOME/herdr-app`
before reading profile sources or running mod checks (only proteus uses the app).
Mod folders come from the same sources (local third-party folders are supported).
Settings overrides merge into the main settings source. Only a missing `shared.json`
is seeded with the selected layout and `frame.welcomed = "finished"`; running app
state is never edited. An existing manual home may still need its welcome dismissed.

`vega window <name>` is a `vega-window` binary in `plugins/config`. It reuses live
hc terminals by `vega.window=<name>` and `vega.window.slot=<terminal-name>`, starts
missing entries with `hc run --bg --no-parent --no-notify --on <machine>` and explicit
argv, then resolves `{ "terminal": "profile:<terminal-name>" }` layout slots to
terminal addresses. It opens/raises `herdr-app` with the profile's `HERDR_APP_HOME`
and selects that layout. Direct terminal blocks need no `herdr.space`/`herdr.tab`
labels: all homes still share hc inventory, but this window creates no shared spaces.
The main sidebar excludes terminals labelled `vega.window` from its lists and trees.

The shipped `status` profile has top tabs proteus, ganymede, io (btop), and tokens
(ganymede token-burn tui), giving each TUI the full body below the bar. io is optional:
when its labelled live slot is absent, `hc exec --on io` checks btop in its login
shell before starting; absence or an unavailable machine warns and omits that group.
Other start failures remain errors. Live slots skip the availability check.

Grouped layouts contain exactly one `id: "profile:tabs"` node. The launcher fills
that stack with stable group IDs, using one direct terminal block per slot (two
split horizontally). `vega-window-tabs` is a small top-nav mod included in the
profile's mods; it draws groups from the live layout and calls `layout.select`.
Model tabs (`tab.new`) belong to one machine's space, so layout tabs avoid shared
spaces, placeholder shells, and adopting cross-machine terminals into the wrong
core. No duplicate model tabs are created on rerun. Herdr owns active stack click
state; regenerating the same tree preserves it. The profile's keys.json derives
from the configured main keys source, remapping tab.next/prev/select bindings to
mod commands (Ctrl-Tab, Cmd-Shift-[ / ], Cmd-1..9 and ctrl-s n/p/1..9); terminal
bindings are retained. App-owned shared state is never rewritten.

Tests use temporary homes and fakes; live validation belongs to the UAC.
Closing a window leaves its terminals running; reopening reuses them. Failed starts
leave successfully created terminals available for the next invocation.

## Last-focus navigation (vega-0h4c.70)

`cmd-;` toggles the last agent, `ctrl-s shift-l` the last space,
and `ctrl-s ;` the last pane in the current tab. Press again to return (A → B → A).

`ctrl-s l` (`vega-sidebar.switch-agent`) opens the agent switcher: a dialog with
the last ten live agents in focus order (current first, with when each was last
focused), the previous one selected. Rows use the sidebar's symbols: u▲c plus the project
name for a UAC (its detail line, like other rows' name, prefers a tab name the Slayer gave over the agent's title), the harness glyph, the hc terminal name (`t1j`, as `vega mux` and `vega post` address it; searchable), and the coloured host label from theme.toml. Enter goes there, so `ctrl-s l` Enter is the
old toggle; arrows, Tab, j/k or l move; a digit jumps to that row (1 = previous);
Esc closes. `d` shows only done agents; `/` searches all live agents
fuzzily like fzf (space-separated terms in any order, each a subsequence of name,
project, space, host, tab or address; best score first; Backspace edits and leaves an empty search, ctrl-u clears; Esc closes the dialog,
since Herdr handles it before the mod). The main sidebar copy keeps the agent history and its focus times in
its localStorage, so the switcher survives a restart; the dialog gets the rows as
props, since overlays do not share module state.
Pane history includes mod panes; agent history includes qualified remote addresses
and ignores shells. Closed targets are skipped; without a previous live target the
command does nothing. The keys deliver `vega-sidebar.last-agent`,
`vega-sidebar.last-space` and `vega-sidebar.last-pane` through `nextCommand()`.

History stays in module memory, shared by all sidebar copies on herdr-app 0.1.14+,
and resets on mod reload or app restart, except the agent history (above). Renders sample focus; a 300 ms background
loop also samples because the API does not guarantee a render for every focus
change. Copies share the polling budget and only read agent inventory when the
terminal changes. Broadcast key deliveries are batched for one microtask so only
one shown sidebar acts; hidden or removed copies cannot strand a retained owner.
Popup, mail and project-window copies do not participate. Sampling never forces redraws.
Run `vega config apply herdr-app` to apply the updated mod and keys.

## Login keychain windows (vega-oiwq)

The `vega` status mod reads vegad's local `keychains.json` registry projection every five seconds
in one local read. It uses the same `XDG_STATE_HOME` as vegad, as for badges. There is no per-host
exec polling. The right side shows one monochrome lock for the focused terminal's machine (local
terminals: this host; Slayer 2026-11-10), coloured with theme
`ansi2` (unlocked), `ansi1` (locked), or `dim` (unknown). Tooltips give host, state, and `since`.
Stale snapshots and stale probe samples become unknown rather than retaining a red/green claim.
The projection reads `<host>.status.keychain` for all hosts. Samples carry their own `at`, so
inbox-only hosts such as puck appear without a `<host>.beat`. Their vegad sends an exact keychain
command to its theme control host; that private daemon validates and relays only the display
sample. Puck receives no registry write permission. Unknown inbox-only status keys are ignored.

A newly observed lock opens one global non-modal window, deduped across mod copies and restarts
by `host + since` in shared state. A click on a red lock opens it again. The mod starts an
unlabelled hc terminal on that host (`hc run --bg --no-parent --no-notify`, `--on` for peers);
it is never adopted into a tab. An existing live dedicated terminal is reused when reopening.
The window layout contains a draggable title bar with Close, and that terminal exactly once.
The title bar is a `vega` copy with `keychainTitle` props and no background pollers. The window
does not take focus automatically. The title bar shows the lock in its state colour, the host
and the state with its `since` time. The window stays until the Slayer closes it (Slayer
2026-11-10): an unlock only turns the title green; Close closes the window and kills only its
dedicated terminal. While the window is open and the host is locked, the mod
reads that host's keychain itself every 5 s (`security show-keychain-info`, through `hc exec` for
peers, one probe per host across mod copies), so the lock turns green right after the password;
a newer locked sample from vegad wins again.

The terminal explains the lock (host, why agents fail, the exact command
`security unlock-keychain ~/Library/Keychains/login.keychain-db` it runs on that host, that the
password is typed only there, without echo, never in argv), waits for Enter, then runs it with
echo off, retries on a failure after the next Enter, and on success says so and waits for the
window to be closed.

Development stays in the worktree: run `nice -n 10 scripts/check-mods.sh` and
`node --test scripts/herdr-app-mods.test.mjs`. For a live tour use an isolated `HERDR_APP_HOME`
and scratch hc core as in [slice 5b verification](#slice-5b-verification-2026-11-07), with fake
keychain data and a harmless terminal script. Never copy mods into the user's app home or apply
config from a sentinel worktree. The UAC handles deployment/config apply after landing; the app
reloads applied mod files live. Real unlock validation belongs to the Slayer in the popup.

Verification (2026-11-10): an isolated app home and hc core in the worktree's `target/` rendered
red/green locks and one popup containing a harmless waiting terminal, with no app errors. A fake
unlocked cache update closed the popup. The scratch app/core were stopped afterwards; no real
keychain was locked or unlocked. Unit tests cover repeated locks, click-to-reopen, colours,
launch/unlock races, and ignoring persisted overlay handles from a previous app session.

## Decisions

1. **`vega-sidebar` replaces the shipped `agents` mod** in the vega layout (`config/herdr-app/layouts/vega.json`).
   It starts as `herdr-app do mod.clone '{"name":"agents","as":"vega-sidebar"}'` and keeps what the original
   does: sub-agent tree from `terminals().parent`, "Needs you", click to focus. Stage 1 removes priority sorting. vega adds:
   the UAC project tree across machines (the default view, replacing the TUI "machines" tree; decision 3),
   the UAC badge, the harness glyph, mail count, hand (waiting), scale (decisions) and git state.
2. **Every vega icon is clickable on its own** (`on_click` with `cx.stop_propagation()`): mail opens that
   agent's inbox, hand focuses the agent's tab, scale opens the decision in `vega-inbox`. In the TUI sidebar
   these icons were not clickable.
3. **`vega-sidebar` is the only sidebar list (Slayer, 2026-11-07, revises "spaces mod stays").** The layout
   drops the shipped `spaces` list and the Settings / Add machine footer. The manually ordered project tree:
   one group per project with a UAC on any machine, in an order the Slayer drags (kept in the mod's
   localStorage); under it the UAC first, its sentinels as tree branches, then the project's other agents on
   any machine. Below, "Spaces": every space without a UAC, a click selects it. Rows follow the TUI symbols
   ([theme-symbols](theme-symbols.md)): status, `u▲c` only on the UAC row, the harness glyph (`✳` `֍` `✈`
   `π`) in its colour, name (a UAC row, whose project is the header, shows its tab name or else its title), git, badges, duration and the machine's `$host` label (`♆₈`) right-aligned in
   its host colour from `~/.config/vega/theme.toml`. No sentinel cog: the tree line marks a child. The
   project row carries git and the positive totals `✉ ⚖ ✋`.
4. **Decisions go to a `vega-inbox` window, not the chat.** An overlay of `kind: "window"` with `key` and
   `keep: true`, so it stays until closed and survives a restart. It shows decision cards with an answer
   input and Answer / Dismiss buttons (`vega uac answer <bead> "<text>"`, `bd close <id> --reason ...`), and
   the waiting panes, each with a click to focus.
5. **Only a new decision opens `vega-inbox` by itself,** non-modal, together with a toast whose action
   opens the window. A waiting pane does not open it: herdr-app already toasts and sounds on `blocked`, and
   the hand icon stays in the sidebar. Before building: check that an auto-opened window does not take the
   keyboard focus; if it does, fall back to toast plus badge.
6. **Notes (unread mail) are not in `vega-inbox`.** They stay a mail count in the sidebar; a click opens them.
   This keeps the noise of GitHub durandom/vega#8 out of the window.

7. **The status line is the shipped one without the palette hint.** The `vega` mod draws it in place of
   `workspace-status` and keeps its background work (badge collection, guarded vegad start, inbox auto-open); the
   former `vega · vegad running · ⚖ N` line is gone.

The `vega` mod owns vegad startup (vega-0h4c.42): it runs the idempotent `relay start` locally and, via `hc exec`, on connected hc machines. The
local start runs only when
`HERDR_APP_HOME`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME` are unset or resolve to
`~/.config/herdr-app`, `~/.config` and `~/.local/state` respectively. Scratch apps
with a private app/config/state home never start a daemon. Scratch probes must
stop every app or core they start; the mod does not own or stop the shared vegad.
The herdr TUI startup hook is unchanged.

## Space rename (vega-0h4c.48)

Right-clicking a non-UAC space row opens a small
`kind: "popup"` overlay. Rename replaces the
menu item with an input prefilled with that space's name. Only the explicit
Rename click focuses that input; input state is created in the event handler,
never during render. Enter submits a nonempty trimmed name through
`run("space.rename", {id, name})` and closes the popup. The original space ID is
kept intact, including a remote machine prefix such as `puck/sp…`. Escape closes
the popup without submitting, and a right-click does not select the space.

## Project Config overlay and views (stage 1, vega-0h4c.49)

The epic vega-0h4c.50 keeps project preferences in vega, independent of herdr-app.
`vega-project`, a second binary of the existing config plugin package, owns
`$XDG_CONFIG_HOME/vega/projects.toml` (normally `~/.config/vega/projects.toml`).
It follows the theme preferences pattern: TOML edits preserve comments and unknown keys,
missing files mean empty preferences, malformed data fails without a write, and atomic
replacement preserves file mode and symlinks. An advisory lock serializes writers.
Preferences are personal to the app host, outside the registry and project repository;
syncing the file is a future option if the app runs on several hosts.

```toml
[projects."github.com/team/repo"]
name = "My project" # empty means use the UAC's vega.project label
labels = ["work"]
pinned = true # keep the UAC visible with the Active filter

[views.Work]
labels = ["work"]
machines = ["puck"]
```

`vega project config <project-id> [--name <name>] [--label <label>]...
[--unlabel <label>]... [--pin|--unpin] [--json]` reads or edits one entry. Keys are the full normalized
remote from `vega.project-id`, never a terminal ID or short repository name.
Label additions/removals are idempotent; removal wins if both are requested.
`vega project config --json` returns `{projects: {...}, views: {...}}` in one exec.
An individual read returns `{projects: {<id>: {name, labels, pinned}}}`; absent entries have
empty defaults with pinned false, and a read never creates the file.

Right-clicking a project header or its UAC row opens a popup with a descriptor-driven
tab bar. Stage 1 exposes only Config (display name, comma-separated labels, Save).
This requires the full `vega.project-id` label; legacy UACs without that label remain
visible but cannot open Config until vegad supplies their stable identity.
Later stages add UAC, Inbox, Decisions and Notifications descriptors and renderers.
Inputs load once on opening, never autofocus, and remain editable on save errors.
Save uses argv via `exec("vega", ["project", "config", ...])` on the app host, including
for remote UACs. Escape closes. Non-UAC Spaces rows retain Rename.
The display name overrides the header's terminal project label; clearing it restores
the label. Full IDs keep same-named repositories separate; old short-name manual order
migrates only when unambiguous.

The header's All/view selector replaces the sort menu. Only manual project drag order
remains; Priority and Grouped by space modes are removed. Dragging within a filtered
view preserves hidden projects' saved positions. Unmoved projects start in stable ID order.
Views live in the same TOML file, through `vega project view <name>
[--label <label>]... [--machine <machine>]... [--json]`; filter flags replace both dimensions.
`--delete` removes a saved view. The popup selects, edits, saves and deletes views.
The built-in `all` view is reserved and matches everything; a deleted selection falls
back to All. The active view name and existing drag order are this feature's localStorage UI state;
config and view definitions are never persisted in the mod's shared/local state.
A single CLI read loads both tables at startup and every five seconds; readers retain
their last good snapshot and show errors. Reopening an overlay reads fresh preferences.

Within one dimension, selected labels/machines are alternatives (OR); across dimensions,
both must match (AND). An empty dimension is unrestricted. Machine keys are hc names;
`local` denotes the app host. Machine filters select the UAC's machine for a project group,
keeping its sentinels and associated spaces together across machines. Those rows inherit
their UAC's labels, including children linked only by parent. Unassociated spaces use
their own machine and have no labels: All shows them, a label-filtered view hides them,
and a machine-only view shows those on a selected machine. Filtering also applies to
the collapsed rail and keyboard navigation.

## Data path

- **Per terminal:** vegad writes the tokens it reports to herdr today (`report_metadata`,
  `plugins/post/src/main.rs`) as hc labels on hc terminals: `hc label <t> vega.notes=1 vega.waiting=...`
  (`key=` removes). The mod reads them from `terminals()[i].labels`; `render()` runs again on every change,
  plus the inherited 30-second timer for duration displays.
- **Decisions and waiting panes:** the vegad badge file `$XDG_STATE_HOME/vega/badges/v2/<project>.json`,
  extended with the decision texts (bead id, title, question, project). The mod watches the folder with
  `watchFolder()`.
- **Answers:** `exec()` of the vega CLI, JSON where a command needs to return data.

## Retired TUI UI

The dashboard and path menu were dropped by decision vega-0h4c.11. Their plugin
crates and TUI config are removed; the inbox, sidebar and project window are the
supported UI. The old implementation is preserved at `herdr-tui-final`.

## Limits of herdr-app mods

- Toasts take one click action and no buttons, hence the window.
- No tree component: tree lines are drawn as the shipped `agents` mod does.
- A mod cannot stream `hc events`; `terminals()` and `watchFolder()` cover what vega needs.

## Slice 5b verification (2026-11-07)

A scratch hc core (`HC_SESSION=vega5b`, `XDG_RUNTIME_DIR=/tmp/hc-5b`, PID 64837,
versus user core PID 92972) and a separate `HERDR_APP_HOME` tested a focused mod
opening a kept window overlay. Its focus handle stayed focused before and after
opening (`{"before":true,"after":true}`). The implementation therefore auto-opens
windows and never focuses answer inputs automatically. The agents clone was made
with `mod.clone` in that scratch app; no user app config was changed.

Badge schema 2 retains its counts and adds `decision_texts` (id, title, question,
project) and `checkout`. An unavailable bd retains the last decision texts; an
empty successful list clears them. The UI ignores snapshots over 60 seconds old.
Answers use the recorded checkout, independent of the app's current tab. Dismiss
uses the entered text as the mandatory close reason. Agent mail opens a separate
read-only archive (`vega post log --pane`); notification counts open `vega post notes`.
Neither acknowledges an agent's mail.

## Remote machines (vega-0h4c.26)

The status mod reads one local badge cache every 15 seconds. vegad publishes the
host's v2 rows through the registry and mirrors peers under
`$XDG_STATE_HOME/vega/badges/remote/<host>/`. The folder supplies the source
machine. The mod uses its local `hc machine ls` inventory to show rows only
for connected machines, skipping paused and known Windows machines. When the
inventory command fails or times out after 12 seconds, the mod uses the last
successful list. Badge reads start no remote commands.

A failed source keeps its last good rows until their original timestamps are
more than 60 seconds old. The status line shows a short error after three
consecutive failures for that source (decision 7). Empty successful snapshots
clear their old rows. Hosts need synchronized clocks. Inbox-only hosts with a
configured badge relay supply counts and waiting-pane details. Their decision
cards and checkout paths stay on the source host (see [vegad](vegad.md#badges)).

Rows carry the source machine independently of project ID; decision seen/input/result
keys include that machine, so identical project and bead IDs on two hosts do not
collide. Remote hc waiting IDs become `hc:<machine>/tN`, and focusing uses the
qualified hc address. Legacy TUI waiters are not presented as hc terminals.
Group totals match both machine and project.

Answer and Dismiss run through `hc exec --on <machine> --cwd <recorded checkout>`
on that machine, passing program and arguments without a shell. The transport
decodes hc's base64 stdout/stderr and inner exit code; an outer success does not
mean the decision command succeeded. Local answers retain their existing execution
path. No remote checkout is opened locally. After merge/apply, verify that a new
remote decision opens the inbox without stealing focus, its answer reaches the
remote UAC, and a remote waiting card focuses its terminal.


## Live-tour polish (vega-0h4c.24)

Project groups use full `vega.project-id` keys, with display names or short project
labels in headers. Legacy short labels join a UAC only when unambiguous.
A listed child appears only in its visible ancestor's tree,
including children with panes in another space. A child whose ancestor is absent
remains a top-level row. Project totals omit zero values.
Existing terminal pin labels do not change the manual project order. Listed
children remain under their visible parent regardless of those labels.

vegad first resolves the foreground cwd. If no project resolves, it uses that
terminal's space folder from the local core's `herdr-app` document (`doc.get`),
without asking the desktop app or inspecting remote paths; never for a terminal
whose foreground is its own launch shell (hc keep's recovery shell after a reboot).
A UAC claim's pane takes the claim's project over either. Project
attribution never replaces a resolved foreground project with the launch or space
folder: an agent in rally-coach launched from a vega shell stays in rally-coach.
Own-terminal metadata likewise prefers `foreground.cwd`, falling back to `cwd`.
Local-only project
names come from the identity's source/common-directory path, treating `.git` as
its parent repository, so gate clones and linked worktrees share a name.
New launches also retain their harness kind independently of the displayed glyph.
`vega.harness` keeps the raw launch kind; vegad replaces `vega.kind` with the
theme's display glyph, so the two labels can differ after metadata refresh.

Mail windows render read-only message cards from `vega post log --json` (an object
with `total` and newest-first `messages`, full text and a boolean `read`).
Notification windows consume the existing newline-delimited `post notes --json`.
Neither changes acknowledgements. Empty archives and errors remain explicit.

The sidebar mod handles Ctrl/Cmd-clicks on `vega-bead:<id>` links from agent Markdown
and the bd shim's OSC 8 terminal output. It checks the clicked terminal's checkout,
then matches the Beads prefix against checkouts from `vega bd status --json` and
project badges no older than 60 seconds. It prefers the clicked machine and uses
the shared Beads store to identify linked worktrees. A prefix shared by separate
projects requires clicking from the intended checkout.

The link opens the project's Board in the same window as the footer's Beads
segment. The Board reads `bd show <id> --readonly --json` in the resolved checkout
and displays an expanded Linked row with its status, including for closed beads.
It highlights the matching row if it also appears below. The × beside Linked
clears the pin, and clicking another link for the same project replaces it. Invalid
or unresolved links show a toast. A failed bead lookup appears in the Linked section.
Click the link again to retry that lookup.

The inbox closes itself on refresh when its selected project has no decision
cards and no live waiting panes. Unrelated projects do not keep a filtered window
open; an in-flight action prevents closing. Successful Answer/Dismiss removes its
card immediately and closes the last one without waiting for vegad. This is local
to the window; reopening can still show an answered bead until its UAC closes it.
Completed cards use the same machine/project/id keys as inputs and results, so
answering on one machine leaves another machine's identical bead ID visible.
Remote transport or inner-command failures keep the card open. Waiting panes
retain their qualified machine address, and positive group totals still match
both source machine and project.

For local worktree spawns, mux checks the configured app socket and reads the shown
space once. Without a local app binary, socket or window, it starts the ordinary hc
tab in the caller's space with cwd set to the worktree, preserving the brief, labels
and parent link, and prints one stdout placement line. `--machine` worktrees run wt
and trust preparation on the target; they always use the ordinary remote tab path,
without copying local app space IDs. An available local app keeps the new-space path.

`space.new` creates a shell before mux starts a worktree agent. It also shows the
new space, so mux reads the shown space (`herdr-app ls`) first and selects it again
afterwards: a spawn must not take the person's screen. When reading or reselecting
fails, mux warns on stderr and keeps the spawn; only the screen differs. New launches link
that exact placeholder and worker with ownership labels. `mux close` removes the
placeholder only when the space has no other live terminal and its foreground
has not changed to another program; normal app reconciliation then removes the
empty space. Old spaces without ownership labels stay untouched for user-led live
cleanup. No worktrunk hooks or badge schema changes are involved.

The Slayer kept decisions limited to projects with a claimed UAC (item 6:
decisions belong to the UAC) and kept the existing Git tooltip (item 8). The
toast-position upstream request is drafted only in the bead notes.
## Overview CLI data sources (vega-0h4c.50.4)

The Overview tab calls `exec("vega", [..., "--json"], {cwd, on})` in the selected
project checkout on its source machine. Each command emits one object with
`schema: 1`; errors use `{error: {code, message, hint}}` and nonzero exit codes.
TOON remains the default. Retain unavailable/unknown values rather than turn
them into zeros. No mod changes belong to this backend slice.

| argv before --json | Data | Scope |
| --- | --- | --- |
| `notify list --project <id>` | `asks`, `registry_error` | Open asks for exact project; no acknowledgement |
| `ci --project <id>` | `watches`: target, state, verdict, failed_checks, watchers, head, polled, error | Target host/repo; JSON defaults to cwd project |
| `capacity` | `windows`: provider/window/scope, left/used percentages, binding, reset/forecast seconds, age/stale, override, warns; source/ledger errors | Selected machine's accounts |
| `bd status --project <id>` | `projects`: location, state, last_pull/last_push, conflict, sync details | Provisioned local clones of exact project |
| `uac` | `agents`, receiving-host mail `grants`, `unreachable`, `registry_error` | Cwd project and group; no caller pane required |

Plugin READMEs document nullable fields and units. Lists are arrays even when
empty. IDs are full normalized project identities. Timestamps use Unix seconds,
durations seconds, percentages numbers. Capacity cover includes planned resets
and overrides. Capacity rows additionally have `account_id`, `credits` (fresh
flags, exact decimal balance, Unix observed_at; otherwise null), and `on_credits`.
A thin binding window on spendable credits keeps its quota percentages and sets
`on_credits: true`, `warns: false`. Missing/stale credit data stays unknown;
provider credit units must not be rendered as USD (vega-lweq).

## Inactive sidebar sessions (vega-0h4c.63)

The **Active** toggle beside the view selector hides idle (grey ring) and unknown/no-status
sessions. Working, blocked and done sessions stay: done is unread completion news, including
sub-agents. `kidStatus` preserves done as a blue dot like the tabs and maps error to blocked.
Done counts as unread only while the terminal's `turn` is past its `herdr.seen` label (what
herdr-app's tab bar uses); a seen done reads as idle (`seenDone`), for top-level rows and
sub-agents alike, in the glyph and in the filter. The
focused terminal's agent also stays, even when idle. This filter applies within the selected
label/machine view, and does not change that view.

A UAC stays when it is active itself or has any active live descendant. Only active descendants
are shown beneath it; active grandchildren are promoted past hidden idle parents, with tree
connectors rebuilt for the visible rows. Spaces without a UAC use the same per-agent rule.
Project and space groups with no remaining sessions disappear unless the project is pinned.
Worktree placeholder shells and exited descendants remain excluded. Folds still control expansion; folded rows do not
increase the inactive count.

Each project header has a small needle pin: dim when unpinned, theme accent when pinned.
Its click toggles the pin and stops propagation, as does its left mouse-down, so it does not
fold or drag the header. Pins live in vega project preferences (`projects.toml`, `pinned: true`),
not localStorage. The sidebar reads `vega project config --json`, writes
`vega project config <id> --pin|--unpin --json`, then refreshes; failures use the config error line.
A member project's pin pins its whole coordination block: the header's pin then shows
dimmed in the accent colour, its tooltip names the pinned member, and a click unpins that member.
With Active on, a pinned project's group and UAC remain even if idle or without status; idle
sub-agents and other idle agents still hide. Pins respect the current label/machine view and
do not retain projects outside it. Retained pinned UACs do not count in `N idle hidden`.

The toggle defaults off and uses shared state `vega.hide-inactive`, mirrored into each sidebar
copy's `localStorage` key `hide-inactive` as `true`/`false`, with that copy as the restart fallback,
like `vega.view`/`active-view`. A dim `N idle hidden` line counts sessions removed by activity
within the current view, including unknown sessions, excluding UACs retained as context and
the focused agent. Clicking the line disables the activity filter. It remains available in the
narrow rail too, where active descendants remain navigable.

## Project window, status line and sidebar badge (vega-0h4c.50, built live)

Each place has one job: the sidebar navigates, the status line shows the focused project's
context, the project window holds details and actions.

- **Project window** (`vega-sidebar`, overlay kind `window`): opened by right-click on a UAC
  project header, its settings icon, its summary badge, or a status line segment. No terminal
  block inside: a terminal rendered in the window and in its pane at once jitters; agent rows
  focus the terminal in the main view instead (`pane.focus`). The title bar is not
  propagation-stopped, so pressing it drags the window. A pin toggle switches between
  pinned (key `vega-project-<project id>`, one window per project) and follow (key
  `vega-project-follow`; each second the window reopens in place on the focused terminal's
  project, keeping the tab). The window owns a focus handle so Esc closes it.
  Two title-bar icons grow and shrink the window one step through Normal (640 px × 70%), Wide (60% × 80%), and Near full (90% × 90%); each is dimmed at its end.
  It reopens the same key with the active tab and linked bead. Herdr's persisted shared
  state carries the viewer's preference across the footer, sidebar, and bead link handler.
  Each opener mirrors the preference in its own localStorage and uses it as a fallback.
  The sizing helper lives in `vega-sidebar/project-window.js` and is also staged in the
  `vega` mod directory because Herdr resolves imports within each mod. Remove the toggle
  when [herdr-app #353](https://github.com/herdrdev/herdr-app/issues/353) ships native resizing.
  Tabs: Overview (UAC, needs-you tiles, beads counts, sentinels with beads, CI watches,
  capacity bars), Board (linked bead and expandable in progress / ready / blocked rows from `bd`),
  Decisions (answer via `vega uac answer`, dismiss via `bd close --reason`), Asks
  (`vega notify list --json --project <id>`, read locally for every project because the list
  comes from the registry; Ack and Resolve run `vega notify ack|resolve <host>=<id>`, which
  reach the origin host over NATS; Go to pane focuses the asking terminal), Notes
  (`vega post notes --json` for the project or the UAC pane; mark read / clear with `--upto`),
  UAC, Config. Remote projects run `bd` and `vega` through `hc exec` on their machine, as
  vega-inbox does. Reads poll every 15 s and redraw only when the data changed.
- **Status line** (`vega` mod): after machine, branch and agent count, segments for the focused
  terminal's project: name with decisions, asks and notes; beads in progress and ready; CI;
  the capacity of the focused agent's provider (claude, codex, zai for pi); beads sync. Each
  segment opens the project window on its tab. Local projects only for asks, beads and CI.
- **Sidebar**: one summary badge per project (decisions + waiting + notes; blocked colour when
  a decision or a waiting agent is in it). A click opens the most urgent view: Decisions, the
  waiting pane, else Notes. Agent rows keep per-agent signals only (mail, waiting, git).
- **Labels and views**: the Config tab edits a project's labels as pills (Enter adds, the
  pill's ✕ removes, both save at once through `vega project config`). Sidebar project headers
  show up to two label pills; a click sets the ad-hoc view `label:<name>`, a second click goes
  back to All. A saved view matches `all` (a chosen label and a chosen machine; empty
  dimensions match everything) or `any` (a chosen label or a chosen machine: everything on puck
  plus label vega), set by `vega project view --match` and the popup toggle. The active view lives in shared state `vega.view`, because `localStorage` is per
  mod copy and the filter popup is another copy; the sidebar mirrors it into its own
  `localStorage` (key `active-view`) to keep it across restarts. Saving a view shows it.
- **Waiting on you**: the Overview lists the badge row's `waiting_panes` under the tiles with
  Go (focus) and, for `silent` and `asking`, Dismiss; the vegan inbox offers the same Dismiss.
  Dismiss runs `vega mux dismiss <pane>` on the badge row's machine (the parent's vegad host,
  through `hc exec` when remote, pane unqualified to `hc:<pane>`). A live dialog (`input`) and an
  open ask (`unanswered`) are not dismissable (vega-0h4c.56).
- **Inputs in the project window** sit in `inputBox`, which stops the left press: the window
  refocuses its own handle on every press (for Esc) and would take the focus from the input.
- Colours come from theme tokens only (working, blocked, done, idle), for light and dark.

## Vega settings window (vega-idc8)

The gear beside **VEGA** in the expanded sidebar header opens a keyed
`vega-sidebar` window (`vega-settings`, `globalConfig: true`), even with no project
or terminal selected. It has Models, Windows and Theme sections. Its own title bar
has a close button that stops mouse-down propagation; Escape closes it too.
The title bar drags the window, and content controls keep their presses.
The settings copy creates no inputs and starts no polling timers. Each section
loads on selection and has an explicit Refresh control; mutations refresh Models.

Windows reads the profile list from `vega window` (named text rows with applied
status), including unapplied profiles. Applied rows offer Open, invoking
`vega window <name>`, and Edit tabs, opening the existing `vega-window-tabs`
config dialog with that profile. The dialog retains its diff, Promote and Reset
behavior; opening the settings section itself starts no windows or terminals.
Unapplied profiles are labelled and have no live actions. The
`herdr-app.vega-window-tabs` config unit installs the existing tab mod and its
assets into the main app home too, so its dialog can open from settings.
Apply that unit alongside `herdr-app.vega-sidebar`, or apply the herdr-app group.

Theme displays the full read-only `vega theme` status (there is no JSON form),
including OS/preference/due/applied mode, tool drift and every Claude pane's
applied, pending or failed delivery with its reason. Reads and action errors
appear inline, retaining the last successful snapshot. Refresh requests new data;
there is no background theme polling or automatic theme mutation.

### Estate and project Models (vega-aysa.2, vega-idc8)

The settings window owns the fleet-wide Default and per-host groups, read and
edited on the app host. It consumes `vega lanista hosts --json` (`{rows: [...]}`),
from the app host home (avoiding the sidebar process checkout's project pins),
without filtering by connected hc machines: inbox-only hosts such as puck remain
visible. Each host group lists seat, lane and tier, effective model, source
(host/default/global) and expiry.

The Default group is independent of host/project overrides: one read-only
`vega lanista pin <lane> --tier <tier> --default` per unique seat/lane/tier reads
its model, source and expiry. That command currently prints named text fields.
Pi is omitted from Default because the CLI rejects pi default writes; use zai's
default cells for its fallback. Host pi cells still offer only their own allowlist,
even when the displayed effective model is inherited from zai.

Choose model opens an inline dropdown containing only the row's `allowed` models.
Selection runs `vega lanista pin <lane> --tier <tier> --host <host> --set <model>`;
Reset substitutes `--clear`. Default actions substitute `--default` for `--host`.
Nonstandard seats add `--seat <seat>`. Commands use argv without a shell. Controls
stop left mouse-down like `inputBox`, preserving the window's focus handling.
All colours use theme tokens. CLI stdout errors, stderr errors, launch failures,
and parse failures appear inline; failed host reads retain the last good snapshot.

The project window's Models tab contains only Project overrides. It deduplicates
seat/lane/tier cells, reads effective project resolution and edits pins with
`vega lanista pin` without `--host` or `--default`, in the project's recorded
checkout (through the existing remote checkout helper when necessary). It shows
the inherited source until a project pin is set. New project pins explicitly use
`--until never`; Reset clears only the project pin and restores inheritance.
A missing checkout produces an inline error rather than falling back to the app
process directory.

The estate snapshot and project snapshots use separate shared keys (`vega.models`
and `vega.models.<project-id>`). The mutation guard uses `shared()`/`setShared()`
so copies cannot submit simultaneous edits. Reads run when Models is selected,
on Refresh, and after each action; the existing project-only 15-second refresh
also reads project pins while that tab is selected.
`node --test scripts/herdr-app-mods.test.mjs` covers rendering, independent defaults,
puck, allowlists, exact estate/project set/clear argv, pi omission, refresh,
inline errors, the gear/close controls, profile actions and theme delivery status.

### Status tab management (vega-0h4c.87)

Rechecked the installed `herdr-app --skill`, `AGENTS.md`, and `commands` on
2026-11-13: native tabs still belong to a space on one machine; composition
terminal blocks are not model panes. Keep the layout stack and `vega-window-tabs`
mod for cross-machine groups and existing window/slot labels. Use native input
widgets and the shipped tab bar's press/release reorder interaction.

Local changes live in `$XDG_CONFIG_HOME/vega/windows/<profile>.toml`: added tabs,
display titles, ordered stable IDs and hidden repo tabs. Closing hides a tab and
leaves its terminal alive for reuse. Reset discards this overlay. Promote writes
the effective profile into an explicitly selected vega checkout as an uncommitted
change; it does not apply, install or commit it.

### Stock tab bar fork and profile diff (vega-0h4c.89)

The status bar now forks herdr-app 0.1.15's stock `tabs` mod render tree in
`vega-window-tabs/tabs.js`; `UPSTREAM.md` records source hashes and adapter
differences for rebasing. Keep stock pill dimensions, active close, program icons,
scroll tracking, window controls and pill-level double-click rename. The old
label's nested click handler competed with the enclosing press/release gesture;
the fork uses stock's passive title. Drag state uses stable group IDs, and drop
positions use the full effective profile order, since an optional group without
a running terminal is missing from the visible layout but still in the profile.

Config uses the stock `changes` line-numbering and virtualized diff viewport,
extracted into `diff.js`. `vega window show` adds a unified `diff` from canonical
applied repo profile to effective profile, so formatting alone is not a change.
This is the same applied base checked by Promote, not a read of an arbitrary
checkout. Reset refreshes the view to “No local changes”; Promote keeps the diff
until the reviewed profile is installed/applied and the local overlay reset.


## Services right panel (vega-0h4c.95)

`vega-services` is its own column (`services-dock`, 260 px) right of the
Files/Changes panel and always open, like the sidebar on the left; the Services
button in vega-tabs only hides and shows that column. Apply its new `herdr-app.vega-services` whole-folder config unit before
the layout; no shipped layout or mod is edited in place. The original small
implementation and prior-art licenses are documented in its UPSTREAM.md.

A "Browsers" group (vega-nic.19) joins the panel from one local
`vega browser ls --json` per refresh (first show and manual Refresh, no timer):
sessions with their colour dot, owner pane/project, headed/headless, age and
state, plus loose browser processes no session claims (listed without a close).
Project-scoped sessions follow the panel's focus filter; unowned ones always
show. Close is a two-step confirm running `vega browser close <session>` only.
The same rows are published as shared state `vega.browsers` for the sidebar's
agent-row browser dots (colour per session, up to three plus a count), so the
sidebar never reads browsers itself; the payload is part of its render model's
input signature. Colours and the headed-window mark come from vega-browser
([browser.md](browser.md), phase 2).

On first show and explicit Refresh it snapshots listeners (`ss -tlnpH` on Linux,
`netstat` plus libproc on macOS, since `lsof` hangs on SMB mounts; Windows is skipped), parent PIDs and listener cwds through `exec` on each space’s hc
machine. Python 3 plus ps and ss/lsof are required there. The panel groups by
`vega.project-id` (a UAC’s label wins within its space), space and machine.
Every project is listed with a count; the focused project is expanded and
highlighted (its focused space's sub-header too), others are collapsed, and a
focused live `vega.role=uber` terminal expands all. A click on a project header
overrides that until focus returns to the project. One line per service (status
dot, name :port, Forward/Stop), details in the tooltip; scan errors are one grey,
expandable line.
The helper's `classify` tags each listener from its argv only (kind, detail, a URL
scheme an app handles, the owning .app bundle on macOS). A click opens HTTP(S) in
the browser, database schemes with `open` (copy plus a toast when no app handles
it), brings a local app forward for CDP and other app-owned ports, else copies.
Project resolution follows sidebar identity rules: full IDs, unambiguous legacy
names, UAC space labels and live ancestors. An unresolved focus shows only
registrations with no resolvable project in the labelled global group.
Herdr's live focus renders update the filter without timers or rescanning. Owned
forwards survive a scope switch and become visible again with their project.
Attribution follows PID ancestry to a live terminal, then the most specific pane
or foreground cwd, excluding root/home and ambiguous equal matches. Unregistered unattributed
listeners and listeners bound only to a specific non-loopback interface are omitted.
Unregistered identities include PID and machine; registered identities use host/port.

Forward is explicit, or started by clicking a remote web URL. The app host and
SSH destination must be known private hosts (proteus, ganymede, io/io-wsl, titan);
puck, unknown aliases/IPs and command
transports are read only. This preserves the private-to-corp direction rule in
hc-migration.md; it never gives a corporate app a private tunnel. Refresh never
starts a forward. Each panel owns private SSH control sockets under `/tmp/vega-services-UID`,
uses strict existing host-key trust and batch authentication, binds only local
127.0.0.1, selects an ephemeral local port for unregistered listeners and retries bind collisions.
Registered services use same-port binds; a conflict is an error rather than a random-port fallback. Nothing
changes the remote listener’s loopback binding. Stop targets only its socket.
Close marks the owner closed before serializing cleanup, covering an in-flight
start too. The app’s close hook is best effort (250 ms); exec cleanup already
launched continues, but forced termination/crash can leave a tunnel. The private
owner tombstones are tiny and remain in /tmp to reject late starts. There are no
hc terminal creations or global process-pattern kills. Hiding the side stack
keeps the panel alive: use Stop, switch layout or quit to tear it down.

Manual Refresh identifies HTTP and HTTPS with loopback HEAD requests (400 ms per
attempt, at most eight listeners concurrently). TLS verification is skipped only
for protocol identification; opening still uses the browser's normal validation.
Unrecognized services retain `tcp://` addresses; a slow/nonresponsive web service
may need another Refresh. There is no periodic health polling or redraw timer.
Clicking a local web URL uses `cx.open_url`; a remote private web URL awaits its
forward then opens the forwarded localhost URL, preserving scheme/path/query.
Existing forwards are reused, repeated pending clicks ignored, and failures stay
inline without opening the unreachable remote URL. Puck/unknown targets and
non-HTTP addresses (including socket addresses supplied as rows) use
`cx.write_to_clipboard` and a 1.8-second confirmation toast; clicks never forward
these addresses. Explicit Forward/Stop remains available for private TCP services.
Refresh failures show per machine; a vanished listener with an owned
forward stays visible with Stop. Refresh also checks the owned SSH masters and
drops dead forwards. Authentication and bind errors stay inline.

Live trial after the UAC installs/applies the three units: on ganymede open the
spellkave UAC space and run `just spire` (127.0.0.1:5187). In proteus’s vega
window focus spellkave, choose Services, Refresh, then click the ganymede :5187 URL.
The displayed ephemeral localhost URL reaches Spire without exposing its remote
listener. Stop removes it; a second forward followed by layout teardown exercises
cleanup. This sentinel only used fake tests, never started that live flow.

Registered services use host/port identities, retaining titles and owned forwards
across listener restarts. New registrations persist the registering checkout's
canonical project and cwd. That owner wins over live ancestry, including on fleet
scans (`exec` on ganymede runs the same helper and carries ownership fields).
Legacy entries fall back to PID/cwd attribution; only unresolved project owners
appear in one Global services (owner unknown) group. Re-register from the owning
checkout to migrate old entries without requiring an agent pane to stay alive.
Agent-browser daemons, Chrome/Chromium and their descendants are excluded from
Services even with Show agent ports enabled; Browsers owns their display. A still-live registered process without
a listener shows Stopped. Rows independently label running/forwarded/stopped,
host, and remote port versus local forward; only owned forwards offer Stop.

`vega service register --port 5320 --also-forward 8367 --title "Classic app"`
adds a dependency bundle (repeatable extra ports). One Forward owns one SSH master
with multiple loopback binds; one Stop closes all. The primary process controls
registration lifetime, dependencies may start/restart independently. Registered
services default to same local ports to preserve embedded URLs; the panel labels
the bundle ports. Preflight checks every local bind and SSH catches bind races.
No forwards start during registration or Refresh.

## Sidebar pins and saved views (vega-0h4c.100)

Right-click any expanded agent row (including children and the Über row), or a
compact rail row, to open a pointer popup with Pin/Unpin. UAC agent menus also
include Open project window; project headers retain their existing right-click
action. The popup stops propagation and closes on selection or Escape. It reads
the terminal's live `herdr.pinned` label and writes only through
`run("terminal.pin", {terminal, pinned})`. Pins belong to the terminal, survive
sidebar reloads and disappear when the terminal ends. A small themed pin marks
pinned rows. Pins keep idle agents visible under Active, including nested agents;
existing folds still apply. There is no additional pin store or redraw timer.

The view editor's Respect pins toggle is saved with the label/machine filters in
`$XDG_CONFIG_HOME/vega/projects.toml` as `views.<name>.respect_pins`.
`vega project config --json` returns it, defaulting to false for old views;
`vega project view <name> --label … --machine … --respect-pins` enables it.
View writes replace the whole view, so omitting the flag clears the option.
All and ad-hoc label views retain their existing semantics.

An opted-in view admits pinned projects and their members despite its label or
machine filters. An individual pinned agent admits only itself and the project
context needed to reach it; unrelated siblings in an excluded project stay
hidden. View eligibility is computed before Active eligibility, so pins do not
bypass a strict view unless Respect pins is enabled. Active still hides idle
unpinned agents within pinned projects. Fake-host tests exercise menu actions,
markers, nested/remote agents, compact rows and combined view/Active filtering;
CLI tests use temporary preference paths. Live deployment remains a UAC step.

Repo groups render as one sidebar block under the coordination project's single
UAC row. Membership comes only from `vega.group-members`, a JSON array of
canonical project IDs published by the owning vegad from its ordinary UAC claim
records on each metadata refresh. This reuses routing records without a UI
registry query or timer; release clears the label. Only live UAC terminals
participate. A member with its own live UAC keeps its own top-level block.

Within the group, members appear as indented subheaders only while they have
visible live agents of their own, with those agents below. Empty members and
members with only plain terminals have no subheader. Each member retains its
name, labels, project-window action and attention badge; attention comes from
that project's badge on the shared UAC host, never coordination totals. Member
headers do not copy the coordination project's name or git status. The UAC row
appears once, including when needed as context under Active or an individual
agent pin; selecting it highlights only that row.

Drag order and project pin controls belong to the top-level block. A view
matching the coordination project or any member admits the block, including
matches on remote member agent hosts. Existing member project pins also apply
to the block. Respect pins still governs whether project or terminal pins cross
a saved view boundary; an individual pinned terminal admits only itself and
the group context, while a project pin admits the block's agents. Active still
hides idle unpinned member agents. Folding the coordination header hides all
members; a member subheader can fold its own rows without changing block order.

## Sidebar render diagnostics (vega-0h4c.104)

Even with the cached derivation (vega-0h4c.103) herdr-app still sometimes
replaces the vega-sidebar with "This view could not be re-rendered; showing
last good … interrupted" (the engine aborted `render()`, most likely its time
budget) or "The sidebar could not be loaded" (module/init failure). An
interrupted render cannot log itself, so `main.js` keeps breadcrumbs in module
memory (shared by all copies, no I/O on the render path): the render or init
in flight records its kind (`render:`/`init:` plus the copy kind:
main, mail, attention, project, views, space-menu, agent-menu, settings), the
current phase (`signature`, `derive` with the coarse buildModel phases
`derive:trees`/`derive:order`/`derive:rows`, `elements`) and timings, plus the
input sizes it has reached (terminals, agents, panes, spaces, badges,
projects, signature length, view, Active filter).

The next render or init that begins while a breadcrumb never finished records
an `interrupted` event (last phase, ms spent in it, ms since start, phases so
far, sizes, which copy detected it). A wrapper around `init`/`render` records
caught exceptions (`exception`, with phase, ms and error; it rethrows so
herdr-app behaviour is unchanged) and renders slower than 10 ms (`slow`, with
the phase breakdown). Module evaluation records one `load` line.

Events flush asynchronously via `fs/promises` (never awaited on the render
path, never during `herdr-app check`: `checking()`), rate-limited to one write
per 2 s, at most 100 pending lines, into a ring file capped at 128 KiB
(trimmed to 64 KiB, oldest lines first):

`~/.config/herdr-app/data/vega-sidebar-diagnostics/render-log.jsonl`
(`$HERDR_APP_HOME`-relative; JSON Lines, one event per line).

The path is app data, not mod code: `vega config apply` replaces the whole
`mods/vega-sidebar` folder, but never writes under `data/`, so the log
survives updates. Findings recorded with the bead: herdr-app keeps a "last
good" render only in the window and surfaces load errors (files and mods) in
`herdr-app status`'s `errors` array — readable, but the mod does not exec it
per load; `console.log` goes to tracing under the `gpui_shell::script` target,
gated by `RUST_LOG` on stderr, and is not persisted anywhere by default, so
the ring file is the only durable record. Tests use fake `fs` in the vm
loader: detection, phase wiring, exception/slow recording, rate limiting and
the ring cap.

### Unspaced cross-machine children (vega-nic.25)

The sidebar merges live core agents from `terminals()` into the native `agents()`
rows during cached model derivation. Remote hc spawns intentionally have no
`herdr.space`: source-host space IDs cannot identify destination-host spaces.
Core status plus harness/program/report evidence supplies an agent row without
adopting a pane. Native rows win on address; existing project labels, group
claims and ancestor project/space resolution decide placement. The same view,
Active and pin filters apply, and input changes invalidate the render cache.

## Terminals panel for machines without the vega layout (vega-c8oj)

`vega-terminals` lists every live hc terminal the app sees, grouped by space, and
the ones without a space (started with plain `hc run`, so no pane anywhere) on
top with Peek (`terminal.show`) and Open tab (`terminal.keep`). It is a standalone
mod for app installs on the stock layout (io-win): `place: right` docks it once,
and a palette entry ("Terminals (all hc sessions)") opens it as an overlay. No
vega config unit deploys it yet; it is copied with `hc file write --on <machine>`.
