// Settings > Security: Safe agents, the guard for the commands Claude Code runs in HyperOx tabs (h0x-core `safe`).
// Enterprise only: until enterpriseAvailable() says so the page is one line and nothing calls `safe`.
// The two switches live in h0x-core's config.toml as safe_agents = "log" | "block" (no key: off).

import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { core, coreConfig, readTextFile } from "h0x";

// A table header; a line like `  [1,2],` (inside an array) is not one.
const TABLE = /^\s*\[\[?\s*[A-Za-z0-9_."' -]+\s*\]\]?\s*(#.*)?$/;

/** The line of a top-level `key =` in a config.toml text, split on "\n": { parts, i } with i -1 when there is none. */
export function coreKeyLine(text, key) {
  const parts = text.split("\n");
  const own = new RegExp(`^\\s*${key}\\s*=`);
  let inside = ""; // the delimiter of a multi-line string the lines belong to
  for (let i = 0; i < parts.length; i++) {
    const line = parts[i];
    if (inside) {
      if (line.includes(inside)) inside = "";
      continue;
    }
    if (TABLE.test(line)) break;
    if (own.test(line)) return { parts, i };
    inside = ['"""', "'''"].find((d) => line.split(d).length % 2 === 0) ?? "";
  }
  return { parts, i: -1 };
}

/** True only when core's config.toml has `enterprise_preview = true` at the top level. No plan system exists yet. */
export async function enterpriseAvailable() {
  try {
    const { parts, i } = coreKeyLine((await readTextFile(coreConfig())) ?? "", "enterprise_preview");
    return i >= 0 && /^\s*enterprise_preview\s*=\s*true\s*(#.*)?\r?$/.test(parts[i]);
  } catch {
    return false;
  }
}

/** "off", "log" or "block", from what config.toml says; anything else is off. */
async function readMode() {
  try {
    const { parts, i } = coreKeyLine((await readTextFile(coreConfig())) ?? "", "safe_agents");
    const m = /^\s*safe_agents\s*=\s*(?:"(log|block)"|'(log|block)')\s*(#.*)?\r?$/.exec(i >= 0 ? parts[i] : "");
    return m?.[1] ?? m?.[2] ?? "off";
  } catch {
    return "off";
  }
}

const OLD = /unrecogni[sz]ed|unknown (sub)?command|invalid subcommand|no such command/i;
const LIMIT = 20;
const FLAG = "#fb923c";

export function securityInit(view) {
  view.sec = { enterprise: null, mode: "off", status: null, calls: null, old: false, error: null, loading: false, installing: false, installError: null };
  // What the page's controls do, by name.
  view.sec.install = (cx) => securityInstall(view, cx);
  view.sec.refresh = (cx) => securityRefresh(view, cx);
  view.sec.set = (mode, cx) => setSafeMode(view, mode, cx);
}

/** Reads the gate, the mode, the status and, when installed, the latest calls; one round at a time (like refreshSaved).
 * `safe` is never asked while the gate is closed. */
export function securityRefresh(view, cx) {
  const s = view.sec;
  if (s.loading || s.installing) return;
  s.loading = true;
  cx.spawn(async (cx) => {
    try {
      s.enterprise = await enterpriseAvailable();
      if (s.enterprise) {
        s.mode = await readMode();
        await read(s);
      }
    } finally {
      s.loading = false;
    }
    cx.notify();
  });
  cx.notify();
}

async function read(s) {
  s.old = false;
  s.error = null;
  try {
    const r = await core(["safe", "status", "--json"]);
    if (r.code !== 0) throw new Error(`${r.stderr}\n${r.stdout}`);
    const status = JSON.parse(r.stdout);
    if (status === null || typeof status !== "object" || Array.isArray(status)) throw new Error("Could not read the Safe agents status.");
    s.status = status;
  } catch (e) {
    s.status = null;
    s.calls = null;
    const text = String(e?.message ?? e).trim();
    if (OLD.test(text)) s.old = true;
    else s.error = text.split("\n").find((l) => l.trim()) ?? "Could not read the Safe agents status.";
    return;
  }
  if (s.status?.installed !== true) {
    s.calls = null;
    return;
  }
  try {
    const r = await core(["safe", "calls", "--json", "--limit", String(LIMIT)]);
    const list = r.code === 0 ? JSON.parse(r.stdout)?.calls : null; // anything else: null, shown as unreadable
    s.calls = Array.isArray(list) ? list : null;
  } catch {
    s.calls = null;
  }
}

// The last line of stderr; core prints a JSON {"error":{"message"}} there when piped, whose message is what to show (JSON without one: the generic line).
function failure(stderr) {
  const line = String(stderr ?? "").trim().split("\n").pop().trim();
  try {
    const json = JSON.parse(line);
    if (json !== null && typeof json === "object") {
      const message = json.error?.message;
      return typeof message === "string" && message.trim() ? message : "The install failed.";
    }
  } catch {}
  return line || "The install failed.";
}

/** Installs after a click; a second click while one runs does nothing. */
export function securityInstall(view, cx) {
  const s = view.sec;
  if (s.installing) return;
  s.installing = true;
  s.installError = null;
  cx.spawn(async (cx) => {
    try {
      const r = await core(["safe", "install"]);
      if (r.code !== 0) s.installError = failure(r.stderr);
    } catch (e) {
      s.installError = String(e?.message ?? e);
    }
    s.installing = false;
    securityRefresh(view, cx); // through the loading guard, so a tick never runs a second round beside it
    cx.notify();
  });
  cx.notify();
}

/** The switches: Safe agents on = "log" (Block off) or "block"; off removes the key. */
export function setSafeMode(view, mode, cx) {
  const s = view.sec;
  cx.spawn(async (cx) => {
    if (await view.setCoreKey("safe_agents", mode === "off" ? null : `"${mode}"`)) s.mode = mode;
    cx.notify();
  });
}

const when = (ms) => {
  const d = new Date(ms), p = (n) => String(n).padStart(2, "0");
  return Number.isFinite(d.getTime()) ? `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}` : "";
};

export function securityPage(view, t, cx) {
  const s = view.sec;
  const page = v_flex().w_full().child(view.heading(t, "Security"));
  if (s.enterprise !== true) {
    return page.child(div().id("st-sec-enterprise").pb(6).text_size(12.5).line_height("18px").text_color(t.dim)
      .child(s.enterprise === null ? "" : "Agent security is part of HyperOx Enterprise."));
  }
  const note = (id, text, color) => div().id(id).pt(6).text_size(12.5).line_height("18px").text_color(color ?? t.dim).child(text);
  const on = s.mode !== "off";
  page
    .child(view.row(t, "Safe agents",
      "Only Claude Code started in HyperOx tabs on this PC is checked. Codex and Gemini are not checked." + (s.mode === "log" ? " Logs risky commands; nothing is blocked." : ""),
      view.toggle(t, "st-sec-safe", on, (_e, cx) => setSafeMode(view, on ? "off" : "log", cx))))
    .child(view.row(t, "Block risky commands", on ? null : "Turn on Safe agents to use this.",
      on
        ? view.toggle(t, "st-sec-block", s.mode === "block", (_e, cx) => setSafeMode(view, s.mode === "block" ? "log" : "block", cx))
        : div().id("st-sec-block-disabled").w(36).h(20).rounded(10).p(2).bg(t.hover).child(div().w(16).h(16).rounded(8).bg(t.muted))));
  if (s.old) return page.child(note("st-sec-old", "Update HyperOx core", t.blocked));
  if (s.error) page.child(note("st-sec-error", s.error, t.blocked));
  const st = s.status;
  if (!st) return page.child(s.error ? div() : note("st-sec-reading", "Reading status…"));
  const ok = st.installed === true;
  const proxies = Array.isArray(st.proxies) ? st.proxies : [];
  page.child(note("st-sec-status", ok ? (proxies.length ? `Installed. Running: ${proxies.map((p) => `port ${p.port} (${p.mode})`).join(", ")}` : "Installed. Not running.") : "Not installed.",
    ok ? t.foreground : t.dim));
  if (typeof st.last_error === "string" && st.last_error) page.child(note("st-sec-last-error", st.last_error, t.blocked));
  if (!ok) {
    const n = st.needs ?? {};
    page
      .child(note("st-sec-needs", `Needs uv + Python + safeagents: ${n.total_download_mb ?? "?"} MB to download, ${n.disk_mb ?? "?"} MB on disk${st.uv ? "" : `, including uv (${n.uv_mb ?? "?"} MB)`}.`))
      .when(Array.isArray(st.targets) && st.targets.length > 0, (el) => el.child(note("st-sec-targets", `Installs into: ${st.targets.join(", ")}`)))
      .when(Boolean(s.installError), (el) => el.child(note("st-sec-install-error", s.installError, t.blocked)))
      .child(div().pt(8).child(s.installing
        ? note("st-sec-installing", "Installing…", t.working)
        : view.button(t, "st-sec-install", "Install", (_e, cx) => securityInstall(view, cx), null, "primary")));
    return page;
  }
  const calls = (s.calls ?? []).slice(0, LIMIT);
  page.child(h_flex().pt(12).pb(4).gap(10).items_center()
    .child(div().flex_1().text_size(12).font_semibold().text_color(t.dim).child("ACTIVITY"))
    .child(view.button(t, "st-sec-refresh", s.loading ? "Refreshing…" : "Refresh", (_e, cx) => securityRefresh(view, cx))));
  if (s.calls === null) return page.child(note("st-sec-unreadable", "Could not read the activity."));
  if (!calls.length) return page.child(note("st-sec-empty", "No flagged commands yet."));
  calls.forEach((c, i) => {
    const color = c.verdict === "block" ? t.blocked : c.verdict === "flag" ? FLAG : t.ansi3;
    page.child(v_flex().id(`st-sec-row-${i}-${c.verdict}`).py(6).gap(2).border_b(1).border_color(t.border)
      .child(h_flex().gap(8).text_size(12.5)
        .child(div().text_color(t.dim).child(when(c.time_ms)))
        .child(div().text_color(t.foreground).child(c.terminal || c.agent || ""))
        .child(div().text_color(t.muted).child(String(c.tool ?? "")))
        .child(div().font_semibold().text_color(color).child(String(c.verdict ?? ""))))
      .child(div().text_size(12.5).text_color(t.foreground).child(String(c.command ?? "")))
      .child(div().text_size(12.5).text_color(t.dim).child(String(c.finding ?? ""))));
  });
  return page;
}
