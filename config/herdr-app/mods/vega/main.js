import { View, div, svg } from "gpui-kit";
import { h_flex } from "gpui-base";
import { exec, home, theme, watchFolder, shared, setShared, openOverlay, closeOverlay, notify, nextCommand, run, spaces, agents, terminals, focused, props } from "herdr";
import { openProjectWindow } from "./project-window.js";

// The capacity provider behind an agent kind (vega lanista lanes: pi runs zai).
const PROVIDER = { "claude-code": "claude", claude: "claude", codex: "codex", pi: "zai" };

// Shared state survives restarts; overlay ids and in-flight launches do not.
const KEYCHAIN_SESSION = `${Date.now()}-${Math.random()}`;

// Assumes the same user and XDG_STATE_HOME as vegad. The machine list is
// local hc inventory; badge contents come from local files only.
const readBadges = `import os,json,pathlib,re,subprocess,sys,time
root=pathlib.Path(os.environ.get('XDG_STATE_HOME') or str(pathlib.Path.home()/'.local/state'))/'vega/badges'
windows=set(json.loads(sys.argv[2]))
errors={}
try:
 p=subprocess.run(['hc','machine','ls','--json'],capture_output=True,text=True,timeout=12)
 if p.returncode: raise ValueError()
 machines=json.loads(p.stdout)['machines']
 if not isinstance(machines,list) or any(not isinstance(m,dict) for m in machines): raise ValueError()
except (OSError,ValueError,KeyError,subprocess.TimeoutExpired) as e:
 machines=json.loads(sys.argv[1])
 errors['machines']='hc machine ls'+(' slow ('+format(e.timeout,'g')+' s)' if isinstance(e,subprocess.TimeoutExpired) else ' unavailable')
cfg=pathlib.Path(os.environ.get('XDG_CONFIG_HOME') or str(pathlib.Path.home()/'.config'))/'vega/paused-machines'
try: paused={line.split('#')[0].strip() for line in cfg.read_text().splitlines()}-{''}
except OSError: paused=set()
for m in machines:
 if m.get('name') in paused: m['state']='paused'
active={m['name'] for m in machines if m.get('state')=='connected' and isinstance(m.get('name'),str)
        and re.fullmatch('[A-Za-z0-9_-]+',m['name']) and m['name'] not in windows}
rows=[]
def read(folder,machine):
 source=machine or 'local'
 try: paths=sorted(folder.iterdir())
 except FileNotFoundError: return
 except OSError:
  errors[source]=source+' badges unavailable'
  return
 for p in paths:
  if p.suffix!='.json': continue
  try:
   row=json.loads(p.read_text())
   if not isinstance(row,dict): raise ValueError()
   if row.get('schema')!=2: continue
   if not isinstance(row.get('project'),str) or not isinstance(row.get('at'),(int,float)): raise ValueError()
   row['machine']=machine
   if machine:
    panes=row.get('waiting_panes',[])
    if not isinstance(panes,list): raise ValueError()
    row['waiting_panes']=[dict(w,pane='hc:'+machine+'/'+w['pane'].removeprefix('hc:')) for w in panes
                          if isinstance(w,dict) and isinstance(w.get('pane'),str)
                          and re.fullmatch('(?:hc:)?t[0-9][A-Za-z0-9]*',w['pane'])]
   rows.append(row)
  except FileNotFoundError: continue
  except (OSError,ValueError): errors[source]=source+' badges unavailable'
read(root/'v2','')
for machine in sorted(active): read(root/'remote'/machine,machine)
try:
 status=json.loads((root/'remote/errors.json').read_text())
 if time.time()-status['at']<=60:
  for source in status['errors'].keys() & active: errors[source]=source+' badges unavailable'
except FileNotFoundError: pass
except (OSError,ValueError,KeyError,TypeError,AttributeError): errors['registry']='remote badge status unavailable'
print(json.dumps({'folder':str(root/'v2'),'rows':rows,'machines':machines,
                  'errors':[{'source':source,'message':msg} for source,msg in errors.items()]}))`;

// One local registry snapshot; no per-host execution from the UI.
const readKeychains = `import os,json,pathlib
p=pathlib.Path(os.environ.get('XDG_STATE_HOME') or str(pathlib.Path.home()/'.local/state'))/'vega/keychains.json'
try: print(p.read_text())
except OSError: print('{"rows":[]}')`;

// Only the human's Enter reaches security. No password argument or shell history. The
// terminal stays after the unlock: the Slayer closes the window (Slayer 2026-11-10).
const unlockScript = [
  `kc="$HOME/Library/Keychains/login.keychain-db"`,
  `printf '\\nThe login keychain on %s is locked.\\n\\n' "$1"`,
  `printf 'Why it matters: ssh keys and passwords stored in it are unusable, so git over ssh\\n'`,
  `printf 'and other tools of agents on %s fail until it is unlocked.\\n\\n' "$1"`,
  `printf 'Command (runs on %s):\\n  security unlock-keychain %s\\n\\n' "$1" "$kc"`,
  `printf 'Your password is typed into this terminal only: not shown, not stored, never in argv.\\n'`,
  `while :; do printf '\\nPress Enter to run it, ctrl+c to cancel. '; IFS= read -r enter || exit`,
  `stty -echo; security unlock-keychain "$kc"; rc=$?; stty echo; [ $rc -eq 0 ] && break; printf 'Unlock failed (exit %s).\\n' "$rc"; done`,
  `printf '\\nUnlocked. vegad sees it within a minute. Close this window with x.\\n'`,
  `IFS= read -r enter`,
].join("; ");

// Scratch apps must never create a detached daemon with a private state home, locally or on a
// machine. The app host owns vegad startup; no login job exists (vega-0h4c.42). The command
// (vega-post, or hc exec) runs only in the real default homes; one JSON line is printed.
const startRelay = `import os,pathlib,subprocess,sys,json
home=pathlib.Path.home()
def default(name,path):
 value=os.environ.get(name)
 return not value or pathlib.Path(value).expanduser().resolve()==path.resolve()
if default('HERDR_APP_HOME',home/'.config/herdr-app') and default('XDG_CONFIG_HOME',home/'.config') and default('XDG_STATE_HOME',home/'.local/state'):
 try:
  p=subprocess.run(sys.argv[1:],capture_output=True,text=True,timeout=30)
  print(json.dumps({'code':p.returncode,'stdout':p.stdout,'stderr':p.stderr}))
 except (OSError,subprocess.TimeoutExpired) as e: print(json.dumps({'code':-1,'stderr':str(e)}))
else: print(json.dumps({'skipped':True}))`;

// Idempotent starter on a machine. argv runs without a shell, so sh resolves the remote home;
// relay start reads that host's vegad.env, so a host pin (io-wsl registered as io) applies.
// Exit 77 is reserved for the preflight; a present but broken binary still fails normally.
// Git sh on native Windows signals the caller to launch the .exe through hc directly.
const remoteStart = 'case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) echo windows; exit 78;; esac; [ -e "$HOME/.local/bin/vega-post" ] || { echo vega-not-provisioned; exit 77; }; exec "$HOME/.local/bin/vega-post" relay start';
const START_OK_MS = 300000, START_RETRY_MS = 60000;

export default class Vega extends View {
  init(_props, cx) {
    const p = _props ?? props() ?? {};
    if (p.keychainTitle) { this.keychainTitle = p.keychainTitle; this.overlay = p.overlay; return; }
    this.state = "checking";
    this.keychains = [];
    cx.spawn(async (cx) => { await this.readKeychains(cx); });
    cx.timer.every(5000, (cx) => { cx.spawn(async (cx) => { await this.readKeychains(cx); }); });
    this.refreshing = false;
    this.started = new Map(); // machine -> {next: ms, fails}
    this.starting = false;
    this.seen = new Set(shared("vega.seen-decisions") ?? []);
    cx.spawn(async (cx) => {
      try { await exec("python3", ["-c", startRelay, `${home()}/.local/bin/vega-post`, "relay", "start"]); } catch (_) {}
      await this.refresh(cx);
    });
    cx.timer.every(15000, (cx) => {
      cx.spawn(async (cx) => { await this.refresh(cx); });
    });
    cx.spawn(async () => {
      for (;;) { if (await nextCommand() === "inbox") this.open(); }
    });
    // Context segments follow the focused terminal's project, as VS Code's status bar does.
    cx.timer.every(1500, (cx) => {
      const ctx = this.context();
      if (ctx.project !== this.ctx?.project || ctx.uac?.address !== this.ctx?.uac?.address) {
        this.ctx = ctx; this.ctxData = null; cx.notify();
        cx.spawn(async (cx) => { await this.readContext(cx); });
      }
    });
    cx.timer.every(15000, (cx) => { cx.spawn(async (cx) => { await this.readContext(cx); }); });
  }

  async readKeychains(cx) {
    if (this.readingKeychains) return;
    this.readingKeychains = true;
    try {
      const r = await exec("python3", ["-c", readKeychains]);
      if (r.code !== 0) throw new Error("keychain cache unavailable");
      const data = JSON.parse(r.stdout);
      this.localKeychainHost = data.local;
      this.applyKeychains(data.rows ?? [], data.at, cx);
      this.probeOpenPopups(cx);
    } catch (_) {
      this.publishKeychains(this.keychains.map(r => ({...r, state: "unknown", agent: {state: "unknown", keys: null}})), cx);
    } finally { this.readingKeychains = false; }
  }

  // While an unlock window is open for a locked host, read its keychain directly every few
  // seconds, so the lock turns green right after the password instead of after vegad's next
  // probe and registry round (up to about 80 s). One probe per host across mod copies.
  probeOpenPopups(cx) {
    const popups = shared("vega.keychain-popups") ?? {};
    const last = shared("vega.keychain-probe-at") ?? {};
    for (const host of Object.keys(popups)) {
      if ((this.keychains ?? []).find(r => r.host === host)?.state !== "locked") continue;
      if (Date.now() - (last[host] ?? 0) < 4000) continue;
      setShared("vega.keychain-probe-at", {...(shared("vega.keychain-probe-at") ?? {}), [host]: Date.now()});
      const check = 'security show-keychain-info "$HOME/Library/Keychains/login.keychain-db"';
      cx.spawn(async (cx) => {
        try {
          let code;
          if (host === this.localKeychainHost) code = (await exec("sh", ["-c", check])).code;
          else {
            const r = await exec("hc", ["exec", "--json", "--on", host, "--timeout", "8", "--", "sh", "-c", check]);
            code = r.code === 0 ? JSON.parse(r.stdout).code : null;
          }
          if (code !== 0) return;
          setShared("vega.keychain-unlocked-at", {...(shared("vega.keychain-unlocked-at") ?? {}), [host]: Date.now()});
          this.applyKeychains(this.lastKeychainRows ?? [], this.lastKeychainAt ?? 0, cx);
        } catch (_) {}
      });
    }
  }

  applyKeychains(rows, at, cx) {
    this.lastKeychainRows = rows; this.lastKeychainAt = at;
    const now = Date.now()/1000;
    // A direct unlock seen by probeOpenPopups wins over older registry samples.
    const unlockedAt = shared("vega.keychain-unlocked-at") ?? {};
    const keychains = rows.filter(r => /^[a-zA-Z0-9_-]+$/.test(r.host)).map(r => {
      const state = now-at <= 180 && now-r.at <= 180 && ["locked", "unlocked"].includes(r.state) ? r.state : "unknown";
      const seen = unlockedAt[r.host];
      const agent = now-at <= 180 && now-r.at <= 180 ? r.agent : null;
      const row = {host: r.host, state, since: r.since ?? null, agent: {state: agent?.state ?? "unknown", keys: agent?.keys ?? null}};
      return seen && seen > r.at * 1000 && state !== "unlocked" ? {...row, state: "unlocked", since: Math.floor(seen / 1000)} : row;
    });
    this.publishKeychains(keychains, cx);
    for (const row of this.keychains) {
      const key = `${row.host}/${row.since}`;
      // An unlock keeps the window: its title turns green, the Slayer closes it (closeKeychain).
      if (row.state !== "locked") continue;
      const seen = shared("vega.keychain-seen") ?? [];
      if (!seen.includes(key)) {
        setShared("vega.keychain-seen", [...seen, key]);
        this.openKeychain(row, cx);
      }
    }
  }

  publishKeychains(rows, cx) {
    // Probe timestamps drive freshness above, but never appear in either view.
    const sig = JSON.stringify(rows);
    if (sig !== JSON.stringify(shared("vega.keychains") ?? [])) setShared("vega.keychains", rows);
    if (sig === JSON.stringify(this.keychains)) return;
    this.keychains = rows;
    cx.notify();
  }

  openKeychain(row, cx) {
    const pending = (shared("vega.keychain-opening") ?? []).filter(p => p.session === KEYCHAIN_SESSION && Date.now()-p.at < 60000);
    if (row.state !== "locked" || pending.some(p => p.host === row.host)) return;
    setShared("vega.keychain-opening", [...pending, {host: row.host, at: Date.now(), session: KEYCHAIN_SESSION}]);
    cx.spawn(async (cx) => {
      try {
        const old = (shared("vega.keychain-popups") ?? {})[row.host];
        let terminal = terminals().some(t => t.address === old?.terminal && t.state === "live") ? old.terminal : null;
        if (!terminal) {
          const args = ["run", "--json", "--bg", "--no-parent", "--no-notify"];
          if (row.host !== this.localKeychainHost) args.push("--on", row.host);
          args.push("--", "sh", "-c", unlockScript, "keychain-unlock", row.host);
          const r = await exec("hc", args);
          if (r.code !== 0) throw new Error("Could not create unlock terminal");
          terminal = JSON.parse(r.stdout).address;
          if (typeof terminal !== "string" || !terminal) throw new Error("Missing unlock terminal address");
        }
        const current = (shared("vega.keychains") ?? []).find(r => r.host === row.host);
        if (current?.state === "unlocked" || current?.since !== row.since) {
          await exec("hc", ["kill", terminal]); return;
        }
        if (old?.session === KEYCHAIN_SESSION) closeOverlay(old.overlay);
        const overlay = openOverlay({kind: "window", key: `vega-keychain-${row.host}`, width: 720, height: 380,
          layout: {type: "column", children: [
            {type: "block", size: {px: 32}, content: {mod: "vega", props: {keychainTitle: row.host}}},
            {type: "block", content: {terminal}},
          ]}});
        setShared("vega.keychain-popups", {...shared("vega.keychain-popups"), [row.host]: {terminal, overlay, session: KEYCHAIN_SESSION}});
      } catch (_) {
        notify({title: `${row.host}: unlock terminal unavailable`, body: "Click the red lock to retry.", level: "error"});
      } finally {
        setShared("vega.keychain-opening", (shared("vega.keychain-opening") ?? []).filter(p => p.host !== row.host));
        cx.notify();
      }
    });
  }

  // One lock: the focused terminal's machine (local terminals: this host). Unlock popups for
  // other machines still open on their own when those lock.
  keychainSegments(t) {
    const f = focused()?.terminal ?? "";
    const host = (f.includes("/") ? f.split("/")[0] : this.localKeychainHost ?? "").toLowerCase();
    return (this.keychains ?? []).filter(row => row.host === host).map(row => div().id(`keychain-${row.host}`).px(4)
      .text_color(row.state === "locked" ? t.ansi1 : row.state === "unlocked" && ["ready", "unused"].includes(row.agent?.state) ? t.ansi2 : t.dim)
      .tooltip(`${row.host}: login keychain ${row.state} since ${new Date(row.since*1000).toLocaleString()}\n${row.agent?.state === "unused" ? "SSH: no local.ssh-agent on this host; the default agent and UseKeychain serve SSH." : `SSH ~/.ssh/agent.sock: ${row.agent?.state ?? "unknown"}${row.agent?.keys != null ? ` · ${row.agent.keys} keys` : ""}\n${row.agent?.state === "ready" ? "Loaded keys are usable by any process of this user." : "hc uses a Background session. Check the Aqua local.ssh-agent LaunchAgent; in Terminal.app run ssh-add --apple-use-keychain <key>, then ssh-add --apple-load-keychain with SSH_AUTH_SOCK=$HOME/.ssh/agent.sock."}`}`)
      .on_click((_e, cx) => { if (row.state === "locked") this.openKeychain(row, cx); })
      .child(svg("mods/vega/lock.svg").size(13))
      .when(row.agent?.state !== "unused", el => el.child(` ${row.agent?.keys ?? "?"}`)));
  }

  // The focused terminal's project and that project's live UAC (same machine first).
  context() {
    const all = terminals().filter(x => x.state === "live");
    const f = focused();
    const term = all.find(x => x.address === f?.terminal);
    const project = term?.labels?.["vega.project-id"] ?? null;
    const machine = term?.address?.includes("/") ? term.address.split("/")[0] : "";
    const uacs = all.filter(x => x.labels?.["vega.role"] === "uac" && x.labels?.["vega.project-id"] === project);
    const uac = uacs.find(x => (x.address.includes("/") ? x.address.split("/")[0] : "") === machine) ?? uacs[0] ?? null;
    const kind = (term?.labels?.["vega.harness"] || term?.program?.key || term?.agent || "").toLowerCase();
    return { project, term, uac, kind };
  }

  // vega's --json views for the context project; local checkouts only (remote ones show badges).
  async readContext(cx) {
    const ctx = this.ctx;
    if (!ctx?.project || this.readingContext) return;
    this.readingContext = true;
    const local = ctx.uac && !ctx.uac.address.includes("/");
    // The registry checkout, not the terminal's cwd: that is the login shell's folder, which
    // drifts (a UAC started from another repo read that repo's beads).
    const cwd = (shared("vega.badges") ?? []).find(r => r.project === ctx.project && !r.machine)?.checkout ?? ctx.uac?.cwd;
    const json = async (program, args) => {
      try {
        const r = await exec(program, args, { cwd, timeout: 10000 });
        return r.code === 0 ? JSON.parse(r.stdout.slice(r.stdout.indexOf("{"))) : null;
      } catch (_) { return null; }
    };
    const [asks, ci, capacity, sync, beads] = await Promise.all([
      local ? json("vega", ["notify", "list", "--project", ctx.project, "--json"]) : null,
      local ? json("vega", ["ci", "--json"]) : null,
      json("vega", ["capacity", "--json"]),
      json("vega", ["bd", "status", "--json"]),
      local ? json("bd", ["status", "--json"]) : null]);
    this.readingContext = false;
    if (this.ctx?.project !== ctx.project) return; // focus moved meanwhile
    const data = {
      asks: asks?.asks?.length ?? null,
      ci: ci?.watches ?? null,
      capacity: capacity?.windows?.filter(w => w.binding) ?? [],
      sync: sync?.projects?.find(p => p.project === ctx.project)?.state ?? null,
      beads: beads?.summary ?? null,
    };
    const sig = JSON.stringify(data);
    if (sig !== this.ctxSig) { this.ctxSig = sig; this.ctxData = data; cx.notify(); }
  }

  openProject(tab) {
    const ctx = this.ctx;
    if (!ctx?.project) return;
    openProjectWindow({ projectConfig: ctx.project, uac: ctx.uac?.address ?? null, tab });
  }

  contextSegments(t) {
    const ctx = this.ctx;
    if (!ctx?.project) return [];
    const machine = ctx.uac?.address?.includes("/") ? ctx.uac.address.split("/")[0] : "";
    const badge = (shared("vega.badges") ?? []).find(r => r.project === ctx.project && (r.machine || "") === machine) ?? {};
    const d = this.ctxData ?? {};
    const seg = (id, tab, children, tip) => h_flex().id(`ctx-${id}`).gap(6).items_center().px(4).rounded(4).cursor_pointer()
      .tooltip(tip)
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
      .on_click((_e, cx) => { cx.stop_propagation(); this.openProject(tab); })
      .children(children);
    const count = (icon, n, color) => div().text_color(n > 0 ? color : t.dim).child(`${icon} ${n ?? "–"}`);
    const name = ctx.uac?.labels?.["vega.project"] || ctx.project.split("/").pop();
    const out = [
      div().w(1).h(14).bg(t.border),
      seg("needs", (badge.decisions ?? 0) > 0 ? "decisions" : "overview", [
        div().text_color(t.foreground).child(name),
        count("⚖", badge.decisions ?? 0, t.blocked), count("⚠", d.asks ?? 0, t.blocked), count("✉", badge.notes ?? 0, t.foreground)],
        "Decisions · asks · notes: open the project window"),
    ];
    if (d.beads) out.push(seg("beads", "board", [count("◐", d.beads.in_progress_issues ?? 0, t.working), count("○", d.beads.ready_issues ?? 0, t.done)], "Beads in progress · ready: open the board"));
    if (d.ci) {
      const bad = d.ci.some(w => /red|fail/.test(w.verdict ?? w.state ?? ""));
      const run_ = d.ci.some(w => !/green|pass|success|red|fail/.test(w.verdict ?? w.state ?? ""));
      out.push(seg("ci", "overview", [div().text_color(bad ? t.blocked : run_ ? t.working : t.dim).child(`CI ${d.ci.length ? (bad ? "✗" : run_ ? "…" : "✓") : "–"}`)], "CI watches"));
    }
    const provider = PROVIDER[ctx.kind] ?? null;
    const w = provider && d.capacity?.find(w => w.provider === provider);
    if (w) out.push(seg("capacity", "overview", [div().text_color(w.left_percent < 20 && !w.override ? t.blocked : t.muted)
      .child(`${provider} ${Math.round(w.left_percent)} %${w.override ? " ⚑" : ""}`)], `Capacity of the focused agent's provider (${w.window})`));
    if (d.sync) out.push(seg("sync", "overview", [div().text_color(d.sync === "ok" ? t.dim : t.blocked).child(`beads ${d.sync === "ok" ? "✓" : d.sync}`)], "Beads sync (vega bd status)"));
    return out;
  }

  open() {
    openOverlay({mod: "vega-inbox", kind: "window", key: "vega-inbox", keep: true, width: 620, height: 520});
  }

  async badges(cx) {
    const result = await exec("python3", ["-c", readBadges, JSON.stringify(this.machines ?? []), JSON.stringify([...this.windowsMachines()])]);
    if (result.code !== 0) throw new Error("badge reader unavailable");
    const data = JSON.parse(result.stdout);
    this.machines = data.machines ?? this.machines;
    // A host with no starter has no supported badge runtime yet either (native
    // Windows may lack python3). Keep its diagnostic in the provisioning state.
    const errors = (data.errors ?? []).filter(e => !this.started?.get(e.source)?.notProvisioned);
    this.readErrors(errors, cx);
    const failed = new Set(errors.map(e => e.source));
    // Keep prior rows only for a failed source and only when that row did not arrive.
    const key = r => JSON.stringify([r.machine || "", r.project]);
    const received = new Set(data.rows.map(key));
    data.rows.push(...(shared("vega.badges") ?? []).filter(r => failed.has(r.machine || "local") && !received.has(key(r))));
    const now = Date.now()/1000;
    const rows = data.rows.filter(r => now-r.at <= 60);
    // A changed timestamp renews freshness, but never reopens an old decision.
    const serialized = JSON.stringify(rows);
    if (serialized !== this.lastBadges) {
      this.lastBadges = serialized;
      setShared("vega.badges", rows);
      // The command exists only while the inbox window runs; a closed one would toast an error.
      if (shared("vega.inbox-open")) run("vega-inbox.refresh");
    }
    const fresh = rows.flatMap(r => (r.decision_texts ?? []).map(d => ({...d, key: `${r.machine || ""}/${r.project}/${d.id}`}))).filter(d => !this.seen.has(d.key));
    if (fresh.length) {
      for (const d of fresh) this.seen.add(d.key);
      setShared("vega.seen-decisions", [...this.seen]);
      setShared("vega.inbox-project", null);
      if (!shared("vega.inbox-open")) this.open(); // Scratch-app probe: kind window preserves keyboard focus.
      notify({title: `${fresh.length} new decision${fresh.length === 1 ? "" : "s"}`,
        body: fresh[0].title, action: {name: "vega.inbox"}});
    }
    if (!this.watching) {
      this.watching = true;
      cx.spawn(async (cx) => {
        try {
          for (;;) { await watchFolder(data.folder); await this.badges(cx); }
        } catch (_) { /* Missing folder/watcher failure: retry on the status timer. */ }
        finally { this.watching = false; }
      });
    }
  }

  readErrors(errors, cx) {
    const previous = this.failures ?? new Map();
    this.failures = new Map(errors.map(e => [e.source, (previous.get(e.source) ?? 0) + 1]));
    const error = errors.filter(e => this.failures.get(e.source) >= 3).map(e => e.message).join("; ") || null;
    const changed = error !== (this.error ?? null);
    this.error = error;
    if (changed) cx.notify();
  }

  async refresh(cx) {
    if (this.refreshing) return;
    this.refreshing = true;
    let state = "unavailable";
    try {
      const result = await exec(`${home()}/.local/bin/vega-post`, ["relay", "status", "--json"]);
      if (result.code === 0) {
        const status = JSON.parse(result.stdout);
        if (typeof status.running === "boolean") state = status.running ? "running" : "stopped";
      }
    } catch (_) {}
    try { await this.badges(cx); }
    catch (_) { this.readErrors([{source: "reader", message: "badge reader unavailable"}], cx); }
    finally { this.refreshing = false; }
    this.state = state;
    this.startRemotes(cx);
  }

  // Machines seen to run Windows (the starter's marker).
  // Remembered across restarts and shared, so no mod starts python3 there.
  windowsMachines() {
    if (!this.windows) {
      try { this.windows = new Set(JSON.parse(localStorage.getItem("windows-machines") ?? "[]")); } catch (_) { this.windows = new Set(); }
      setShared("vega.windows-machines", [...this.windows]);
    }
    return this.windows;
  }
  markWindows(name) {
    const set = this.windowsMachines();
    if (set.has(name)) return;
    set.add(name);
    try { localStorage.setItem("windows-machines", JSON.stringify([...set])); } catch (_) {}
    setShared("vega.windows-machines", [...set]);
  }

  // Starts vegad on every connected hc machine: when it turns connected, then every few
  // minutes (a failure retries after a minute). A failure shows after three in a row.
  async startRemotes(cx) {
    if (this.starting) return;
    this.starting = true;
    this.started ??= new Map();
    try {
      const live = (this.machines ?? []).filter(m => m.state === "connected").map(m => m.name);
      for (const name of [...this.started.keys()]) if (!live.includes(name)) this.started.delete(name);
      const due = live.filter(name => (this.started.get(name)?.next ?? 0) <= Date.now());
      await Promise.all(due.map(async name => {
        let ok = false, notProvisioned = false;
        try {
          const start = async argv => {
            const r = await exec("python3", ["-c", startRelay, "hc", "exec", "--json", "--on", name, "--timeout", "20", "--", ...argv]);
            const outer = r.code === 0 ? JSON.parse(r.stdout) : {code: -1};
            const raw = outer.stdout || (outer.code === 1 ? outer.stderr : "");
            return {outer, result: raw ? JSON.parse(raw) : {}};
          };
          // A known Windows machine starts vega-post.exe directly, no sh probe.
          const known = this.windowsMachines().has(name);
          let {outer, result} = known ? {outer: {}, result: {}} : await start(["sh", "-c", remoteStart]);
          const missing = (program) => [0, 1].includes(outer.code) && result.error?.kind === "spawn_failed" && result.error?.message === `cannot start ${program}: program not found`;
          // hc encodes stdout in base64. Require both the reserved exit and its marker.
          const marked = (code, stdout) => outer.code === 0 && result.code === code && result.stdout === stdout && !result.timed_out && !result.signal;
          notProvisioned = marked(77, "dmVnYS1ub3QtcHJvdmlzaW9uZWQK");
          if (known || missing("sh") || marked(78, "d2luZG93cwo=")) {
            this.markWindows(name);
            ({outer, result} = await start(["vega-post.exe", "relay", "start"]));
            notProvisioned = missing("vega-post.exe");
          }
          ok = Boolean(outer.skipped) || (outer.code === 0 && result.code === 0 && !result.timed_out && !result.signal);
        } catch (_) {}
        if (notProvisioned && !this.started.get(name)?.notProvisioned) console.log(`vega: hc ${name} not provisioned (vega starter unavailable)`);
        const fails = ok || notProvisioned ? 0 : (this.started.get(name)?.fails ?? 0) + 1;
        this.started.set(name, {next: Date.now() + (ok || notProvisioned ? START_OK_MS : START_RETRY_MS), fails, notProvisioned});
      }));
      const bad = [...this.started].filter(([, v]) => v.fails >= 3).map(([name]) => `hc ${name} vegad start failed`);
      const error = bad.join("; ") || null;
      const changed = error !== (this.startError ?? null);
      this.startError = error;
      if (changed) cx.notify();
    } finally { this.starting = false; }
  }

  // The shipped status line (workspace-status) without the palette hint; vega's own
  // work (badges, vegad, inbox) runs in the background and shows nothing here.
  // The window's close: the overlay and its dedicated unlock terminal (only that one).
  closeKeychain(host, cx) {
    const popup = (shared("vega.keychain-popups") ?? {})[host];
    closeOverlay(popup?.session === KEYCHAIN_SESSION ? popup.overlay : this.overlay);
    if (!popup) return;
    const popups = {...shared("vega.keychain-popups")}; delete popups[host];
    setShared("vega.keychain-popups", popups);
    cx.spawn(async () => { try { await exec("hc", ["kill", popup.terminal]); } catch (_) {} });
  }

  render(_cx) {
    const t = theme();
    if (this.keychainTitle) {
      const row = (shared("vega.keychains") ?? []).find(r => r.host === this.keychainTitle);
      const state = row?.state ?? "unknown";
      const when = row?.since ? new Date(row.since * 1000).toLocaleTimeString() : "";
      return h_flex().size_full().items_center().gap(8).px(10).bg(t.chrome).text_color(t.foreground)
        .child(svg("mods/vega/lock.svg").size(13).text_color(state === "locked" ? t.ansi1 : state === "unlocked" ? t.ansi2 : t.dim))
        .child(div().font_semibold().child(`Login keychain · ${this.keychainTitle}`))
        .child(div().text_color(t.dim).child(`${state}${when ? ` since ${when}` : ""}`))
        .child(div().flex_1())
        .child(div().id("keychain-close").px(6).cursor_pointer().tooltip("Close this window and its unlock terminal").child("×")
          .on_mouse_down("left", (_e, cx) => cx.stop_propagation())
          .on_click((_e, cx) => { cx.stop_propagation(); this.closeKeychain(this.keychainTitle, cx); }));
    }
    const space = spaces().find(s => s.active);
    const list = agents();
    const shown = [this.error, this.startError].filter(Boolean).join("; ");
    const needs = list.filter(a => a.status === "blocked").length;
    const label = (icon, text) => h_flex().gap(6).items_center().child(svg(`mods/workspace-chrome/${icon}.svg`).size(13)).child(text);
    return h_flex().size_full().px(14).gap(16).items_center().bg(t.chrome).border_t(1).border_color(t.border).text_size(11.8).text_color(t.muted)
      .child(label(space?.machine ? "server" : "monitor", space?.machine ?? "This computer"))
      .when(Boolean(space?.branch), el => el.child(label("branch", space.branch)))
      .child(h_flex().gap(6).items_center().child(div().size(6).rounded(3).bg(t.dim)).child(`${list.length} agents`)
        .when(needs > 0, el => el.child(div().text_color(t.blocked).child(`· ${needs} needs you`))))
      .children(this.contextSegments(t))
      .child(div().flex_1())
      .children(this.keychainSegments(t))
      // A failed badge read or remote vegad start (a machine unreachable, a reader error) shows at the right end.
      .when(Boolean(shown), el => el.child(div().id("vega-error").truncate().text_color(t.blocked).tooltip(shown).child(`vega: ${shown}`)));
  }
}
