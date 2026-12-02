import { exec, hc, appHome, shared, setShared } from "herdr";
import { LINK_FORWARDS, LINK_OWNER, linkKey, loopbackLink, privateTarget, rewriteLink } from "./model.js";

// A Ctrl/Cmd-click on a loopback URL in a remote terminal (vega-ic3w): forward
// that machine's port over SSH, open the local end and list the forward in the
// Services panel (shared LINK_FORWARDS), which offers Stop. Local terminals and
// machines outside the private estate pass to Herdr's own opener.
async function call(action, args = []) {
  const helper = `${appHome()}/mods/vega-services/helper.py`;
  const r = await exec("python3", [helper, action, LINK_OWNER, ...args], {timeout: 60000});
  const data = JSON.parse(r.stdout || "{}");
  if (r.code || data.error) throw new Error(data.error || r.stderr || "Services helper failed");
  return data;
}

async function sshTarget(machine) {
  const r = await hc(["machine", "ls", "--json"]);
  if (r.code) throw new Error(r.stderr || r.stdout);
  const m = (JSON.parse(r.stdout).machines ?? []).find(m => m.name === machine && !m.temporary && !m.via);
  return m?.target ?? null;
}

export async function handleLink({link, source}) {
  const machine = source?.machine;
  const target = link?.kind === "url" && machine ? loopbackLink(link.url) : null;
  if (!target || !privateTarget(machine)) return "pass";
  const ssh = await sshTarget(machine);
  if (!ssh || !privateTarget(ssh)) return "pass";
  const forwards = {...(shared(LINK_FORWARDS) ?? {})};
  const key = linkKey(machine, target);
  let f = forwards[key];
  if (f && !(await call("status", [f.id])).alive) { delete forwards[key]; f = null; }
  if (!f) {
    const id = String(Math.max(0, ...Object.values(forwards).map(x => Number(x.id) || 0)) + 1);
    await call("stop", [id]); // a stale socket from an earlier app run
    const args = [id, ssh, target.host, String(target.port)];
    let started;
    // The same local port keeps OAuth callbacks and absolute links working.
    try { started = await call("start", [...args, "same"]); }
    catch { started = await call("start", args); }
    f = {id, local: started.local, machine, host: target.host, port: target.port, url: link.url,
      terminal: source.terminal ?? null, space: source.space ?? null, at: Date.now() / 1000};
    forwards[key] = f;
    setShared(LINK_FORWARDS, forwards);
  }
  const r = await exec("python3", ["-m", "webbrowser", "-t", rewriteLink(target, f.local)], {timeout: 15000});
  if (r.code) throw new Error(r.stderr || "Could not open the browser");
  return "handled";
}
