import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { exec, hc, readTextFile, appHome, spaces, panes, terminals, theme, focused, notify, shared, setShared, window } from "herdr";
import { attribute, privateTarget, selectedProject, serviceAddress, projectContext, spaceOf, LINK_FORWARDS, LINK_OWNER, rewriteLink, loopbackLink } from "./model.js";

// Phase 2 (vega-nic.19): the local `vega browser ls --json` view published for
// the sidebar's badge too. One payload, refreshed with the panel (manual),
// never on a timer. `loose` are non-global browser processes no listed session
// claims (Playwright leftovers, UUID profiles): listed, never closed here.
const browserPayload = (data, at) => {
  const sessions = (data?.sessions ?? []).filter(s => s.state !== "closed");
  const claims = new Set(sessions.map(s => `${s.session}-profile`));
  const loose = new Map();
  for (const b of data?.browsers ?? []) {
    if (b.global || !b.user_data_dir) continue;
    const dir = b.user_data_dir.split("/").at(-1);
    if (claims.has(dir)) continue;
    const row = loose.get(b.user_data_dir) ?? {pid: b.pid, headed: false, n: 0};
    loose.set(b.user_data_dir, {pid: Math.min(row.pid, b.pid), headed: row.headed || b.headed, n: row.n + 1});
  }
  return {
    at,
    sessions: sessions.map(s => ({session: s.session, colour: s.colour ?? "#808080", state: s.state,
      pane: s.pane ?? null, project: s.project ?? null, headed: s.headed ?? null, age: s.age ?? null})),
    loose: [...loose.values()],
  };
};
const browserAge = seconds => {
  if (seconds == null) return "";
  const m = Math.floor(seconds / 60);
  if (m < 1) return "<1m";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h}h` : `${Math.floor(h / 24)}d`;
};

const APP_SCHEMES = /^(mysql|postgres|redis):\/\//i;
// What a click does, for the tooltip.
const openHint = row => {
  const url = serviceAddress(row);
  if (/^https?:\/\//i.test(url) && row.kind !== "CDP") return row.machine ? "Click: forward and open in the browser" : "Click: open in the browser";
  if (APP_SCHEMES.test(url)) return `Click: open ${url.split(":")[0]}:// in its app (else copy)`;
  if (!row.machine && row.app) return `Click: bring ${row.app.split("/").at(-1).replace(/\.app$/, "")} forward`;
  return "Click: copy the address";
};

export default class Services extends View {
  init(_props, cx) {
    this.showAgentPorts = false;
    this.rows = []; this.errors = []; this.forwards = new Map(); this.pending = new Set();
    this.opened = new Map(); this.showErrors = false; this.showBrowsers = false;
    this.browsers = null; this.browserError = null; this.browserClosing = new Set(); this.browserConfirm = new Set();
    this.owner = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
    this.next = 0; this.targets = new Map();
    this.helper = `${appHome()}/mods/vega-services/helper.py`;
    this.refresh(cx);
  }
  async call(action, args = [], owner = this.owner) {
    const r = await exec("python3", [this.helper, action, owner, ...args], {timeout: 60000});
    const data = JSON.parse(r.stdout);
    if (r.code || data.error) throw new Error(data.error || r.stderr || "Services helper failed");
    return data;
  }
  refresh(cx) {
    if (this.reading || this.closed) return;
    this.reading = true;
    cx.spawn(async cx => {
      const errors = [], rows = [];
      // The browsers read rides along with the services refresh (never more
      // often): one local exec, its rows published for the sidebar badge too.
      const browsers = cx.spawn(async cx => {
        try {
          const r = await exec("vega", ["browser", "ls", "--json"], {timeout: 20000});
          if (r.code !== 0) throw new Error((r.stderr || r.stdout || `vega browser ls failed (${r.code})`).trim().split("\n")[0]);
          const data = JSON.parse(r.stdout.slice(r.stdout.indexOf("{")));
          if (data.error) throw new Error(String(data.error));
          this.browsers = browserPayload(data, Date.now() / 1000);
          this.browserError = null;
        } catch (e) { this.browserError = String(e.message ?? e); }
        setShared("vega.browsers", this.browsers ?? {at: Date.now() / 1000, sessions: []});
      });
      // Project names as the sidebar shows them (`vega project config`).
      const names = cx.spawn(async () => {
        try {
          const r = await exec("vega", ["project", "config", "--json"], {timeout: 15000});
          const projects = r.code ? null : JSON.parse(r.stdout)?.projects;
          if (projects && typeof projects === "object") this.projectNames = projects;
        } catch {}
      });
      try {
        const script = await readTextFile(this.helper);
        const inventory = await hc(["machine", "ls", "--json"]);
        if (inventory.code) throw new Error(inventory.stderr || inventory.stdout);
        this.targets = new Map((JSON.parse(inventory.stdout).machines ?? []).filter(m => !m.temporary && !m.via).map(m => [m.name, m.target]));
        const allSpaces = spaces(), allTerms = terminals(), allPanes = panes();
        // No python3 on Windows machines (Store alias leak, see the vega mod); the
        // scan has nothing to report there anyway.
        const windows = new Set(shared("vega.windows-machines") ?? []);
        const machines = [...new Set(allSpaces.map(s => s.machine ?? null))].filter(m => !windows.has(m));
        await Promise.all(machines.map(async machine => {
          try {
            const r = await exec("python3", ["-c", script, "scan"], {on: machine, timeout: 30000});
            const data = JSON.parse(r.stdout);
            if (r.code || data.error) throw new Error(data.error || r.stderr);
            rows.push(...attribute(data, machine, allTerms, allSpaces, allPanes));
          } catch (e) { errors.push(`${machine ?? "local"}: ${e.message ?? e}`); }
        }));
        for (const [key, f] of this.forwards) {
          try {
            if (!(await this.call("status", [f.id])).alive) this.forwards.delete(key);
          } catch (e) { errors.push(String(e.message ?? e)); }
        }
        // Link forwards (link.js) outlive this panel; drop only the dead ones.
        const links = {...(shared(LINK_FORWARDS) ?? {})};
        let dropped = false;
        for (const [key, f] of Object.entries(links)) {
          try {
            if (!(await this.call("status", [f.id], LINK_OWNER)).alive) { delete links[key]; dropped = true; }
          } catch (e) { errors.push(String(e.message ?? e)); }
        }
        if (dropped) setShared(LINK_FORWARDS, links);
        this.rows = rows.sort((a,b) => a.project.localeCompare(b.project) || a.space.localeCompare(b.space) || a.port - b.port);
        // Keep forwards visible after a listener disappears, so Stop remains available.
        for (const [key, f] of this.forwards) if (!rows.some(r => r.key === key)) this.rows.push({...f.row, gone: true});
        await browsers; await names;
      } catch (e) { errors.push(String(e.message ?? e)); }
      this.errors = errors; this.reading = false;
      if (!this.closed) cx.notify();
    });
  }
  forwardKey(row) {
    if (this.forwards.has(row.key)) return row.key;
    for (const [key, f] of this.forwards) {
      if (f.row?.machine === row.machine && f.row?.host === row.host && f.row?.also_forward?.includes(row.port)) return key;
    }
    return row.key;
  }
  forwardFor(row) {
    const key = this.forwardKey(row), f = this.forwards.get(key);
    return f && key !== row.key ? {...f, local: row.port} : f;
  }
  toggle(row, cx, openAfter = false) {
    if (this.pending.has(row.key) || this.closed) return;
    const existingKey = this.forwardKey(row), existing = this.forwards.get(existingKey), target = this.targets.get(row.machine);
    if (!existing && (row.gone || !row.machine || !privateTarget(target) || !privateTarget(row.machine))) return;
    this.pending.add(row.key);
    cx.spawn(async cx => {
      try {
        if (existing && !openAfter) { await this.call("stop", [existing.id]); this.forwards.delete(existingKey); }
        else if (!existing) {
          const id = String(++this.next);
          const args = [id, target, row.host, String(row.port)];
          if (row.registered) args.push("same", ...(row.also_forward ?? []).map(String));
          const f = await this.call("start", args);
          if (this.closed) await this.call("stop", [id]);
          else this.forwards.set(row.key, {...f, id, row});
        }
        if (openAfter && !this.closed) this.openTarget(serviceAddress(row, this.forwardFor(row)), cx);
        this.errors = [];
      } catch (e) { this.errors = [String(e.message ?? e)]; }
      this.pending.delete(row.key);
      if (!this.closed) cx.notify();
    });
    cx.notify();
  }
  stopLink(key, cx) {
    const f = (shared(LINK_FORWARDS) ?? {})[key];
    if (!f || this.pending.has(key) || this.closed) return;
    this.pending.add(key);
    cx.spawn(async cx => {
      try {
        await this.call("stop", [f.id], LINK_OWNER);
        const links = {...(shared(LINK_FORWARDS) ?? {})};
        delete links[key];
        setShared(LINK_FORWARDS, links);
        this.errors = [];
      } catch (e) { this.errors = [String(e.message ?? e)]; }
      this.pending.delete(key);
      if (!this.closed) cx.notify();
    });
    cx.notify();
  }
  // Forwards made by Ctrl/Cmd-clicked links (link.js), as rows under the
  // clicked terminal's project and space. A scanned row for the same remote
  // port is folded in (its title), so a port shows once.
  linkRows(scanned) {
    const all = terminals(), allSpaces = spaces(), context = projectContext(all);
    return Object.entries(shared(LINK_FORWARDS) ?? {}).map(([key, f]) => {
      const term = all.find(x => x.address === f.terminal);
      const space = (term && spaceOf(term, allSpaces)) || allSpaces.find(x => x.id === f.space);
      const match = scanned.find(r => r.machine === f.machine && r.port === f.port && !r.gone);
      const project = (term && context.ofTerm(term)) || context.bySpace.get(space?.id) || match?.project || "Other spaces";
      return {key: `link:${key}`, link: key, f, machine: f.machine, port: f.port, project, match,
        space: space?.id ?? "", spaceName: space?.name ?? "Clicked links", title: match?.title || match?.name || "Clicked link"};
    });
  }
  // One line per service (status dot, name, action); the details move to the
  // tooltip so a long project list stays scannable.
  line(t, id, color, label, tip, onClick, action, note = "") {
    return h_flex().id(`row-${id}`).flex_none().gap(6).items_center().px(4).py(2).rounded(4).hover(s => s.bg(t.hover))
      .child(div().w(7).h(7).rounded(4).flex_none().bg(color))
      .child(h_flex().id(id).flex_1().min_w(0).gap(6).items_center().tooltip(tip).on_click((_e, cx) => onClick(cx))
        .child(div().flex_none().max_w(160).truncate().child(label))
        .when(Boolean(note), el => el.child(div().flex_1().min_w(0).truncate().text_size(11).text_color(t.dim).child(note))))
      .when(Boolean(action), el => el.child(action));
  }
  linkCard(t, button, row) {
    const {f} = row, link = loopbackLink(f.url), url = link ? rewriteLink(link, f.local) : f.url;
    const tip = [`Forwarded · clicked link${f.terminal ? " in " + f.terminal : ""}`, `Local forward → ${f.machine}:${f.port} · stays open after the panel closes`, url].join("\n");
    return this.line(t, `link-open-${row.link}`, t.accent, `${row.title} :${f.port}`, tip, cx => cx.open_url(url),
      button(`link-stop-${row.link}`, this.pending.has(row.link) ? "Working…" : "Stop", cx => this.stopLink(row.link, cx)));
  }
  serviceLine(t, button, row) {
    const f = this.forwardFor(row), busy = this.pending.has(row.key) || this.pending.has(this.forwardKey(row));
    const allowed = row.machine && privateTarget(row.machine) && privateTarget(this.targets.get(row.machine));
    const url = serviceAddress(row, f);
    const tip = [
      `${f ? "Forwarded" : row.gone ? "Stopped" : "Running"} · ${row.machine ?? "local"}${f && row.gone ? " · remote listener stopped" : ""}`,
      row.description,
      row.detail,
      openHint(row),
      row.also_forward?.length ? `Bundle · ${[row.port, ...row.also_forward].join(" + ")} · same local ports` : null,
      f ? `Local forward → ${row.machine}:${row.port}` : row.machine ? `Remote port · ${row.machine}:${row.port}` : `Local port · ${row.port}`,
      url,
      row.machine && !allowed ? "Read only · private SSH hosts only" : null,
    ].filter(Boolean).join("\n");
    const color = f ? t.accent : row.gone ? t.dim : (t.done ?? t.foreground);
    const action = (f || (allowed && !row.gone)) ? button(`forward-${row.key}`, busy ? "Working…" : f ? f.row?.also_forward?.length ? "Stop bundle" : "Stop" : "Forward", cx => this.toggle(row, cx)) : null;
    const note = [row.kind, row.description || row.detail?.replace(/^(Dolt SQL server|Chrome DevTools Protocol|SOCKS proxy \(ssh -D\))(?: · | |$)/, "")]
      .filter(Boolean).join(" · ");
    return this.line(t, `address-${row.key}`, color, `${row.title || row.name} :${row.port}`, tip, cx => this.activate(row, cx), action, note);
  }
  // The sidebar's project label: its configured name, else the repo name.
  projectLabel(project) {
    return this.projectNames?.[project]?.name || project.replace(/\/$/, "").split("/").at(-1).replace(/\.git$/, "");
  }
  // Projects open by focus, like the left sidebar: the focused project (all
  // for a focused uber) is expanded; a click overrides until focus returns.
  toggleGroup(key, open, cx) {
    this.opened.set(key, !open);
    cx.notify();
  }
  async close() {
    this.closed = true;
    await this.call("close");
  }
  // Web pages go to the browser; database URLs (mysql://, postgres://,
  // redis://) to the app macOS registered for them; anything else is copied.
  openTarget(url, cx) {
    if (/^https?:\/\//i.test(url)) return cx.open_url(url);
    cx.spawn(async () => {
      const r = await exec("open", [url], {timeout: 10000}).catch(e => ({code: 1, stderr: String(e)}));
      if (r.code) {
        cx.write_to_clipboard(url);
        notify({title: `No app opens ${url.split(":")[0]}://`, body: `Copied ${url}. A client such as TablePlus or Sequel Ace registers it.`, timeout: 4000});
      }
    });
  }
  activate(row, cx) {
    if (this.closed || this.pending.has(row.key) || (row.gone && !this.forwardFor(row))) return;
    const url = serviceAddress(row, this.forwardFor(row));
    // A CDP port speaks HTTP but is no page: its click brings the browser forward.
    const web = /^https?:\/\//i.test(url) && row.kind !== "CDP";
    const appUrl = APP_SCHEMES.test(url) && window()?.platform === "macos";
    const allowed = row.machine && privateTarget(row.machine) && privateTarget(this.targets.get(row.machine));
    // A local app's own port (CDP, a helper): bring that app forward.
    if (!web && !appUrl && !row.machine && row.app && window()?.platform === "macos") {
      cx.spawn(async () => { await exec("open", ["-a", row.app], {timeout: 10000}).catch(() => null); });
      return;
    }
    if (appUrl && !(row.machine && !allowed)) {
      if (row.machine) this.toggle(row, cx, true); else this.openTarget(url, cx);
      return;
    }
    if (!web || (row.machine && !allowed)) {
      cx.write_to_clipboard(serviceAddress(row));
      notify({title: "Copied address", body: serviceAddress(row), timeout: 1800});
    } else if (row.machine) this.toggle(row, cx, true);
    else cx.open_url(url);
  }
  // One Browsers group (design, phase 2): sessions with colour, owner and
  // state; loose browser processes listed without a close. Closing is
  // explicit and two-step, and only what `vega browser close` allows.
  closeBrowser(session, cx) {
    if (this.browserClosing.has(session) || this.closed) return;
    this.browserClosing.add(session); this.browserConfirm.delete(session);
    cx.spawn(async cx => {
      try {
        const r = await exec("vega", ["browser", "close", session], {timeout: 30000});
        if (r.code !== 0) throw new Error((r.stderr || r.stdout || `close failed (${r.code})`).trim().split("\n")[0]);
        this.browserError = null;
        this.refresh(cx);
      } catch (e) { this.browserError = String(e.message ?? e); }
      this.browserClosing.delete(session);
      if (!this.closed) cx.notify();
    });
    cx.notify();
  }
  browserSection(t, scope) {
    if (!this.browsers && !this.browserError) return null;
    const all = terminals();
    const context = projectContext(all);
    const owner = s => {
      const term = all.find(x => x.state === "live" && (x.address === s.pane || x.address === s.pane?.replace(/^hc:/, "")));
      return {term, project: term ? context.ofTerm(term) : null};
  };
    const sessions = (this.browsers?.sessions ?? []).filter(s => {
      const {project} = owner(s);
      return scope.all || !project || project === scope.project;
    });
    const loose = this.browsers?.loose ?? [];
    if (!sessions.length && !loose.length && !this.browserError) return null;
    const stateColor = s => s === "live" ? t.foreground : s === "stale" ? (t.ansi3 ?? t.working) : t.dim;
    const button = (id, text, action) => div().id(id).px(7).py(3).rounded(4).text_color(t.accent).hover(s => s.bg(t.hover))
      .on_mouse_down("left", (_e,cx) => cx.stop_propagation()).on_click((_e,cx) => action(cx)).child(text);
    const count = sessions.length + loose.length;
    const open = this.showBrowsers;
    const header = h_flex().id("browsers-toggle").gap(6).pt(8).pb(2).items_center().font_semibold().text_color(t.muted)
      .on_click((_e, cx) => { this.showBrowsers = !this.showBrowsers; cx.notify(); })
      .child(div().child(`${open ? "▾" : "▸"} Browsers (${count})`))
      .when(Boolean(this.browserError), el => el.child(div().text_color(t.dim).tooltip(this.browserError).child("⚠")));
    if (!open) return v_flex().id("browsers").flex_none().pt(8).child(header);
    const rows = sessions.map(s => {
      const {term, project} = owner(s);
      const confirming = this.browserConfirm.has(s.session);
      const shape = s.headed == null ? "attached" : s.headed ? "headed" : "headless";
      const where = term ? " · " + term.address : "";
      const age = s.age != null ? " · " + browserAge(s.age) + " old" : "";
      const tip = `${s.state} · ${shape} · ${project ?? "no owner"}${where}${age}\n` +
        (s.pane ? `Owner pane ${s.pane}` : "No owner record; vega browser close is explicit");
      return v_flex().id(`browser-${s.session}`).flex_none()
        .child(h_flex().gap(6).items_center().px(4).py(2).rounded(4).hover(x => x.bg(t.hover))
          .child(div().w(8).h(8).rounded(4).flex_none().bg(s.colour))
          .child(div().flex_1().min_w(0).truncate().text_color(stateColor(s.state)).tooltip(tip).child(`${s.session} · ${shape}`))
          .child(button(`browser-close-${s.session}`,
            this.browserClosing.has(s.session) ? "Closing…" : confirming ? "Close session?" : "Close",
            cx => confirming ? this.closeBrowser(s.session, cx)
              : (this.browserConfirm.clear(), this.browserConfirm.add(s.session), cx.notify()))));
    });
    const looseRows = loose.map(b => {
      const extra = b.n > 1 ? " (" + (b.n - 1) + " more)" : "";
      return h_flex().id(`browser-loose-${b.pid}`).flex_none().gap(6).items_center().px(4).py(2)
        .child(div().w(8).h(8).rounded(4).flex_none().border(1).border_color(t.dim))
        .child(div().flex_1().min_w(0).truncate().text_color(t.muted)
          .tooltip(b.headed ? "headed · no session; not closed by vega" : "headless · no session; not closed by vega")
          .child("unowned browser · pid " + b.pid + extra));
    });
    return v_flex().id("browsers").flex_none().pt(8).gap(2)
      .child(header)
      .children([...rows, ...looseRows]);
  }
  render() {
    const t = theme();
    this.opened ??= new Map();
    const button = (id, text, action) => div().id(id).flex_none().px(7).py(1).rounded(4).text_color(t.accent).hover(s => s.bg(t.hover))
      .on_mouse_down("left", (_e,cx) => cx.stop_propagation()).on_click((_e,cx) => action(cx)).child(text);
    const focus = focused(), scope = selectedProject(focus, terminals());
    if (scope.project !== this.focusProject) { this.focusProject = scope.project; this.opened.delete(scope.project); }
    const linkRows = this.linkRows(this.rows);
    const folded = new Set(linkRows.map(r => r.match?.key).filter(Boolean));
    // Every project is listed (the column stays open); focus decides what is expanded.
    const rows = [...this.rows.filter(row => !folded.has(row.key) && (this.showAgentPorts || !row.agent || row.title || this.forwards.has(row.key))),
      ...linkRows];
    // Scanned rows arrive sorted from refresh; place link rows by the same order.
    if (linkRows.length) rows.sort((a,b) => a.project.localeCompare(b.project) || a.space.localeCompare(b.space) || a.port - b.port);
    const groups = [];
    for (const row of rows) {
      const project = row.global ? "Global services (owner unknown)" : row.project;
      let g = groups.find(x => x.project === project);
      if (!g) groups.push(g = {project, global: Boolean(row.global), rows: []});
      g.rows.push(row);
    }
    for (const g of groups) g.label = g.global ? g.project : this.projectLabel(g.project);
    // The sidebar's drag order (vega.project-order), then by name.
    const order = shared("vega.project-order") ?? [];
    const rank = p => { const i = Array.isArray(order) ? order.indexOf(p) : -1; return i < 0 ? Infinity : i; };
    groups.sort((a, b) => Number(b.global) - Number(a.global) || Number(a.project === "Other spaces") - Number(b.project === "Other spaces")
      || (rank(a.project) - rank(b.project) || 0) || a.label.localeCompare(b.label));
    const browsers = this.browserSection(t, scope);
    const errors = [...this.errors, ...(this.browserError ? [`browsers: ${this.browserError}`] : [])];
    return v_flex().size_full().min_h(0).bg(t.background).rounded(10).border(1).border_color(t.border).text_size(12).text_color(t.foreground)
      .child(h_flex().px(12).h(40).items_center().child(div().flex_1().child("Services"))
        .child(button("agent-ports", this.showAgentPorts ? "Hide agent ports" : "Show agent ports", cx => { this.showAgentPorts = !this.showAgentPorts; cx.notify(); }))
        .child(button("refresh", this.reading ? "Reading…" : "Refresh", cx => this.refresh(cx))))
      // Scan failures (a host offline, a slow scan) are not the user's to fix
      // here: one quiet line, expandable, instead of red blocks.
      .when(errors.length > 0, el => el.child(v_flex().px(12).pb(4).text_color(t.dim)
        .child(div().id("errors-toggle").truncate().tooltip(errors.join("\n"))
          .on_click((_e, cx) => { this.showErrors = !this.showErrors; cx.notify(); })
          .child(`${this.showErrors ? "▾" : "▸"} ${errors.length} ${errors.length === 1 ? "host or read" : "hosts or reads"} failed`))
        .when(Boolean(this.showErrors), el => el.children(errors.map(e => div().pl(12).child(e))))))
      .child(v_flex().id("services-list").flex_1().min_h(0).overflow_y_scroll().px(10).pb(10).gap(1)
        .children(groups.map(g => {
          const current = !g.global && (scope.all || g.project === scope.project);
          const open = this.opened.get(g.project) ?? (g.global || current);
          let sub = "";
          return v_flex().flex_none().gap(1)
            .child(h_flex().id(`group-${g.project}`).pt(8).h(30).px(2).gap(6).items_center().rounded(6).font_semibold().hover(x => x.bg(t.hover))
              .text_color(current ? t.foreground : t.muted)
              .on_click((_e, cx) => this.toggleGroup(g.project, open, cx))
              .child(div().flex_none().text_color(current ? t.accent : t.dim).child(open ? "▾" : "▸"))
              .child(div().flex_1().min_w(0).truncate().tooltip(g.project).child(g.label))
              .child(div().flex_none().text_color(t.dim).child(String(g.rows.length))))
            .when(open, el => el.children(g.rows.flatMap(row => {
              const label = g.global ? null : `${row.spaceName} · ${row.machine ?? "local"}`;
              const changed = label && label !== sub; sub = label ?? sub;
              const here = focus?.space && row.space === focus.space;
              const line = row.link ? this.linkCard(t, button, row) : this.serviceLine(t, button, row);
              return changed ? [div().pl(14).pt(2).text_size(11).text_color(here ? t.accent : t.dim).child(label), line] : [line];
            })));
        }))
        .when(!rows.length, el => el.child(div().pt(8).text_color(t.dim).child("No services found. Refresh after starting a service.")))
        .when(Boolean(browsers), el => el.child(browsers)))
      .child(div().px(10).py(6).text_color(t.dim).child("Hover for details · click to open or copy"));
  }
}
