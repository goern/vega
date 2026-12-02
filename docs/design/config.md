# vega config: vega owns agent, herdr-app and dcg config

Status: accepted
Date: 2026-10-15
Bead: vega-lhc.107 (Slayer decision 2026-10-14)
Parent: [repo-layout.md](repo-layout.md); builds on [theme-symbols.md](theme-symbols.md),
[skills-management.md](skills-management.md)

## Context

The coding agents' config came from three places: chezmoi (instructions, output styles, two skills, a
`run_onchange` script that merges portable keys into Claude's `settings.json`), `scripts/install-cli.sh`
(the shim activation in Claude's and pi's settings), and vega plugins (`vega mux hook install`,
`vega skills lib sync`). Two writers for one file drift: on proteus, chezmoi still
manages `~/.claude/skills/git-assisted-by/SKILL.md` while `vega skills lib sync` replaced the directory
with a link (`chezmoi status`: `MM`). The decision: all coding-agent config leaves chezmoi and is
written by one vega plugin, `vega config`, from sources in this repo. `vega deploy` applies it on every
host.

## Units

A unit is one target file (or a small set of files of one kind) with one ownership rule. Unit names
select units on the command line; `hooks` and `instructions` are groups. Sources are paths relative to
`~/.config/vega/config/` (local) or the repo's `config/` (default); see "Sources".

| Unit | Target | Ownership | Source |
|---|---|---|---|
| `dcg.config` | `$XDG_CONFIG_HOME/dcg/config.toml` | whole file | `dcg/config.toml` |
| `pi.dcg` | `~/.pi/agent/extensions/dcg-guard.ts` | whole file; in `hooks` group | `pi/extensions/dcg-guard.ts` |
| `dcg.packs` | `$XDG_CONFIG_HOME/dcg/packs/<name>.yaml` (also `.yml`) | whole file each; other live packs untouched | `dcg/packs/` |
| `claude.md` | `~/.claude/CLAUDE.md` | whole file | `instructions/*.md`, parts per agent |
| `codex.md` | `~/.codex/AGENTS.md` | whole file | same |
| `pi.md` | `~/.pi/agent/AGENTS.md` | whole file | same |
| `claude.styles` | `~/.claude/output-styles/<name>.md`, one per source file | whole file each; other files in the dir untouched | `claude/output-styles/` |
| `claude.dcg` | `~/.claude/settings.json` | dcg entry only; in `hooks` group | `dcg/hook.json` |
| `claude.settings` | `~/.claude/settings.json` | seeded preferences plus dcg PreToolUse key-merge | `claude/settings.json`, `dcg/hook.json` |
| `claude.hooks` | `~/.local/share/vega/claude-marketplace/`, Claude plugin registration, legacy settings hooks | whole plugin files; CLI install/enable; remove only legacy vega commands after verification | code (plugins/config) |
| `codex.hooks` | `~/.codex/hooks.json` | key-merge: ask-parent and dcg `PreToolUse` entries | code, `dcg/hook.json` |
| `pi.prefix` | `~/.pi/agent/settings.json` | key-merge: the activation line in `shellCommandPrefix` | code |
| `hc.config` | `$XDG_CONFIG_HOME/herdr-core/config.toml` | key-merge: `draft_wait = 0`. hc's key-count draft gate held sends on stale counts (Esc-cleared input, dialog answers; every arrow or scroll key restarts its 60 s); `vega post` and `vega mux send` check the visible input line instead. hc keeps its 3 s quiet pause | code |
| `skills` | `~/.agents/skills/<n>`, `~/.claude/skills/<n>` | the skills library; `vega skills lib sync` | `~/.config/vega/skills-global`, the library clone |
| `herdr-app.keys` | `~/.config/herdr-app/keys.json` | whole file; actions checked against `herdr-app commands` | `herdr-app/keys.json` |
| `herdr-app.settings` | `~/.config/herdr-app/settings.json` | seeded keys (the app's Settings screen writes the file too) | `herdr-app/settings.json` |
| `herdr-app.themes` | `~/.config/herdr-app/themes/<name>.json` | whole file each; other themes untouched | `herdr-app/themes/` |
| `herdr-app.mods` | `~/.config/herdr-app/mods/vega/` | whole folder, staged `herdr-app check` required | `herdr-app/mods/vega/{main.js,mod.json,lock.svg}` and `herdr-app/mods/vega-sidebar/project-window.js` |
| `herdr-app.layouts` | `~/.config/herdr-app/layouts/vega.json` | whole file; first apply selects it through the app | `herdr-app/layouts/vega.json` |
| `agentsview` | `LOCAL-SETUP.md` in `~/.claude/skills/agentsview-finding-history/` and `~/.agents/skills/agentsview-finding-history/` | whole file each, only where agentsview generated the skill (`SKILL.md` exists) | `agentsview/LOCAL-SETUP.md` |

Groups: `instructions` = `claude.md codex.md pi.md`; `hooks` = `claude.hooks claude.dcg codex.hooks pi.prefix pi.dcg`;
`herdr-app` = `herdr-app.keys herdr-app.themes herdr-app.mods herdr-app.layouts herdr-app.settings`
(in apply order; mods precede layouts, both precede settings).

### herdr-app (vega-0h4c.1)

herdr-app (the GPUI window over herdr-core) replaces the herdr TUI (epic vega-0h4c; the tag
`herdr-tui-final` preserves the state before UI/config retirement). Its home `~/.config/herdr-app/` is files the app
reloads live; `HERDR_APP_HOME` is not followed. Without that directory the units skip.

- `keys.json` is the whole keymap: once edited, the app no longer upgrades its defaults, so the
  source carries the app's `cmd-…` defaults plus the TUI's `ctrl-s` prefix bindings as chords
  (`"ctrl-s c": "tab.new"`). A lone prefix is dropped after the chord timeout, so
  `"ctrl-s ctrl-s": "send:\u0013"` passes ctrl-s to the program. Before writing, every action must
  name an app command (`herdr-app commands`, works without a window), `send:`, `terminal` or a
  folder in `mods/`: the app accepts an unknown name silently and only toasts when it is pressed.
  TUI keys without an app command (last pane, break pane, copy mode, resize mode, plugin actions)
  are not bound; the dashboard and path menu were retired (vega-0h4c.11).
- `settings.json` takes seeded keys (`theme` as `{light, dark}`, `sounds`), recorded per unit in
  the same state file as `claude.settings`; the font and other Settings-screen choices stay the user's.
- `themes/catppuccin-{latte,mocha}.json`: Catppuccin with the TUI's overrides as theme `colors`
  (`selected` = surface1 rows, `done` blue, `working` amber). Shape is checked before writing.
- After writing `keys.json` or `settings.json` with the app running (`herdr-app.sock`), vega waits
  up to 3 s for a fresh `<stem>.error`. The app keeps its last good version running; vega restores
  the previous file and reports `rejected`.

### Vega layout and startup mod (vega-0h4c.13)

`herdr-app.mods`, `herdr-app.vega-sidebar`, `herdr-app.vega-inbox`, `herdr-app.vega-tabs`,
`herdr-app.vega-window-tabs` and `herdr-app.vega-pane` each replace their whole mod folder, including owned assets; local overrides
resolve per file. It stages the files together and requires the installed `herdr-app check` to pass
before touching the target. A missing checker or a failed check reports `rejected`. Replacement moves
the old folder, including stale files, to `~/.config/herdr-app/.vega-mod.<name>-bak`; other mods stay
untouched. `gpui-kit.d.ts` and `jsconfig.json` (editor typings the app writes into every mod folder) are app-owned:
they never count as drift and are carried over into the replacement. Any chezmoi-managed descendant prevents replacement.

`herdr-app.layouts` owns `layouts/vega.json`: a clone of the installed 0.1.14 `main`, with its
`cloned_from` provenance and a small, always visible vega status row below the work area's status bar.
Shipped layouts are replaced on every app start and reject structural changes, so this clone is
maintained by vega. `vega config` compares its `cloned_from.version` with `herdr-app --version` and
its `vega_source.installed_hash` with `installed.json["layout:main"]["json"]`. A changed or
missing fingerprint reports drift, even within the same app version. The agents block uses
the vega-owned clone. Tabs and pane headers use `vega-tabs` and `vega-pane`, minimal forks of
stock 0.1.15 with static `theme.working` dots instead of animated spinners; each tab also shows
its lead terminal's hc name (`t1j`) dimmed, so inactive tabs can be addressed too. Each fork's `UPSTREAM.md`
records source hashes for later rebases; other shipped mod references remain upstream-owned.

For explicit maintenance, run `python3 scripts/herdr-app-layout.py --write`, review the generated
diff and commit `config/herdr-app/layouts/vega.json`. Without `--write`, the script previews provenance.
It reads the installed `layouts/main.json`, puts the vega mod into the unique `status` block, replaces
the unique agents reference with vega-sidebar, replaces tabs and pane header references with the
static forks, removes the `spaces` list and the `sidebar-footer`, and records app version,
the installed fingerprint and a SHA-256 of the source bytes.
A missing, duplicated or changed anchor refuses without touching the old output. `--app-home`,
`--app-version` and `--output` support isolated maintenance/tests. Config apply only writes the
reviewed source; it never runs the generator. There is no automatic rebase.

Layout selection is **not a settings key** in 0.1.14: `layout.switch` persists `shared("layout")` in
app-owned `shared.json`. First apply requires a running app and all five vega mods, writes the
layout, calls `layout.switch --name vega`, then verifies the selected name and empty error list.
A `no mod folder` activation error is retried for up to five seconds while the app discovers
freshly installed mod folders; other errors fail immediately. A failed activation restores the
old file and reports `rejected`; a missing app rejects before writing.
Successful selection is recorded in `$XDG_STATE_HOME/vega/herdr-app-layout-selected`; later applies
preserve the user's layout choice. To return explicitly: `herdr-app do layout.switch --name vega`.
Vega never edits `shared.json` or layout click state. The app has no standalone layout checker in
0.1.14; vega checks JSON/root shape and verifies the first activation in the app. Updates to the
currently selected vega layout are also verified through the app; rejection restores the old file
and prior layout selection. An inactive layout update is checked when next selected by the app.

The mod owns vegad startup (vega-0h4c.42; no login job). On this host
the mod's `init()` runs a Python 3 guard and invokes `~/.local/bin/vega-post relay start` only
when `HERDR_APP_HOME`, `XDG_CONFIG_HOME` and `XDG_STATE_HOME` are unset or resolve to
`~/.config/herdr-app`, `~/.config` and `~/.local/state`. Scratch copies with private homes never
start vegad. The same guard lets the mod run `relay start` through `hc exec --on <machine>` on every
connected hc machine (at start, on connect, every five minutes). The idempotent command detaches vegad; a startup failure cannot break the element.
The row polls `relay status --json` every 15 seconds in the background and shows the shipped
workspace status line with badge-read errors after three consecutive failures.
It reads badge snapshots with Python 3 and watches their XDG state folder
with a timer fallback. Only new decisions auto-open the inbox and post an actionable toast.
Decision identities are remembered across restarts. The inbox never automatically focuses an input.
The agents clone reads hc labels on render, without terminal polling. See [herdr-app UI](herdr-app-ui.md).

### Destructive Command Guard

dcg is pinned to **v0.16.0**. `mise run install-dcg` downloads the architecture-specific
GitHub release archive with `gh`, verifies a committed SHA-256 digest, and atomically
replaces `~/.local/bin/dcg`. It never runs upstream `dcg install`. The explicit `--configure-hooks` option invokes
`vega config apply claude.dcg codex.hooks pi.dcg` after replacing the binary and before
strict doctor. `claude.dcg` touches only the dcg entry, preserving Claude preferences.
If a fresh install rolls back to no binary, those units run again to remove their
managed dcg entries and pi guard (with a backup). Rollback to a previous binary keeps
the hooks. Without this option the installer never changes hooks.
Supported targets are macOS arm64/x86_64 and Linux arm64 (glibc >=2.28)/x86_64 (static musl).
The previous binary is retained in `~/.cache/dcg-<version>/dcg`, including
`~/.cache/dcg-0.9.2/dcg` on proteus. The installer runs `dcg doctor --strict` after
replacement and restores that backup on failure. Plain doctor can exit 0 on unhealthy
reports; strict mode is required for automated rollout.

Proteus has an explicit UAC-approved exception: no OpenCode binary exists on PATH, but
a stale `~/.config/opencode` directory makes doctor say `Checking OpenCode plugin
registration... NOT REGISTERED` and strict doctor exit 1. The directory remains untouched.
`mise run install-dcg -- --allow-stale-opencode` keeps the new binary only when that is
the sole doctor error and no OpenCode executable is present; any other error rolls back.
The default installer has no exception. Use this flag only after reviewing that host.
An existing archive can be supplied with `--archive <path>`; the same platform-specific
pinned checksum is mandatory, so offline retries retain verification.
Only the Claude hook unit was applied on proteus; dcg config and pi guard await UAC rollout.

Hook wiring stays in vega config: `dcg/hook.json` contains per-agent PreToolUse entries used
by `claude.settings` (Bash/PowerShell/Monitor) and `codex.hooks` (Bash); `@DCG@` resolves to the pinned install path.
Bare dcg commands are replaced without dropping other commands in mixed hook entries.
Claude preference keys remain seeded; its dcg hook is repaired on explicit apply once
`~/.local/bin/dcg` is executable. When that pinned binary is absent or non-executable,
`pi.dcg` skips with `dcg not installed (scripts/install-dcg.py)` and Claude/Codex omit
the dcg hook addition while applying their other settings/hooks. Applying these units
with no binary removes vega's pinned-path dcg entries and its managed pi guard, retaining
other hooks and custom extension files. Plan notes report the same reason; config check
still reports missing dcg.
After installing dcg, apply those units again to activate the guards.
Custom commands with dcg arguments remain user-owned. The `pi.dcg` unit uses the same
global extension discovery directory as `herdr-agent-state.ts`, alongside it. It follows
[the v0.16.0 recipe](https://github.com/Dicklesworthstone/destructive_command_guard/blob/v0.16.0/docs/pi-integration.md):
`tool_call` for bash, `dcg --robot test --dialect posix`, block on exit 1. Vega additionally
blocks unavailable/indeterminate/error results (including invalid config), bounds the
subprocess to five seconds, and caps captured output. `DCG_BIN` overrides the pi binary.
Restart pi after apply. Tests call the extension handler without executing requested
shell commands, covering real deny/allow verdicts and failure paths.

`vega config check` (alias of `infra`) reports dcg's version (requires >=0.16.0),
Claude/Codex PreToolUse registration, and pi's pre-tool `tool_call` guard. Installed
agents are recognized by an executable on PATH; stale config directories are ignored. The pi check compares
with the resolved source, so a placeholder/stale extension fails. These are local
registration checks; run `dcg doctor --strict` for reachability, including Codex's
existing approval state. Vega never fabricates hook approvals.

The 0.10–0.16 release review found no renamed active keys in this config. Removed
`overrides.allowlist`/`allowlist_rules` keys are not used. Keep the 1000 ms default hook
budget (not the old 200 ms example) and bounded fallback scanning via
`heredoc.fallback_on_parse_error/timeout = true`. These keys still exist in 0.16;
false blocks incomplete analysis. `general.update_pin = true` prevents dcg's updater
from bypassing the pinned installer. `general.self_heal_hook = false` keeps dcg from
rewriting vega-owned hooks. Version 0.16 blocks malformed/unreadable user config,
rejects zero-width custom rules, matches custom safe patterns against original command
segments, and honors disabled custom packs. The obsolete advisory `[response]` settings were
removed: hook denials are not graduated. The custom branch rule removes nested token quantifiers that exceeded 0.16 regex work
limits on benign formatting text. Real evaluator fixtures cover the oc pack and branch
denials; nested shell denials now report `config_override` instead of `heredoc_ast`.

Rollout is explicit and host-local; a vega deploy does not install dcg automatically:

1. Review release notes and `vega config diff dcg.config dcg.packs claude.settings codex.hooks pi.dcg`.
2. Deploy a vega version that knows `claude.dcg`, review its hook-unit diff, then run
   `nice -n 10 mise run install-dcg -- --configure-hooks` for a fresh host. This installs
   the binary before applying just guard units and checking strict doctor. Resolve native
   Codex approvals as the human; rollback to no binary also removes managed guards.
   For a host whose guards are already wired, plain `mise run install-dcg` suffices.
3. Apply reviewed units, restart agents, then run `dcg doctor`, `dcg doctor --strict`,
   `dcg test 'git reset --hard'` (deny), `dcg test 'ls'` (allow), and `vega config check`.
4. Run `nice -n 10 node --test scripts/dcg-guard.test.mjs` in the checkout for the pi probe.
   Existing Claude/Codex sessions may need a restart to load hook changes.

ganymede/io/puck require a separate Slayer-approved rollout: inspect existing binaries,
config and approvals, install the pinned artifact locally, apply reviewed config units,
and repeat those probes.

`dcg.config` and `dcg.packs` are personal whole-file units. Explicit config apply/deploy
manages them, but install remains hooks-only; onboard preserves differing existing files.
`vega config diff dcg.config dcg.packs` previews the change. Local sources use the same
`dcg/` layout under `$XDG_CONFIG_HOME/vega/config/`; default packs and local YAML additions
are combined by filename. `oc.yaml` is imported byte-for-byte from the existing host pack.
`allowlist.toml`, history and other dcg state remain user-owned.
The default pack globs follow a nonstandard `$XDG_CONFIG_HOME`; local config sources
keep their explicitly chosen paths.
`vega config init dcg/config.toml` copies the literal source defaults. With a nonstandard
`XDG_CONFIG_HOME`, adjust its `packs.custom_paths` from `~/.config/dcg/packs/` to the
actual pack directory before applying the local source.

dcg's [custom pack schema](https://github.com/Dicklesworthstone/destructive_command_guard/blob/main/docs/custom-packs.md)
renders `description` and `explanation`, but currently does not render custom `suggestions`.
Built-in packs cannot be replaced. We use an `overrides.block` rule and its `reason`, evaluated
before built-in packs, to direct `git branch -d`, `-D` and `--delete` to `vega uac prune` (reviewed merged branches)
or `wt remove <branch>` (worktree cleanup). This adds a denial; it does not allowlist
`core.git:branch-force-delete`, relax its policy, or permit `-D`. Other core blocks remain.
The hint rule scans complete arguments in direct Git invocations and common literal command/env
prefixes. Delete flags are caught after other branch arguments too, including `--merged` and
`--no-merged`: dcg 0.9.2's core listing safe patterns can otherwise allow those combinations.
Quoted words and required option values such as `--format` are consumed as data, so echoed
examples and read-only formatting do not acquire new denials. dcg also applies the rule to
extracted inline-shell bodies such as `bash -c 'git branch -d topic'`.
The git shim does not redirect branch deletion: dcg runs before the shim, and a shim must
preserve git's arguments, stdout and exit status. Safe cleanup is an explicit workflow.

The explain fixture in `plugins/config/tests/fixtures/dcg-explain.json` runs through the real
dcg binary when installed, in a temporary HOME with hook self-healing disabled. Config unit
tests verify apply, backups, local overrides, idempotence and chezmoi refusal in temporary homes.

### Ownership rules

- **Whole file**: vega renders the full content; a live file that differs is replaced. Edit the
  source (local, after `vega config init`), never the target: `vega config` shows the drift as `differs`, `vega config diff` the
  diff. A target that is a symlink (chezmoi's `symlink_` entries, e.g. pi's `AGENTS.md ->
  ~/.claude/CLAUDE.md`) counts as differing and is replaced by a regular file, never written through.
- **Key-merge**: for files a tool writes too (`settings.json`, `hooks.json`). vega parses the file,
  changes only its own keys or entries and keeps every other key, entry and the key order. vega's hook
  entries are found by the command they run (`hook ask-parent`, `shims/activate.sh`), so a changed
  binary path updates the entry instead of adding a second one. A file that does not parse is an error
  and stays untouched. A missing `settings.json` is created only when its tool's directory exists.
- **Seeded keys** (`claude.settings`): portable preferences the user also switches by hand
  (`outputStyle`). vega sets a key when it is missing or when its *source* value changed since vega last
  set it (`$XDG_STATE_HOME/vega/config.json` keeps the last value per key). Between source changes a
  local edit survives; `vega config` shows it as `local` instead of drift. This is the semantics of the
  chezmoi `run_onchange_74-merge-claude-settings.sh` it replaces. `model` and `theme` stay out of it
  (the theme belongs to `vega theme`).
- **Library**: global skills stay with `vega skills lib` (skills-management.md); `vega config` reports
  them and runs `vega skills lib sync`. The repo does not list them; `~/.config/vega/skills-global` does.

### Tool-written state survives

| Writer | What | How it survives |
|---|---|---|
| Claude Code | everything else in `settings.json` (plugins, permissions, statusLine, survey state, other hooks) | key-merge |
| codex | other hooks in `hooks.json`; `config.toml` (trust, hook approvals) | key-merge; `config.toml` is not a unit (folder trust stays in `vega mux spawn`, crates/vega-herdr/src/launch.rs) |
| pi | `settings.json` except the prefix line; an existing prefix stays after vega's line | key-merge |
| agentsview | the generated `SKILL.md` (and its LOCAL-SETUP pointer) | not a target; vega owns only the sidecar |
| skills.sh | skill copies, links and `.skill-lock.json` | `vega skills lib` owns them |

Every write first copies the previous file to `<file>.vega-bak` (overwritten on the next write) and
replaces the file atomically (temp file + rename in the same directory).

## Claude hook plugin (vega-lhc.243)

Claude Code can overwrite external settings edits from a running session's stale snapshot
(vega-lhc.241). `claude.settings` keeps its seeded preference semantics and separately manages dcg.
Vega lifecycle/ask-parent hooks live in the
minimal `vega-hooks@vega-local` plugin: `.claude-plugin/plugin.json` and `hooks/hooks.json`, with no
skills, prompts or servers. Vega renders a local marketplace under
`~/.local/share/vega/claude-marketplace/`, registers it with
`claude plugin marketplace add <directory>`, and uses `claude plugin install` (or `update`)
`vega-hooks@vega-local --scope user`. A disabled installation is enabled with `claude plugin enable`.
In addition to AskUserQuestion routing and shell activation, the plugin runs `vega mux hook state`
on SessionStart, UserPromptSubmit, Stop, Notification and SessionEnd, with no matcher restriction.
These command hooks are synchronous and silent, have a five-second timeout, and fail open. They
record metadata only for the shadow comparison described in [vegad.md](vegad.md#claude-hook-shadow-state).
Applying `claude.hooks` updates the content-versioned marketplace plugin; restart existing sessions.
Any workspace trust or hook permission prompt must be resolved by the user; vega does not approve it.

Hook content (including the installed mux path) determines the plugin version, so cached installs
refresh on changes. Local marketplace versions that load directly from their folder also work.
`vega config apply hooks`, install-cli and deploy use this same unit; no special mux flag is needed.
Without Claude Code the unit skips with an install hint. Failed CLI operations are failures, with
legacy hooks retained for retry. Status and diff show pending installation/enablement.

Before removing legacy hooks, apply verifies `claude plugin list --json`: an enabled user-scoped
installation whose loaded folder contains the current hooks. It re-reads settings after Claude's own
writes, backs it up and removes individual vega commands. Unrelated commands in the same entry,
matchers/events, permissions, plugins and seeded preferences survive. Only the generated ask-parent
command (vega-mux basename, AskUserQuestion matcher) and exact shim activation command are migrated;
ambiguous/custom hooks stay. Chezmoi ownership of settings or any plugin source target refuses the
entire unit. Claude owns its registry and registration writes; vega never edits the registry. As with
existing Claude units, HOME/.claude is the target; CLI subprocesses explicitly use that HOME and
CLAUDE_CONFIG_DIR.

The unit participates in config write evidence: vega's plugin files and legacy migration use the
normal redacted write records. Registration changes made by Claude's CLI are marked
`writer: claude_plugin_cli`, report only the plugin's managed registration keys, and claim no vega
backup. Partial registration changes remain in evidence if a CLI operation fails.

[Claude's install documentation](https://code.claude.com/docs/en/discover-plugins) states that installed
plugins load in interactive and `-p` sessions, including stream-json runs. New sessions pick up shell
installs. [Plugin hooks](https://code.claude.com/docs/en/plugins/components#hooks) register on load and
run without invoking a skill. [Local marketplaces](https://code.claude.com/docs/en/plugin-marketplaces)
are supported by the shell CLI. Existing sessions must restart or run `/reload-plugins`; policies
disabling plugins/hooks still take precedence. A running session can also erase plugin enablement
from settings: the next config apply repairs it; plugin hook source files remain intact.

Validation uses temporary HOME and CLAUDE_CONFIG_DIR only. Unit tests fake the supported CLI and cover
migration ordering, failed/disabled installs, retry, changed mux paths, missing files, preservation,
chezmoi refusal and idempotence. Real-client smoke procedure (Claude Code 2.1.318, 2026-11-04):

1. In a disposable shell, set HOME to a new temporary directory and CLAUDE_CONFIG_DIR to its
   `.claude` subdirectory. Clear CLAUDECODE. Never use a real user config directory.
2. Create `.claude/`, apply `claude.hooks` with the built `vega-config` binary, and inspect
   `claude plugin list --json` for enabled `vega-hooks@vega-local` in user scope. Re-apply for a no-op.
3. For an observable probe, create a disposable local plugin with the same hooks.json structure
   and a SessionStart command appending to a marker inside the temporary directory. Install with
   the same marketplace/install commands. Start `claude` interactively, then `claude -p hello`, then
   `claude -p --verbose --output-format stream-json hello`; each new session must append once.
   No model response is needed for SessionStart. Use test credentials or stop before a model request.
   Check `/hooks` interactively for the plugin's AskUserQuestion PreToolUse hook.
4. For mux coverage, launch an interactive and a `--headless` Claude sentinel from a disposable
   herdr workspace whose shell has these same temporary HOME/config variables. Confirm the marker
   and AskUserQuestion interception there; close the disposable panes afterward. Mux uses ordinary
   Claude launches and does not suppress user plugin settings. This is a documented manual host
   integration check; the automated unit suite does not spawn panes or contact models.

## Chezmoi refusal

`apply` refuses a unit while chezmoi manages any of its targets: one `chezmoi managed -p absolute`
call per run, compared by exact path. The unit reports `managed (chezmoi)` and the next step (the
dotfiles drop the source, then `vega config apply <unit>`); the other units still apply. Without
chezmoi nothing is managed. Two exceptions, because chezmoi cannot see them or vega wrote them first:

- `claude.settings`: chezmoi's `run_onchange_74` is a script, not a managed file. Both write the same
  values until the dotfiles delete the script.
- `skills`: `vega skills lib sync` already writes these directories on every deploy. An overlap is a
  warning in the status (`chezmoi also manages …`), not a refusal, so hosts that keep chezmoi longer
  (puck, io) still get their skills.

## Per-host differences

None of the sources are templates per host. What differs comes from the host's own state:

- `herdr-app.*`: none; skipped where `~/.config/herdr-app` does not exist.
- `agentsview`: only where `agentsview skills install` generated the skill (proteus, ganymede today).
- Key-merge units: the rest of each file is the host's own.
- A unit whose tool is missing is skipped: the claude, codex and pi units
  without `~/.claude`, `~/.codex` or `~/.pi/agent`; `pi.prefix` without `~/.pi/agent/settings.json`.
  The dcg units remain available before dcg is installed, so onboarding can seed their defaults.

The chezmoi templates these targets came from use only `.chezmoi.homeDir` (the `symlink_` targets);
`.chezmoiignore` adds `hostname` (agentsview on proteus/ganymede) and `machine_type` (`windows`: only
`CLAUDE.md` and output styles; `linux-dev`: no `settings.local.json`). Rendered for proteus:
`homeDir=/Users/mhild`, `hostname=proteus`, `machine_type=mac-personal`; nothing in the content
changes per host.

## Instructions: one source, parts per agent

`config/instructions/` holds one Markdown file per top-level section. Each agent's file is the
concatenation of its parts, separated by one blank line:

| Agent | Parts |
|---|---|
| claude, pi | `role`, `interaction`, `reasoning`, `determinism`, `token-efficiency`, `vega` |
| codex | `git-commits`, `vega` |

Claude and pi read the same text, as before (pi's file was a link to `CLAUDE.md`). Codex gets
`git-commits` because it has no commit-trailer skill trigger like Claude's. The `vega` part is shared:
codex now also gets the `from_parent` exception that only `CLAUDE.md` had.

## Sources: repo defaults, local overrides

The repo's `config/` holds the Slayer's personal defaults, as best practice to start from; it is not
the live config. The live source is local, like `theme.toml`: `~/.config/vega/config/`
(`$XDG_CONFIG_HOME/vega/config/`) with the same layout. Per source file, the local file wins;
otherwise the repo default applies. The binary embeds the defaults (`include_str!`), so a host renders
what its deployed commit holds, without a checkout path, and defaults that are not overridden keep
flowing in with new vega versions.

- Output styles are the union of the defaults and the local `claude/output-styles/*.md`: a local file
  overrides the default of the same name or adds a style.
- Instruction parts per agent stay fixed in code; a local part file replaces that part's text.
- `vega config init <source>` copies a default to its local path for editing (refuses an existing
  local file). `vega config` lists which sources are local; the rest are defaults.
- Local overrides travel with `vega deploy` (Slayer decision 2026-10-15): before it runs
  `vega config apply` on a target, deploy replaces the target's `~/.config/vega/config/` with the
  deploying host's (proteus): the files go base64-encoded inside the deploy's ssh script, into a
  fresh `config.vega-new` that then replaces the directory. A file deleted on the deploying host is
  deleted on the target; without a local directory the target's is emptied. Edit overrides on the
  deploying host only: edits on a target are lost on the next deploy. No vegad sync.

```
config/                         # repo defaults; ~/.config/vega/config/ overrides per file
  instructions/<part>.md
  claude/output-styles/<name>.md
  claude/settings.json          # seeded keys
  agentsview/LOCAL-SETUP.md
  dcg/config.toml
  dcg/hook.json
  pi/extensions/dcg-guard.ts
  dcg/packs/oc.yaml
  capacity/windows.toml         # window scopes; read by vega capacity, no unit (capacity.md)
```

A test fails when a file under `config/claude/output-styles/` or `config/instructions/` is not
embedded.

## Command surface

```
vega config                    # per unit: target, ownership, state (ok, differs, missing, local, managed, skipped)
vega config diff [UNIT...]     # unified diff of every target that would change
vega config apply [UNIT...]    # apply; per unit: written, unchanged, managed, skipped, rejected, failed
vega config print UNIT         # the rendered file of a single-file unit
vega config init SOURCE        # copy a default source to ~/.config/vega/config/ for local editing
vega config infra              # the infra vega needs: required/optional, state, next step (onboarding.md)
```

Exit 1 when a unit fails or is rejected; `managed` and `skipped` are not failures. Moved commands:

- `vega mux hook install [--codex]` → thin alias for `vega config apply hooks`. `vega mux hook
  ask-parent` (the hook itself) stays in mux.
- `scripts/install-cli.sh` no longer edits settings files; it runs `vega config apply hooks`.

Personal units (`instructions`, `claude.styles`, `claude.settings`, `agentsview`, `dcg.config`,
`dcg.packs`) are the Slayer's own preferences. `vega deploy apply` and an explicit `vega config apply`
manage them; `vega onboard apply` seeds defaults while preserving differing files and user settings.
`mise run install` and `scripts/install-cli.sh` never apply them: another user of this repo who installs
vega must not get the Slayer's `CLAUDE.md` replacing their own. `install-cli.sh` stays hooks-only
(`vega config apply hooks`). `skills` also stays out of that installer and remains available
to deploy, onboarding and explicit config apply.
- `vega deploy apply` copies the local overrides (column `overrides`: file count) and runs
  `vega config apply` instead of `vega skills lib sync`; its `config`
  column is the apply's `summary:` line. Neither fails the deploy.

## Cut-over per host

Order per host; the UAC drives it, the dotfiles UAC removes the chezmoi sources.

1. Merge and install vega (`mise run install` on proteus, `vega deploy apply <host>` elsewhere).
2. `vega config diff` on the host: check that only the expected changes show (see the bead notes for
   proteus).
3. Dotfiles: `chezmoi forget` the targets and delete their sources: `dot_claude/CLAUDE.md`,
   `dot_claude/output-styles/`, `dot_claude/skills/`, `dot_agents/skills/`, `dot_codex/AGENTS.md`,
   `dot_pi/private_agent/`, `run_onchange_74-merge-claude-settings.sh`; `run_onchange_71` keeps
   generating the agentsview `SKILL.md` but must stop including the sidecar's chezmoi source (hash it
   from vega's copy or drop the trigger).
4. `vega config apply` on the host; `vega config` shows every unit `ok`.
5. Remove `~/.pi/agent/skills/git-assisted-by` if chezmoi left it (pi reads `~/.agents/skills`; the
   duplicate makes pi warn).

Hosts: proteus and ganymede first; deimos and io after the Slayer's OK (absorbs vega-lhc.104, herdr on
deimos and io). io's native Windows home gets `CLAUDE.md` and output styles from chezmoi today; vega
does not run there, so that part stays in chezmoi until vega does.

## Rejected

- A host-keyed template language for the sources: no source differs per host today; host state
  (theme.toml, installed tools) covers what does.
- A manifest file listing targets: the units differ in kind (render, merge, library), so code lists
  them and a test keeps code and `config/` in step.
- Writing through symlinks: it would write chezmoi's link target (pi's `AGENTS.md` into `CLAUDE.md`).
- Moving the global skill list into the repo: `vega skills lib` owns it; a second list would drift.

## Git SSH diagnostics

`vega config infra` includes explicit network BatchMode Git SSH authentication
checks, locally and on saved hc machines with `--fleet`. Ordinary component and
onboarding probes remain local. See [ssh-agent.md](ssh-agent.md) for discovery,
deadlines, macOS session repair hints and trust.

## Service endpoints

Endpoints are local configuration, independent of the rendered agent config
units. Neither `vega config apply` nor onboarding guesses private hostnames.
Onboarding reports a missing broker or Dolt remote even when Tailscale is installed.

Set an environment variable, or write the endpoint on the first line of its file
under `$XDG_CONFIG_HOME/vega` (normally `~/.config/vega`). Environment values take
precedence; blank values fall through to the file. No endpoint is enabled by default.

| Service | Environment | File | Example |
| --- | --- | --- | --- |
| NATS (post and registry) | `VEGA_NATS_URL` | `nats.url` | `nats://nats.<tailnet>:4222` |
| Dolt remotesapi | `VEGA_BD_REMOTE` | `bd.remote` | `http://dolt.<tailnet>:8080` |
| Dolt SQL (creating databases) | `VEGA_BD_SQL` | `bd.sql` | `dolt.<tailnet>:3306` |
| History viewer seed path | `VEGA_HISTORY_VIEWER_KEY` | `history.viewer-key` | `/secure/viewer.nk` |
| Janitor embeddings | `VEGA_JANITOR_EMBED_ENDPOINT` | `janitor-embed.url` | `https://embedding.<tailnet>/v1` |

Before upgrading existing hosts, save their current service addresses in these
files or retain their environment overrides. Use real deployment addresses in
local config, not the placeholders above. Keep the files in private dotfiles and
provision them on every host that uses the service. Existing provisioned beads
projects retain their recorded remote; `vega bd init` needs the configured remote,
and creating a missing database also needs the SQL endpoint. Without a broker,
vegad enters local mode only after a completed identity migration; unmigrated or
failed-cutover hosts remain in identity quiesce. Local mode enables mux's local
paste fallback. See [Local mode](vegad.md#local-mode-vega-lhc118).
Embedding requires an endpoint plus the existing secret and model configuration.

The public agentsview sidecar is an example. Before applying it on an existing
host, retain its personal instructions in
`$XDG_CONFIG_HOME/vega/config/agentsview/LOCAL-SETUP.md` (normally
`~/.config/vega/config/agentsview/LOCAL-SETUP.md`). Without that source, applying
the agentsview unit replaces installed sidecars with the generic example.
Private server access and token paths belong in private dotfiles.

## Write evidence

Every apply retains the last 256 unit results in
`$XDG_STATE_HOME/vega/config-evidence.json` (normally
`~/.local/state/vega/config-evidence.json`, mode 0600). Each event has a Unix
millisecond timestamp, phase (`apply`, `install`, or `deploy`), unit, result,
and successful file writes, including writes before a later unit failure.
`VEGA_CONFIG_PHASE` selects the phase; install-cli.sh sets `install`, deploy sets
`deploy`, and unset or unrecognized values use `apply`.
Each file write also names the backup refreshed, or null for a new file.
History replacement is atomic and locked across concurrent applies; retention
errors fail the unit visibly. It is diagnostic history, not a writer lock for
the shared target files or a crash-proof transaction journal.

`vega config apply` prints the same redacted events in its `evidence` table
(JSON event strings in TOON cells).
`vega deploy apply` reports these in `config_evidence`, with the machine name,
from both install-cli's hook apply and the final apply. The target's history
retains both phases even when the final apply finds everything unchanged.
The existing summary still counts units, not files or keys.

JSON writes identify changed managed keys by JSON pointer and operation
(`added`, `changed`, `removed`). Before/after states are only `absent` or
`redacted`: no values, hashes, hook commands, environment contents, or unchanged
user settings enter this history. Arrays are opaque; hook changes identify the
event array (for example `/hooks/PreToolUse`), not individual commands. Seeded
settings use top-level key paths and record `missing_key` versus `source_changed`,
plus whether the source differs from the previous seed. Whole-file units report
the file operation without a per-key diff. This identifies vega's own writes;
it cannot identify an external writer.

Backups are separate, unredacted recovery files: every replacement of an
existing file refreshes `<file>.vega-bak`, including seeded and key-merge units.
For a key-merge symlink, the backup is beside the resolved target, not the link.
Creating a missing file and unchanged applies do not refresh a backup.
