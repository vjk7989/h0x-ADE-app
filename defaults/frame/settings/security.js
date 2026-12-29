// Settings > Security: Safe agents, the guard for the commands Claude Code runs in HyperOx tabs (h0x-core `safe`).
// Free for everyone: the page always opens and asks `safe` for its status.
// The two switches live in h0x-core's config.toml as safe_agents = "log" | "block" (no key: off).

import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { core, coreConfig, readTextFile, copyText, focused, home, terminals, openFile } from "h0x";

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

/** True when config.toml has `skill_scan = true` at the top level. */
async function readSkillScan() {
  try {
    const { parts, i } = coreKeyLine((await readTextFile(coreConfig())) ?? "", "skill_scan");
    return i >= 0 && /^\s*skill_scan\s*=\s*true\s*(#.*)?\r?$/.test(parts[i]);
  } catch {
    return false;
  }
}

const OLD = /unrecogni[sz]ed|unknown (sub)?command|invalid subcommand|no such command/i;
const LIMIT = 20;
const MAX_ROWS = 50; // skill rows drawn; the rest are in the report
const FLAG = "#fb923c";

export function securityInit(view) {
  view.sec = { mode: "off", status: null, calls: null, old: false, error: null, loading: false, installing: false, installError: null,
    skillScan: false, prof: { state: null, calls: [], counts: null, open: false, loading: false, skills: false, err: null, rows: [], shown: PAGE },
    sk: { report: null, error: null, old: false, busy: null, installError: null, confirm: null, open: {}, shown: false },
    rev: {} }; // the Profile card's "This session" results, by session id
  // What the page's controls do, by name.
  view.sec.install = (cx) => securityInstall(view, cx);
  view.sec.refresh = (cx) => securityRefresh(view, cx);
  view.sec.set = (mode, cx) => setSafeMode(view, mode, cx);
  // The Skills & MCP check's controls, by name.
  const sk = view.sec.sk;
  sk.scan = (cx) => skillsScan(view, cx);
  sk.install = (cx) => skillsInstall(view, cx);
  sk.ask = (path, cx) => { sk.confirm = path; cx.notify(); };
  sk.cancel = (cx) => { sk.confirm = null; cx.notify(); };
  sk.confirmed = (cx) => skillsQuarantine(view, cx);
  sk.showPath = (cx) => { sk.shown = true; cx.notify(); };
}

/** Reads the mode, the status and, when installed, the latest calls; one round at a time (like refreshSaved). */
export function securityRefresh(view, cx, withSkills = false) {
  const s = view.sec;
  if (s.loading || s.installing) return;
  s.loading = true;
  cx.spawn(async (cx) => {
    try {
      s.mode = await readMode();
      s.skillScan = await readSkillScan();
      await read(s);
      if (withSkills) await readSkills(s.sk);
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

const BAD_REPORT = "Could not read the skills report.";

// Runs `h0x-core skills <args>` into sk.report (or sk.error / sk.old).
async function skillsCall(k, args) {
  k.error = null;
  k.old = false;
  try {
    const r = await core(["skills", ...args]);
    if (r.code !== 0) {
      if (OLD.test(`${r.stderr}\n${r.stdout}`)) k.old = true;
      else k.error = failure(r.stderr) === "The install failed." ? BAD_REPORT : failure(r.stderr);
      return;
    }
    const report = JSON.parse(r.stdout);
    if (report === null || typeof report !== "object" || !Array.isArray(report.skills) || report.mcp === null || typeof report.mcp !== "object") throw new Error(BAD_REPORT);
    k.report = report;
  } catch {
    k.error = BAD_REPORT;
  }
}

const readSkills = (k) => skillsCall(k, ["report", "--json"]);

/** One skills action at a time; `then` runs when it is done. */
function skillsAct(view, cx, what, work) {
  const k = view.sec.sk;
  if (k.busy) return;
  k.busy = what;
  cx.spawn(async (cx) => {
    try {
      await work(k);
    } finally {
      k.busy = null;
    }
    cx.notify();
  });
  cx.notify();
}

export function skillsScan(view, cx) {
  skillsAct(view, cx, "scan", (k) => skillsCall(k, ["scan", "--json", "--cwd", focused()?.cwd || home()]));
}

export function skillsInstall(view, cx) {
  skillsAct(view, cx, "install", async (k) => {
    k.installError = null;
    try {
      const r = await core(["skills", "install"]);
      if (r.code !== 0) k.installError = failure(r.stderr);
    } catch (e) {
      k.installError = String(e?.message ?? e);
    }
    await readSkills(k);
  });
}

export function skillsQuarantine(view, cx) {
  const k = view.sec.sk;
  const path = k.confirm;
  if (!path || k.busy) return;
  k.confirm = null;
  skillsAct(view, cx, "quarantine", async (k) => {
    try {
      const r = await core(["skills", "quarantine", path]);
      await readSkills(k);
      if (r.code !== 0) k.error = failure(r.stderr);
    } catch (e) {
      await readSkills(k);
      k.error = String(e?.message ?? e);
    }
  });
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
  return skillsSection(view, t, safeAgents(view, t, page));
}

const noteOf = (t, id, text, color) => div().id(id).pt(6).text_size(12.5).line_height("18px").text_color(color ?? t.dim).child(text);

function safeAgents(view, t, page) {
  const s = view.sec;
  const note = (id, text, color) => noteOf(t, id, text, color);
  const on = s.mode !== "off";
  page
    .child(view.row(t, "Safe agents",
      "Only Claude Code started in Hyper-0x ADE tabs on this PC is checked. Codex and Gemini are not checked." + (s.mode === "log" ? " Logs risky commands; nothing is blocked." : ""),
      view.toggle(t, "st-sec-safe", on, (_e, cx) => setSafeMode(view, on ? "off" : "log", cx))))
    .child(view.row(t, "Block risky commands", on ? null : "Turn on Safe agents to use this.",
      on
        ? view.toggle(t, "st-sec-block", s.mode === "block", (_e, cx) => setSafeMode(view, s.mode === "block" ? "log" : "block", cx))
        : div().id("st-sec-block-disabled").w(36).h(20).rounded(10).p(2).bg(t.hover).child(div().w(16).h(16).rounded(8).bg(t.muted))));
  if (s.old) return page.child(note("st-sec-old", "Update Hyper-0x core", t.blocked));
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
      .child(h_flex().pt(8).child(s.installing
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

const RANK = { low: 1, medium: 2, high: 3, critical: 4 };
const titleOf = (f) => (typeof f.title === "string" && f.title ? f.title : "(no title)");
// The worst finding that has a title; none has one: a titleless one.
const worst = (findings) => {
  const pick = (list) => list.reduce((a, f) => (a === null || (RANK[f.severity] ?? 0) > (RANK[a.severity] ?? 0) ? f : a), null);
  return pick(findings.filter((f) => typeof f.title === "string" && f.title)) ?? pick(findings);
};
const VERDICT = { DO_NOT_INSTALL: "SkillSpector: do not install", CAUTION: "SkillSpector: use with caution" };

// One row: dot, name, the worst finding (or "No known issues found"), details; `path` set means it can be quarantined.
function skillRow(view, t, id, name, color, findings, path, scanner) {
  const k = view.sec.sk;
  const list = (Array.isArray(findings) ? findings : []).filter((f) => f !== null && typeof f === "object" && f.id !== "scanner-missing"); // that one is the Install note, not a finding of the skill
  const top = worst(list);
  const said = top ? titleOf(top) : color === "none" ? "No known issues found" : VERDICT[scanner?.recommendation] ?? "Needs review";
  const dot = color === "red" ? t.blocked : color === "yellow" ? t.ansi3 : t.muted;
  const open = k.open[id] === true;
  const row = v_flex().id(`st-sk-row-${id}-${color}`).py(6).gap(2).border_b(1).border_color(t.border)
    .child(h_flex().gap(8).items_center().text_size(12.5)
      .child(div().w(8).h(8).rounded(4).bg(dot))
      .child(div().text_color(t.foreground).child(name))
      .child(div().flex_1().text_color(color === "none" ? t.dim : t.foreground).child(said))
      .when(list.length > 0, (el) => el.child(view.button(t, `st-sk-toggle-${id}`, open ? "Hide" : "Details", (_e, cx) => { k.open[id] = !open; cx.notify(); })))
      .when(Boolean(path) && (color === "red" || color === "yellow"), (el) => el.child(view.button(t, `st-sk-quarantine-${id}`, "Quarantine", (_e, cx) => k.ask(path, cx)))));
  if (open) for (const f of list) row.child(div().pl(16).text_size(12.5).text_color(t.dim).child(`${f.severity}: ${titleOf(f)}${f.file ? ` (${f.file}${f.line ? `:${f.line}` : ""})` : ""}`));
  if (path && k.confirm === path) {
    row.child(h_flex().pt(4).gap(8).items_center().text_size(12.5).text_color(t.foreground)
      .child(div().child(`Move ${name} to skills-quarantine? It will no longer load in Claude or Codex.`))
      .child(view.button(t, "st-sk-confirm", "Confirm", (_e, cx) => k.confirmed(cx), null, "primary"))
      .child(view.button(t, "st-sk-cancel", "Cancel", (_e, cx) => k.cancel(cx))));
  }
  return row;
}

function skillsSection(view, t, page) {
  const s = view.sec, k = s.sk;
  const note = (id, text, color) => noteOf(t, id, text, color);
  page.child(div().pt(18).pb(4).text_size(12).font_semibold().text_color(t.dim).child("SKILLS & MCP CHECK"));
  page.child(view.row(t, "Check skills when an agent starts", "Looks at skills and MCP servers for risky content. Hyper-0x's own checks and SkillSpector, offline.",
    view.toggle(t, "st-sec-skillscan", s.skillScan, (_e, cx) => {
      cx.spawn(async (cx) => {
        if (await view.setCoreKey("skill_scan", s.skillScan ? null : "true")) s.skillScan = !s.skillScan;
        cx.notify();
      });
    })));
  if (k.old) return page.child(note("st-sk-old", "Update Hyper-0x core", t.blocked));
  const r = k.report;
  // The core reports the missing scanner as a finding of each skill (and may also as a note of the report).
  const gone = (f) => f?.id === "scanner-missing";
  const missing = (Array.isArray(r?.notes) && r.notes.some(gone)) || (Array.isArray(r?.skills) && r.skills.some((sk) => Array.isArray(sk?.result?.findings) && sk.result.findings.some(gone)));
  page.child(h_flex().pt(8).gap(10).items_center()
    .child(k.busy === "scan"
      ? note("st-sk-scanning", "Scanning…", t.working)
      : view.button(t, "st-sk-scan", "Scan now", (_e, cx) => k.scan(cx), null, "primary"))
    .child(view.button(t, "st-sk-report", "Open report", (_e, cx) => k.showPath(cx))));
  const path = typeof r?.report_path === "string" && r.report_path.trim() ? r.report_path.trim() : null; // from the report itself
  if (k.shown && path) page.child(h_flex().pt(6).gap(8).items_center().text_size(12.5).text_color(t.dim)
    .child(div().id("st-sk-path").flex_1().min_w(0).child(path))
    .child(view.button(t, "st-sk-copy", "Copy", () => copyText(path))));
  if (k.error) page.child(note("st-sk-error", k.error, t.blocked));
  if (missing) {
    page.child(note("st-sk-install-note", "SkillSpector is not installed, so only Hyper-0x's own checks run. Installing it needs about 80 MB download, 210 MB on disk."));
    if (k.installError) page.child(note("st-sk-install-error", k.installError, t.blocked));
    page.child(div().pt(6).child(k.busy === "install"
      ? note("st-sk-installing", "Installing…", t.working)
      : view.button(t, "st-sk-install", "Install SkillSpector", (_e, cx) => k.install(cx))));
  }
  if (!r) return page.child(k.error ? div() : note("st-sk-reading", "Reading skills report…"));
  return skillRows(view, t, page, r);
}

// The skill rows, the MCP row and the report notes, under a section that already read `r`.
function skillRows(view, t, page, r) {
  const note = (id, text, color) => noteOf(t, id, text, color);
  // At most MAX_ROWS skill rows, red first, then yellow, then the rest (by name); ids keep the report's own index.
  const rank = (c) => (c === "red" ? 0 : c === "yellow" ? 1 : 2);
  const all = (Array.isArray(r.skills) ? r.skills : []).map((sk, i) => ({ sk, i, name: String(sk?.name ?? "") }));
  all.sort((x, y) => rank(x.sk?.result?.color) - rank(y.sk?.result?.color) || (x.name < y.name ? -1 : x.name > y.name ? 1 : x.i - y.i));
  all.slice(0, MAX_ROWS).forEach(({ sk, i, name }) => page.child(skillRow(view, t, String(i), name, sk?.result?.color ?? "none", sk?.result?.findings, typeof sk?.path === "string" ? sk.path : null, sk?.result?.scanner)));
  if (all.length > MAX_ROWS) page.child(note("st-sk-more", `+${all.length - MAX_ROWS} more \u2014 see the report`));
  page.child(skillRow(view, t, "mcp", "MCP servers", r.mcp?.color ?? "none", r.mcp?.findings, null));
  for (const n of Array.isArray(r.notes) ? r.notes : []) page.child(note(`st-sk-note-${n?.id ?? ""}`, String(n?.title ?? "")));
  return page;
}

// Settings > Profile: "Agent security", the counts of what was blocked and, in a drop-down, every logged call.
const PROFILE_ROWS = 100;
const PAGE = 50; // rows drawn at first and per "Show more"
const COUNT_KEYS = [["block", "blocked"], ["flag", "flagged"], ["warn", "suspicious"]];
// At most `n` characters (code points), then an ellipsis.
const clip = (v, n) => { const a = Array.from(String(v ?? "").replace(/[\r\n\u2028\u2029]+/g, " ")); return a.length > n ? `${a.slice(0, n - 1).join("")}\u2026` : a.join(""); };

/** Reads the mode, the status and the latest calls for the Profile card; the drop-down (`withSkills`) also reads the skills report. */
export function profileSecurityLoad(view, cx, withSkills = false) {
  const p = view.sec.prof;
  if (p.loading) { p.skills = p.skills || withSkills; return; } // the round under way also reads the skills when the drop-down opened meanwhile
  p.loading = true;
  p.skills = withSkills;
  cx.spawn(async (cx) => {
    try {
      let state = "off", err = null;
      const mode = await readMode();
      let installed = false;
      if (mode !== "off") {
        try {
          const r = await core(["safe", "status", "--json"]);
          if (r.code === 0) installed = JSON.parse(r.stdout)?.installed === true;
        } catch {}
      }
      if (installed) {
        state = "unavailable"; // a core without `safe calls`, or an unreadable answer
        try {
          const r = await core(["safe", "calls", "--json", "--limit", String(PROFILE_ROWS)]);
          if (r.code !== 0 && !OLD.test(`${r.stderr}\n${r.stdout}`)) err = lastLine(r.stderr);
          const json = r.code === 0 ? JSON.parse(r.stdout) : null;
          if (Array.isArray(json?.calls)) {
            p.calls = json.calls.filter((c) => c !== null && typeof c === "object");
            // Drawn rows are made here, once, so a render only lays them out.
            p.rows = [...p.calls].sort((a, b) => (Number(b.time_ms) || 0) - (Number(a.time_ms) || 0)).slice(0, PROFILE_ROWS).map((c) => ({
              verdict: c.verdict, finding: clip(c.finding, 160),
              head: [c.time_ms === null || c.time_ms === undefined ? "" : when(c.time_ms), clip(c.agent ?? "Claude Code", 24), subjectOf(c), clip(c.tool, 24)].filter(Boolean).join(" \u00b7 ") }));
            p.counts = json.counts !== null && typeof json.counts === "object" && !Array.isArray(json.counts) ? json.counts : null; // an older core sends none
            state = "ok";
          }
        } catch (e) {
          if (err === null && !(e instanceof SyntaxError)) err = lastLine(e?.message);
        }
        if (p.skills && state === "ok") await readSkills(view.sec.sk);
      }
      p.state = state;
      p.err = err;
    } finally {
      p.loading = false;
    }
    cx.notify();
  });
}

// The last non-empty line, cut short.
const lastLine = (v) => clip(String(v ?? "").trim().split("\n").pop().trim(), 160);

const SUBJECT = { mcp: "mcp", skill: "skill", program: "program", package: "package", host: "host", tool: "tool" };
const subjectOf = (c) => {
  const s = c.subject;
  if (s === null || typeof s !== "object" || s.name === null || s.name === undefined || s.name === "") return "";
  return `${SUBJECT[s.kind] ?? clip(s.kind, 12)} ${clip(s.name, 40)}`.trim();
};

/** The Profile card; `p` is view.sec.prof. */
export function profileSecurity(view, t) {
  const p = view.sec.prof;
  const card = v_flex().id("st-prof-sec").w_full().child(view.subheading(t, "Agent security"));
  const note = (id, text, color) => noteOf(t, id, text, color);
  if (p.state === null) return card.child(note("st-prof-sec-reading", "Reading…"));
  if (p.state === "off") {
    card.child(h_flex().pt(6).gap(10).items_center()
      .child(div().flex_1().text_size(12.5).line_height("18px").text_color(t.muted).child("Safe agents is off or not installed."))
      .child(view.button(t, "st-prof-sec-settings", "Open Security", (_e, cx) => view.openSection("security", cx), "arrow-right")));
    return sessionBlock(view, t, card); // review needs only the tool; a missing one says so on a press
  }
  if (p.state === "unavailable") return card.child(note("st-prof-sec-old", p.err ? `Couldn't read the log. ${p.err}` : "Update Hyper-0x core to see this."));
  const calls = p.calls;
  const counted = (k) => (p.counts ? Math.max(0, Math.trunc(Number(p.counts[k])) || 0) : calls.filter((c) => c.verdict === k).length);
  card.child(div().id("st-prof-sec-counts").pt(6).text_size(13).text_color(t.foreground)
    .child(COUNT_KEYS.map(([k, name]) => `${counted(k)} ${name}`).join(" \u00b7 ") + (p.counts ? "" : " (recent)")));
  sessionBlock(view, t, card);
  card.child(h_flex().pt(6).child(view.button(t, "st-prof-sec-all", p.open ? "Hide all" : "Show all", (_e, cx) => {
    p.open = !p.open;
    p.shown = PAGE;
    if (p.open) profileSecurityLoad(view, cx, true);
    cx.notify();
  })));
  if (!p.open) return card;
  if (!calls.length) card.child(note("st-prof-sec-empty", "Nothing logged yet"));
  const color = (v) => (v === "block" ? t.blocked : v === "flag" ? FLAG : t.ansi3);
  p.rows.slice(0, p.shown).forEach((c, i) => {
    card.child(v_flex().id(`st-prof-sec-row-${i}-${c.verdict}`).py(6).gap(2).border_b(1).border_color(t.border).text_size(12.5)
      .child(div().text_color(t.foreground).child(c.head))
      .child(div().font_semibold().text_color(color(c.verdict)).child(String(c.verdict ?? "")))
      .when(c.finding !== "", (el) => el.child(div().text_color(t.dim).child(c.finding))));
  });
  if (p.rows.length > p.shown) card.child(h_flex().pt(6).child(view.button(t, "st-prof-sec-more", "Show more", (_e, cx) => { p.shown += PAGE; cx.notify(); })));
  card.child(div().pt(14).pb(4).text_size(12).font_semibold().text_color(t.dim).child("SKILLS & MCP CHECK"));
  const k = view.sec.sk;
  if (k.old) return card.child(note("st-prof-sk-old", "Update Hyper-0x core"));
  if (k.error) return card.child(note("st-prof-sk-error", k.error, t.blocked));
  return k.report ? skillRows(view, t, card, k.report) : card.child(note("st-prof-sk-reading", "Reading skills report\u2026"));
}

// Profile > Agent security > "This session": review the active Claude Code session, or save a scrubbed copy. Runs only on a press.
const SESSION = /^claude:(.+)$/;

// The active terminal's Claude session id and folder, or null.
function activeSession() {
  const f = focused();
  const label = f?.terminal ? terminals().find((x) => x.address === f.terminal)?.labels?.["h0x.session"] : null;
  const id = typeof label === "string" ? SESSION.exec(label)?.[1] : null;
  if (!id) return null;
  return f.terminal.includes("/") ? { remote: true } : { id, cwd: f.cwd || home() }; // a remote address has a machine/ prefix
}

// A failed `safe review|scrub`: the kind of error and its message.
function sessionFailure(r) {
  if (OLD.test(`${r.stderr}\n${r.stdout}`)) return { kind: "old", message: "" };
  const line = String(r.stderr ?? "").trim().split("\n").pop().trim();
  try {
    const e = JSON.parse(line)?.error;
    if (e !== null && typeof e === "object") return { kind: e.kind, message: typeof e.message === "string" ? e.message : "" };
  } catch {}
  return { kind: "other", message: line };
}

// One `safe review|scrub` for a session; a second press while it runs does nothing.
function sessionRun(view, cx, what, session) {
  const rec = (view.sec.rev[session.id] ??= { busy: {}, review: null, scrub: null, err: null });
  if (rec.busy[what]) return;
  rec.busy[what] = true;
  if (rec.err?.what === what) rec.err = null;
  cx.spawn(async (cx) => {
    try {
      const r = await core(["safe", what, `--session=${session.id}`, `--cwd=${session.cwd}`, "--json"]);
      if (r.code !== 0) rec.err = { what, ...sessionFailure(r) };
      else {
        const json = JSON.parse(r.stdout);
        const count = (v) => Math.max(0, Math.trunc(Number(v)) || 0);
        if (what === "review" && Array.isArray(json?.findings)) rec.review = { steps: count(json.steps), findings: json.findings.filter((f) => f !== null && typeof f === "object") };
        else if (what === "scrub" && typeof json?.path === "string" && json.path) rec.scrub = { path: json.path, found: count(json.found) };
        else throw new SyntaxError("odd answer");
      }
    } catch (e) {
      rec.err = { what, kind: "other", message: e instanceof SyntaxError ? "The answer could not be read." : String(e?.message ?? e) };
    } finally {
      rec.busy[what] = false;
    }
    cx.notify();
  });
  cx.notify();
}

const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;

function sessionBlock(view, t, card) {
  const note = (id, text, color) => noteOf(t, id, text, color);
  const session = activeSession();
  card.child(div().pt(14).pb(4).text_size(12).font_semibold().text_color(t.dim).child("THIS SESSION"));
  if (!session) return card.child(note("st-prof-rv-none", "Open a Claude Code terminal to review its session.", t.muted));
  if (session.remote) return card.child(note("st-prof-rv-remote", "Session review works on this computer's terminals only.", t.muted));
  const rec = view.sec.rev[session.id] ?? {};
  const act = (id, label, busy, what) => (rec.busy?.[what] ? note(`${id}-busy`, busy, t.working) : view.button(t, id, label, (_e, cx) => sessionRun(view, cx, what, session)));
  card.child(h_flex().pt(6).gap(10).items_center().child(act("st-prof-rv-review", "Review session", "Reviewing\u2026", "review")).child(act("st-prof-rv-scrub", "Save a scrubbed copy", "Saving\u2026", "scrub")));
  const err = rec.err;
  if (err?.kind === "unavailable") {
    card.child(h_flex().pt(6).gap(10).items_center()
      .child(div().flex_1().text_size(12.5).line_height("18px").text_color(t.blocked).child("Safe agents is not installed"))
      .child(view.button(t, "st-prof-rv-settings", "Open Security", (_e, cx) => view.openSection("security", cx), "arrow-right")));
  } else if (err) {
    const what = err.what === "review" ? "review the session" : "save a scrubbed copy";
    card.child(note("st-prof-rv-error", err.kind === "old" ? "Update Hyper-0x core" : `Couldn't ${what}. ${clip(err.message, 160)}`.trim(), t.blocked));
  }
  const rv = rec.review;
  if (rv) {
    const color = (v) => (v === "high" || v === "critical" ? t.blocked : v === "medium" ? t.ansi3 : t.dim);
    card.child(note("st-prof-rv-count", `${plural(rv.findings.length, "finding")} in ${plural(rv.steps, "step")}`, t.foreground));
    rv.findings.slice(0, LIMIT).forEach((f, i) => card.child(div().id(`st-prof-rv-row-${i}-${f.severity ?? "none"}`).pt(4).text_size(12.5).text_color(color(f.severity))
      .child([clip(f.severity, 12), clip(f.title, 160) || "(no title)", Number.isInteger(f.step) && f.step >= 0 ? `step ${f.step}` : ""].filter(Boolean).join(" \u00b7 "))));
    if (rv.findings.length > LIMIT) card.child(note("st-prof-rv-more", `+${rv.findings.length - LIMIT} more`));
  }
  const sc = rec.scrub;
  if (sc) {
    card.child(note("st-prof-rv-scrub-done", `${sc.found ? `Masked in ${plural(sc.found, "place")}` : "Nothing found to mask"}. Saved to ${sc.path}`, t.foreground));
    card.child(h_flex().pt(6).child(view.button(t, "st-prof-rv-open", "Open folder", () => openFile(sc.path, { reveal: true }))));
  }
  return card;
}
