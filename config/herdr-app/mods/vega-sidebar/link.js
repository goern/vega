import { exec, notify, shared, terminals } from "herdr";
import { openProjectWindow } from "./project-window.js";

let beadClick = 0;

async function readJson(program, args, options) {
  try {
    const r = await exec(program, args, options);
    return r.code === 0 ? JSON.parse(r.stdout.slice(r.stdout.indexOf("{"))) : null;
  } catch (_) {
    return null;
  }
}

async function prefixInfo(location, prefix) {
  const info = await readJson("bd", ["info", "--readonly", "--json"], location);
  const config = info?.config;
  const matches = config?.issue_prefix === prefix
    || (config?.allowed_prefixes ?? "").split(",").some(item => item.trim() === prefix);
  return matches ? info : null;
}

async function resolve(prefix, source, all) {
  const origin = { cwd: source?.cwd, on: source?.machine || null, timeout: 5000 };
  const [originInfo, local] = await Promise.all([
    origin.cwd ? prefixInfo(origin, prefix) : null,
    readJson("vega", ["bd", "status", "--json"], { timeout: 5000 }),
  ]);
  const now = Date.now() / 1000;
  const badges = (shared("vega.badges") ?? []).filter(row => now - row.at <= 60);
  const candidates = new Map();
  const locationKey = ({ on, cwd }) => JSON.stringify([on, cwd]);
  for (const row of [...(local?.projects ?? []), ...badges]) {
    const location = { cwd: row.checkout, on: row.machine || null, timeout: 5000 };
    if (row.project && location.cwd) candidates.set(locationKey(location), { project: row.project, location });
  }
  const exact = candidates.get(locationKey(origin));
  if (originInfo && exact) return exact;

  const matches = (await Promise.all([...candidates.values()].map(async candidate => {
    const info = await prefixInfo(candidate.location, prefix);
    return info ? { ...candidate, info } : null;
  }))).filter(Boolean);
  if (originInfo) {
    // Linked worktrees share the registered checkout's Beads store.
    const checkout = matches.find(({ location, info }) => location.on === origin.on
      && originInfo.database_path && info.database_path === originInfo.database_path);
    const project = checkout?.project ?? all.find(t => t.address === source.terminal)?.labels?.["vega.project-id"];
    if (project) return { project, location: origin };
  }
  if (new Set(matches.map(candidate => candidate.project)).size > 1) {
    throw new Error(`More than one project uses the Beads prefix "${prefix}". Open the link from its project checkout.`);
  }
  const preferred = matches.find(candidate => candidate.location.on === origin.on) ?? matches[0];
  if (!preferred) throw new Error(`No reachable project uses the Beads prefix "${prefix}".`);
  return preferred;
}

export async function handleLink({link, source}) {
  if (link?.kind !== "url" || !link.url.startsWith("vega-bead:")) return "pass";
  const match = /^vega-bead:(?:\/\/)?(([A-Za-z0-9_]+(?:-[A-Za-z0-9_]+)*)-[A-Za-z0-9]+(?:\.[0-9]+)*)$/.exec(link.url);
  if (!match || match[0] !== link.url) {
    notify({ title: "Invalid Beads link", level: "warning" });
    return "handled";
  }
  const [, id, prefix] = match;
  try {
    const all = terminals();
    const { project, location: { cwd, on } } = await resolve(prefix, source, all);
    const uac = all.find(t => t.state === "live" && t.labels?.["vega.role"] === "uac"
      && t.labels?.["vega.project-id"] === project
      && (t.address.includes("/") ? t.address.split("/")[0] : null) === on);
    openProjectWindow({ projectConfig: project, uac: uac?.address ?? null, tab: "board", bead: id,
      boardSource: { machine: on, checkout: cwd }, beadClick: Date.now() + ":" + ++beadClick });
  } catch (e) {
    notify({ title: `Could not open ${id}`, body: String(e.message ?? e), level: "warning" });
  }
  return "handled";
}
