// Settings > 0x Modes: the skill and MCP blocker (h0x-core `extensions`) and, while it is off, "Only warn me".
// The switches are top-level keys of h0x-core's config.toml: extension_hold and skill_scan.

import { div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { core, home, notify, run as command, setShared, shared, windowVisible } from "h0x";
import { askCore, blockCount, blockLog, clip, date, failure, kindOf, logLines, plural, readCoreFlag, readExtensions, reportPart, short, slashed, OLD, REASON } from "./security.js";

const PAGE = 50; // held items drawn at first and per "Show more"
const WHEN_ON = "Agents already running when you switch it on are only checked after you start them again.";
const BY_ITSELF = "It can't see changes in code that a start command loads by itself, such as npm start, make or a file another script loads.";
const ABOUT_ANY = `Keeps new or changed skills and MCP servers off until you allow them. Works for Claude Code started in a Hyper-0x ADE terminal. Claude started by its full path or outside Hyper-0x ADE terminals isn't covered. ${WHEN_ON} ${BY_ITSELF}`;
const ABOUT = `${ABOUT_ANY} Codex isn't covered.`;
const COVER = "Claude Code only. Codex isn't covered.";
const CODEX_WHEN = "Codex is checked when it starts: a change during a session counts from its next start.";
const ABOUT_CODEX = `Keeps new or changed skills, agents and MCP servers, and project settings that start something, off until you allow them. Works for Claude Code and Codex started in a Hyper-0x ADE terminal. ${CODEX_WHEN} ${WHEN_ON} Codex plugins, your own Codex hooks, Gemini and other agents, and an agent started by its full path or outside the app aren't covered. ${BY_ITSELF}`;
const COVER_CODEX = "Claude Code and Codex. Codex plugins, your own Codex hooks, Gemini and other agents aren't covered.";
const TOOLS_NOTE = "Each tool is stopped the first time it is used and then shows up here.";
const CLAUDE_ONLY = "The list counts in Claude Code only.";
const WHOLE = "While they are on hold, Claude also leaves out this project's skills, agents, commands and MCP servers.";
const ASK = "Keep the skills, agents, plugins, MCP servers and project settings you already have on, or hold all of them until you have looked? Risky ones are held either way.";
const LOST = "The list was lost, so everything stays on hold until you allow it.";
// A first check started here, or in a Settings closed since; the time ends the wait if it never reports back.
const CHECKING = "extensions.checking";
// A list that could not be read may be missing: ask then too.
const firstTime = (e) => !e.list || e.list.state === "missing";
const checking = (e) => e.list?.state === "missing" && Date.now() - (shared(CHECKING) || 0) < 60000;

export function extensionsInit(view) {
  view.ext = { read: false, on: false, warn: false, old: false, list: null, error: null, actionError: null, note: null, busy: null, loading: false, gen: 0, shown: PAGE, log: { open: false, shown: PAGE }, clean: null, confirmAll: null, ask: false };
}

export function extensionsLeave(view, from) {
  Object.assign(view.ext, { shown: PAGE, log: { open: false, shown: PAGE }, confirmAll: null, ask: false });
  // Only what was on screen is dropped: an answer that came while the person was elsewhere waits.
  if (from === "modes") Object.assign(view.ext, { actionError: null, note: null, clean: null });
  if (from === "modes" || from === "profile") Object.assign(view.sec.report, { path: null, error: null });
}

async function read(e) {
  const gen = ++e.gen;
  const on = (await readCoreFlag("extension_hold")) === true;
  const warn = (await readCoreFlag("skill_scan")) === true;
  const got = await readExtensions();
  if (gen !== e.gen) return; // a newer read has started
  // Core counts a config.toml it can't read as on.
  Object.assign(e, { read: true, on: on || got.list?.on === true, warn, old: got.old === true, list: got.list ?? null, error: got.error ?? null });
  const c = e.clean;
  if (!c || e.list?.state !== "ok") return;
  const held = objects(e.list.held).some((x) => x.key === c.key);
  if (c.made && !held) e.clean = { key: c.key, why: "This skill is no longer on hold.", gone: true };
  else if (c.gone && held) e.clean = null;
}

/** On opening the page and every 5 s while it is shown; one read at a time. */
export function extensionsRefresh(view, cx) {
  const e = view.ext;
  if (e.loading || e.busy) return;
  e.loading = true;
  cx.spawn(async (cx) => {
    try {
      await read(e);
    } finally {
      e.loading = false;
    }
    cx.notify();
  });
}

// One action at a time; the list is read again after each.
function act(view, cx, what, work) {
  const e = view.ext;
  if (e.busy) return;
  e.busy = what;
  e.actionError = null;
  e.note = null;
  e.confirmAll = null;
  if (e.clean?.why) e.clean = null;
  cx.spawn(async (cx) => {
    try {
      await work(e);
    } catch (err) {
      e.actionError = clip(err?.message ?? err, 300);
    }
    try {
      await read(e);
    } finally {
      e.busy = null;
    }
    cx.notify();
  });
  cx.notify();
}

// `h0x-core extensions <args>`: its stdout, or a throw with core's message.
async function run(args) {
  const r = await core(["extensions", ...args]);
  if (r.code === 0) return r.stdout;
  if (OLD.test(`${r.stderr}\n${r.stdout}`)) throw new Error("Update Hyper-0x core to use this");
  const said = failure(r.stderr);
  throw new Error(said === "The install failed." ? "That didn't work. Try again." : said);
}

function summary(stdout, holdAll) {
  let found;
  try {
    found = JSON.parse(stdout);
  } catch {
    return null;
  }
  const n = (k) => Math.max(0, Math.trunc(Number(found?.[k])) || 0);
  const on = n("on"), held = n("held");
  const agents = n("agents") ? `${plural(n("agents"), "agent")}, ` : "";
  const kept = ` ${on} ${on === 1 ? "stays on as it is" : "stay on as they are"}.`;
  const why = held === 1 ? "is on hold until you allow it." : "are on hold until you allow them.";
  const projects = n("projects") ? `${plural(n("projects"), "project")} with settings that start something, ` : "";
  return `${projects}${plural(n("skills"), "skill")}, ${agents}${plural(n("plugins"), "plugin")} and ${plural(n("servers"), "MCP server")} found.`
    + (on ? kept : "")
    + (held ? ` ${held} ${why}` : "")
    + (Array.isArray(found?.notes) && found.notes.length ? ` ${clip(found.notes.slice(0, 3).join(" "), 400)}` : "")
    + (holdAll ? " What only a project brings is checked when that project first starts." : "");
}

const CHANGED = "extensions.changed"; // what the core put back (blocker_watch.rs), null for nothing
const ANSWERED = "extensions.changed.answered"; // its time: the shared value is up to one watch behind

function openChange() {
  const change = shared(CHANGED);
  return change && typeof change === "object" && change.time !== shared(ANSWERED) ? change : null;
}

// The core writes the switch, which also answers an open change. An older core has no such call.
async function flip(view, on) {
  const change = openChange();
  try {
    await askCore("switch", { on });
  } catch (err) {
    if (!/unknown method/i.test(err?.message)) throw err;
    return view.setCoreKey("extension_hold", on ? "true" : null);
  }
  if (change) setShared(ANSWERED, change.time);
  return true;
}

// The question about a change made outside the app. `on`: the blocker as it is now.
function question(view, t, change, on, answer) {
  const box = v_flex().id("st-ext-changed").w_full().py(6).gap(4).text_size(12.5)
    .child(div().id("st-ext-changed-title").font_semibold().text_color(t.foreground).child("The blocker was changed outside Hyper-0x ADE"));
  const say = (id, s) => box.child(div().id(id).line_height("18px").text_color(t.muted).child(s));
  if (change.off) say("st-ext-changed-off", "Something switched it off. It was switched on again.");
  const all = strings(change.items), names = all.slice(0, 3).map((name) => clip(name, 60));
  const rest = all.length - names.length + (Math.trunc(Number(change.more)) || 0);
  if (names.length) {
    const about = rest > 0 ? `${names.join(", ")} and ${rest} more` : names.length > 1 ? `${names.slice(0, -1).join(", ")} and ${names.at(-1)}` : names[0];
    say("st-ext-changed-items", `Something changed your decisions about ${about}. They were put back, or are on hold again.`);
  }
  const button = (id, label, value, kind) => view.button(t, id, label, (_e, cx) => answer(value, cx), null, kind);
  const buttons = h_flex().pt(4).gap(8);
  if (!change.off && on === false) buttons.child(button("st-ext-changed-ok", "OK", false));
  else buttons.child(button("st-ext-changed-keep", "Keep it on", true, "primary")).child(button("st-ext-changed-switch-off", "Switch it off", false));
  return box.child(buttons);
}

// `start`, then (when turning on) the key: never the key without a finished check.
function check(view, cx, turnOn, holdAll) {
  if (checking(view.ext)) return;
  view.ext.ask = false;
  act(view, cx, "check", async (e) => {
    const lost = e.list?.state === "broken"; // the core holds everything then
    setShared(CHECKING, Date.now());
    try {
      const out = await run(["start", "--json", ...(holdAll ? ["--hold-all"] : [])]);
      if (turnOn && !(await flip(view, true))) return;
      e.note = summary(out, holdAll || lost);
    } finally {
      setShared(CHECKING, null);
    }
  });
}

function decide(view, cx, args, note) {
  act(view, cx, args[0], async (e) => {
    await run(args);
    e.note = note ?? null;
  });
}

const KNOWN = ["Claude Code", "Codex", "Claude Code and Codex"];
// A row of an older core names none: Claude Code.
const agentOf = (x) => (typeof x.agent === "string" && x.agent !== "" ? x.agent : "Claude Code");

// The agents these rows name, unknown ones as they come; "" for Claude Code alone.
function agentsOf(rows) {
  const all = rows.map(agentOf), other = all.filter((a) => !KNOWN.includes(a));
  const codex = all.some((a) => a === "Codex" || a === "Claude Code and Codex");
  const claude = all.some((a) => a === "Claude Code" || a === "Claude Code and Codex");
  const ours = codex ? (claude ? "Claude Code and Codex" : "Codex") : claude && other.length ? "Claude Code" : "";
  return [ours, ...new Set(other.map((a) => clip(a, 40)))].filter(Boolean).join(", ");
}

function restart(rows) {
  if (rows.some((x) => !KNOWN.includes(agentOf(x)))) return "Restart the agent to use it.";
  return `Restart ${{ "": "Claude", Codex: "Codex" }[agentsOf(rows)] ?? "Claude or Codex"} to use it.`;
}

const objects = (v) => (Array.isArray(v) ? v.filter((x) => x !== null && typeof x === "object" && typeof x.key === "string") : []);
const strings = (v) => (Array.isArray(v) ? v.filter((x) => typeof x === "string" && x !== "") : []);
const entries = (v) => (Array.isArray(v) ? v.filter((x) => x !== null && typeof x === "object") : []);
// An older core holds for Claude Code only.
const withCodex = (list) => strings(list?.agents).includes("Codex");
const allowable = (x) => ["new", "changed", "flagged", "unchecked"].includes(x.reason) && typeof x.digest === "string" && x.digest !== "";

const detailLines = (x) => String(x.detail ?? "").split("\n").filter((s) => s.trim());

// What a project's settings would start, each with its file; the reason itself comes first for some.
function starts(x) {
  if (x.kind !== "project") return [];
  const all = detailLines(x);
  return (x.reason === "flagged" || x.reason === "unchecked" ? all.slice(1) : all).map((s) => clip(s, 200));
}

// Every line, and each in full.
const allShown = (x) => x.kind !== "project" || (starts(x).length > 0 && starts(x).length <= 3 && !starts(x).some((s) => s.endsWith("\u2026")));

function reason(x) {
  if (x.reason === "new") return REASON.new;
  if (x.reason === "changed") {
    const files = Array.isArray(x.changed) ? x.changed : [];
    if (!files.length) return REASON.changed;
    return `${REASON.changed}: ${files.slice(0, 3).map((f) => clip(f, 60)).join(", ")}${files.length > 3 ? ` and ${files.length - 3} more` : ""}`;
  }
  if (x.reason === "flagged" || x.reason === "unchecked") return `${REASON[x.reason]}: ${clip(x.kind === "project" ? detailLines(x)[0] ?? "" : x.detail, 200)}`;
  return x.detail && x.kind !== "project" ? `On hold for another reason: ${clip(x.detail, 200)}` : "On hold for another reason";
}

// The held items of a project folder, for the folders with two or more to allow at once; flagged and unchecked ones go one by one.
function projects(held) {
  const found = new Map();
  for (const x of held) {
    if (x.project !== true || x.kind === "project" || x.reason === "flagged" || x.reason === "unchecked" || !allowable(x)) continue;
    const place = slashed(x.place);
    // `<file> from <folder>` belongs to the file's project. The innermost match wins.
    const file = place.replace(/(\.json|\.toml) from .*$/, "$1");
    const cut = Math.max(...["/.claude/skills/", "/.claude/commands/", "/.claude/agents/", "/.mcp.json", "/.codex/config.toml", "/.codex/skills/", "/.agents/skills/"].map((m) => file.lastIndexOf(m)));
    if (cut <= 0) continue;
    const folder = file.slice(0, cut);
    if (folder === slashed(home())) continue; // the person's own ~/.codex and ~/.agents
    found.set(folder, [...(found.get(folder) ?? []), x]);
  }
  return [...found].filter(([, items]) => items.length > 1);
}

const line = (t, id, text, color) => div().id(id).pt(6).text_size(12.5).line_height("18px").text_color(color ?? t.dim).child(text);
const title = (t, text) => div().pt(12).pb(4).text_size(12).font_semibold().text_color(t.dim).child(text);

// A preview of a cleaned copy, or why there is none, for the held skill `key`.
function cleanCopy(view, cx, key) {
  act(view, cx, "clean", async (e) => {
    e.clean = { key };
    try {
      const made = await askCore("clean", { key });
      e.clean = made?.offered === true ? { key, made, open: {} } : { key, why: clip(made?.reason || "No copy is offered.", 300) };
    } catch (err) {
      e.clean = { key, why: clip(err?.message ?? err, 300) };
    }
  });
}

function useCopy(view, cx) {
  const { key, made } = view.ext.clean ?? {};
  if (!made) return;
  act(view, cx, "clean_keep", async (e) => {
    try {
      const kept = await askCore("clean_keep", { key, source_digest: made.source_digest, digest: made.digest });
      if (typeof kept?.name !== "string" || !kept.name) throw new Error("The core did not say whether the copy is on. Look again.");
      e.clean = null;
      e.note = `${clip(kept.name, 80)} is on. The original stays off.`;
    } catch (err) {
      e.clean = { key, why: clip(err?.message ?? err, 300) };
    }
  });
}

// One file of the preview: "-" what the copy drops, "+" what it adds, long unchanged stretches folded.
function cleanFile(view, t, file, i) {
  const c = view.ext.clean, all = entries(file.lines);
  const box = v_flex().id(`st-ext-clean-file-${i}`).pt(8).child(div().font_semibold().text_color(t.foreground).child(clip(file.path, 200)));
  const draw = (x, sign, color) => h_flex().gap(8).items_start()
    .child(div().w(10).flex_none().text_color(color).child(sign))
    .child(div().flex_1().min_w(0).text_color(color).child(clip(String(x.text ?? "").replaceAll("\t", "    "), 410)));
  let same = [], start = 0;
  const flush = () => {
    const lines = same, id = `${i}-${start}`;
    same = [];
    if (lines.length <= 6 || c.open[id]) return lines.forEach((x) => box.child(draw(x, " ", t.dim)));
    box.child(h_flex().child(view.button(t, `st-ext-clean-fold-${id}`, `${lines.length} lines unchanged`, (_e, cx) => { c.open[id] = true; cx.notify(); })));
  };
  all.forEach((x, at) => {
    const plus = x.added === true;
    if (!x.removed && !plus) {
      if (!same.length) start = at;
      same.push(x);
      return;
    }
    flush();
    box.child(draw(x, plus ? "+" : "-", plus ? t.done : t.blocked));
  });
  flush();
  if (file.more > 0) box.child(div().text_color(t.dim).child(`${plural(file.more, "more line")} not shown`));
  return box;
}

function cleanPanel(view, t) {
  const e = view.ext, made = e.clean.made;
  const panel = v_flex().id("st-ext-clean").w_full().my(6).p(10).gap(4).rounded(8).border_1().border_color(t.border).text_size(12)
    .child(div().id("st-ext-clean-title").text_size(13).font_semibold().text_color(t.foreground).child("Cleaned copy, please review"))
    .child(div().id("st-ext-clean-about").text_color(t.dim).child("The original stays off. Nothing is switched on until you say so."));
  entries(made.files).forEach((file, i) => panel.child(cleanFile(view, t, file, i)));
  if (made.more_files > 0) panel.child(div().text_color(t.dim).child(`${plural(made.more_files, "more file")} not shown`));
  const list = (id, heading, rows, more) => {
    if (!rows.length) return;
    const box = v_flex().id(id).pt(8).child(div().font_semibold().text_color(t.foreground).child(heading));
    for (const row of rows) box.child(div().text_color(t.dim).child(row));
    if (more > 0) box.child(div().text_color(t.dim).child(`and ${more} more`));
    panel.child(box);
  };
  list("st-ext-clean-left-out", "Left out", entries(made.left_out).filter((x) => x.path).map((x) => `${clip(x.path, 200)}: ${clip(x.why, 300)}`), made.more_left_out);
  list("st-ext-clean-as-is", "Copied unchanged, please look at these yourself", strings(made.as_is).map((x) => clip(x, 200)), made.more_as_is);
  return panel.child(h_flex().pt(8).gap(8)
    .child(view.button(t, "st-ext-clean-use", e.busy === "clean_keep" ? "Saving\u2026" : "Use this copy", (_e, cx) => useCopy(view, cx), null, "primary"))
    .child(e.busy === "clean_keep" ? div().id("st-ext-clean-close").text_color(t.muted).child("Close")
      : view.button(t, "st-ext-clean-close", "Close", (_e, cx) => { if (e.busy !== "clean_keep") e.clean = null; cx.notify(); })));
}

// The list is read again just before, so nothing decided elsewhere is lost.
function changeTools(view, cx, key, change) {
  view.ext.confirmAll = null;
  act(view, cx, "tools", async () => {
    const got = await readExtensions();
    const server = objects(got.list?.limited).find((x) => x.key === key);
    if (!server) throw new Error(got.error ?? "That server's tool list is gone. Look again.");
    await askCore("tools", { key, tools: change(strings(server.tools)) });
  });
}

function limitedPart(view, t, part, servers) {
  const e = view.ext;
  if (servers.length) part.child(title(t, "Servers with a tool list"));
  servers.forEach((s, i) => {
    const row = (name, button) => h_flex().gap(8).items_center().child(div().flex_1().min_w(0).text_color(t.foreground).child(name)).child(button);
    const box = v_flex().id(`st-ext-limited-${i}`).w_full().py(6).gap(4).border_b(1).border_color(t.border).text_size(12.5)
      .child(h_flex().gap(8).child(div().font_semibold().text_color(t.foreground).child(clip(s.name, 60))).child(div().text_color(t.dim).child(short(s.place))));
    if (agentsOf([s])) box.child(div().text_color(t.muted).child(`${agentsOf([s])}. ${CLAUDE_ONLY}`));
    const tools = strings(s.tools);
    if (!tools.length) box.child(div().text_color(t.dim).child("No tool is allowed yet."));
    tools.forEach((name, j) => box.child(row(clip(name, 128), view.button(t, `st-ext-tool-remove-${i}-${j}`, "Remove",
      (_e, cx) => changeTools(view, cx, s.key, (now) => now.filter((x) => x !== name))))));
    strings(s.asked).forEach((name, j) => box.child(row(`${clip(name, 128)} \u00b7 asked for and stopped`, view.button(t, `st-ext-tool-allow-${i}-${j}`, "Allow tool",
      (_e, cx) => changeTools(view, cx, s.key, (now) => [...new Set([...now, name])])))));
    // A second click counts only on the drawn question.
    const armed = e.confirmAll === s.key;
    box.child(h_flex().child(view.button(t, `st-ext-tool-all-${i}`, armed ? "Click again to allow all tools" : "Allow all tools", (_e, cx) => {
      if (armed && e.confirmAll === s.key) return changeTools(view, cx, s.key, () => null);
      e.confirmAll = s.key;
      cx.notify();
    })));
    part.child(box);
  });
}

// "Block log (n)" and, when opened, its lines; nothing without any.
function logPart(view, t, part) {
  const e = view.ext, lines = logLines(e.list);
  if (!lines.length) return part;
  const blocks = blockCount(e.list) ?? lines.length;
  part.child(view.row(t, `Block log (${blocks})`, blocks > lines.length ? `The last ${lines.length} are kept.` : null,
    view.button(t, "st-ext-log", e.log.open ? "Hide" : "Show", (_e, cx) => { e.log.open = !e.log.open; e.log.shown = PAGE; cx.notify(); })));
  if (Array.isArray(e.list.limited)) part.child(reportPart(view, t, "st-ext-report"));
  return e.log.open ? part.child(blockLog(t, view, lines, e.log, "st-ext-log")) : part;
}

// One item: what it is, the lines about it, and its buttons.
function item(view, t, id, x, about, buttons) {
  const who = agentsOf([x]);
  const words = v_flex().flex_1().min_w(0).gap(2)
    .child(h_flex().gap(8).child(div().text_color(t.dim).child(date(x.time))).child(div().text_color(t.foreground).child(clip(x.name, 60))).child(div().text_color(t.muted).child(kindOf(x))).children(who ? [div().text_color(t.muted).child(who)] : []));
  for (const text of about) words.child(div().text_color(t.dim).child(text));
  return h_flex().id(id).w_full().py(6).gap(8).items_center().border_b(1).border_color(t.border).text_size(12.5).child(words).children(buttons);
}

function listed(view, t, part) {
  const e = view.ext, l = e.list;
  // The blocker is on and the list is gone: nothing may come back on by itself.
  const again = () => part.child(h_flex().pt(6).child(view.button(t, "st-ext-check", "Check again", (_e, cx) => check(view, cx, false, true))));
  if (l.state === "broken") {
    const why = clip(l.error, 200).replace(/\.$/, "");
    part.child(line(t, "st-ext-broken", `Couldn't read the list${why ? `: ${why}` : ""}. ${LOST}`, t.blocked));
    return again();
  }
  if (l.state === "missing") {
    part.child(line(t, "st-ext-missing", "Not checked yet"));
    part.child(line(t, "st-ext-lost", LOST));
    return again();
  }
  const held = objects(l.held), blocked = objects(l.blocked), recent = objects(l.recent), limited = objects(l.limited);
  const newer = Array.isArray(l.limited); // an older core has none of the calls below
  if (!held.length && !blocked.length && !recent.length && !limited.length && !logLines(l).length) part.child(line(t, "st-ext-none", "Nothing blocked yet"));
  projects(held).forEach(([folder, items], i) => {
    part.child(h_flex().pt(8).gap(8).items_center()
      .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.dim).child(short(folder)))
      .child(view.button(t, `st-ext-allow-all-${i}`, `Allow all in this project (${items.length})`,
        (_e, cx) => decide(view, cx, ["allow", ...items.flatMap((x) => [x.key, x.digest])], restart(items)))));
  });
  held.slice(0, e.shown).forEach((x, i) => {
    const stops = Math.trunc(Number(x.stops)) || 0;
    const about = [short(x.place), reason(x), ...starts(x)];
    if (x.kind === "project" && (!agentOf(x) || agentOf(x).includes("Claude"))) about.push(WHOLE);
    if (stops > 0) about.push(`Stopped ${stops === 1 ? "1 time" : `${stops} times`}`);
    // A plugin's servers come and go with the plugin.
    const tools = newer && x.kind === "mcp" && allowable(x) && ["Claude Code", "Claude Code and Codex"].includes(agentOf(x)) && !/^plugin[_:]/.test(String(x.name));
    const clean = e.clean?.key === x.key ? e.clean : null;
    part.child(item(view, t, `st-ext-held-${i}`, x, about, [
      ...(allowable(x) ? [view.button(t, `st-ext-allow-${i}`, "Allow", (_e, cx) => decide(view, cx, ["allow", x.key, x.digest], restart([x])))] : []),
      ...(tools ? [view.button(t, `st-ext-allow-tools-${i}`, "Allow only tools I choose", (_e, cx) => act(view, cx, "allow", async () => {
        await askCore("allow", { items: [{ key: x.key, digest: x.digest, tools_only: true }] });
        e.note = restart([x]);
      }))] : []),
      ...(newer && x.kind === "skill" ? [view.button(t, `st-ext-clean-${i}`, e.busy === "clean" && clean ? "Making\u2026" : "Make a clean copy", (_e, cx) => cleanCopy(view, cx, x.key))] : []),
      view.button(t, `st-ext-block-${i}`, "Keep blocked", (_e, cx) => decide(view, cx, ["block", x.key])),
    ]));
    if (tools) part.child(line(t, `st-ext-tools-note-${i}`, agentsOf([x]) ? `${TOOLS_NOTE} ${CLAUDE_ONLY}` : TOOLS_NOTE));
    if (clean?.why) part.child(line(t, `st-ext-clean-why-${i}`, clean.why, t.blocked));
    if (clean?.made) part.child(cleanPanel(view, t));
  });
  if (e.clean?.why && !held.some((x) => x.key === e.clean.key)) part.child(line(t, "st-ext-clean-gone", e.clean.why, t.blocked));
  if (held.length > e.shown) part.child(h_flex().pt(6).child(view.button(t, "st-ext-more", "Show more", (_e, cx) => { e.shown += PAGE; cx.notify(); })));
  limitedPart(view, t, part, limited);
  const undo = (id, x) => view.button(t, id, "Undo", (_e, cx) => decide(view, cx, ["undo", x.key]));
  if (blocked.length) part.child(title(t, "Blocked by you"));
  blocked.forEach((x, i) => part.child(item(view, t, `st-ext-blocked-${i}`, x, [short(x.place), ...(x.undo === false && x.detail ? [clip(x.detail, 200)] : [])], x.undo === false ? [] : [undo(`st-ext-unblock-${i}`, x)])));
  if (recent.length) part.child(title(t, "Recent decisions"));
  recent.forEach((x, i) => part.child(item(view, t, `st-ext-recent-${i}`, x, [short(x.place), x.action === "allowed" ? "Allowed" : x.action === "blocked" ? "Blocked" : "Decided"], [undo(`st-ext-undo-${i}`, x)])));
  return part;
}

export function extensionModes(view, t) {
  const e = view.ext;
  const control = !e.read || (e.old && !e.on) // an old core: off only
    ? div().id("st-ext-disabled").w(36).h(20).rounded(10).p(2).bg(t.hover).child(div().w(16).h(16).rounded(8).bg(t.muted))
    : view.toggle(t, "st-ext", e.on, (_e, cx) => {
      if (e.on) return act(view, cx, "off", () => flip(view, false));
      if (!firstTime(e)) return check(view, cx, true);
      if (e.busy || checking(e)) return;
      e.ask = true;
      cx.notify();
    });
  const part = v_flex().w_full().child(view.row(t, "Skill and MCP blocker", withCodex(e.list) ? ABOUT_CODEX : e.error ? ABOUT_ANY : ABOUT, control));
  const change = openChange();
  if (change && e.read) part.child(question(view, t, change, e.on, (on, cx) => act(view, cx, "switch", () => flip(view, on))));
  if (e.busy === "check" || checking(e)) part.child(line(t, "st-ext-checking", `Checking your skills\u2026${e.on ? "" : " They stay on until the check is done."}`, t.working));
  if (e.ask && !e.on && !e.old && firstTime(e)) {
    const answer = (id, label, holdAll, kind) => view.button(t, id, label, (_e, cx) => { if (e.ask) check(view, cx, true, holdAll); }, null, kind);
    part.child(line(t, "st-ext-ask", ASK, t.foreground)).child(h_flex().pt(6).gap(8)
      .child(answer("st-ext-ask-keep", "Keep them on", false, "primary"))
      .child(answer("st-ext-ask-hold", "Hold all", true))
      .child(view.button(t, "st-ext-ask-cancel", "Cancel", (_e, cx) => { e.ask = false; cx.notify(); })));
  }
  if (e.note) part.child(line(t, "st-ext-note", e.note, t.foreground));
  if (e.actionError) part.child(line(t, "st-ext-action-error", e.actionError, t.blocked));
  if (!e.read) return part.child(line(t, "st-ext-reading", "Reading\u2026"));
  if (e.old) part.child(line(t, "st-ext-old", "Update Hyper-0x core to use this", t.blocked));
  if (e.error) part.child(line(t, "st-ext-error", e.error, t.blocked));
  if (!e.on || e.old) {
    part.child(view.row(t, "Only warn me", "Checks skills when an agent starts and lists what looks risky, but blocks nothing.",
      view.toggle(t, "st-ext-warn", e.warn, (_e, cx) => {
        cx.spawn(async (cx) => {
          if (await view.setCoreKey("skill_scan", e.warn ? null : "true")) e.warn = !e.warn;
          cx.notify();
        });
      })));
    return logPart(view, t, part);
  }
  if (!e.list) return part;
  part.child(line(t, "st-ext-here", "This list is for this computer."));
  part.child(line(t, "st-ext-cover", withCodex(e.list) ? COVER_CODEX : COVER));
  return logPart(view, t, listed(view, t, part));
}

// The notice about what is newly on hold. window.rs keeps a hidden copy of Settings that draws only this card.
const SEEN = "extensions.alert.seen"; // what was already announced, kept across restarts
const STAMP = "extensions.alert.stamp"; // set by window.rs: the decision file's time and size
const idOf = (x) => JSON.stringify(x.tool ? ["tool", x.key, x.asked, x.digest] : [x.key, x.digest ?? x.reason]);

// A stopped tool of a server with a list: one per tool and contents.
function toolAsks(list) {
  return objects(list?.limited).filter((s) => typeof s.name === "string" && s.name !== "")
    .flatMap((s) => strings(s.asked).map((asked) => ({ tool: true, key: s.key, name: s.name, agent: s.agent, asked, digest: s.digest })));
}

export function alertInit(view, cx) {
  const a = (view.alert = { held: [], listed: [], note: null, busy: false, loading: false, read: null, at: 0, on: null, switching: false, failed: null });
  const tick = (cx) => {
    if (a.loading || a.busy || !windowVisible()) return;
    a.loading = true;
    cx.spawn(async (cx) => {
      try {
        const on = await readCoreFlag("extension_hold");
        if (on === null) return;
        if (a.on !== on) {
          a.on = on;
          cx.notify();
        }
        // The core is a program to start: only after a change, or every 30 s if there is no file to watch.
        const stamp = shared(STAMP) || "", now = on ? `on ${stamp}` : "off";
        if (now === a.read && (stamp || !on || Date.now() - a.at < 30000)) return;
        if (await alertRead(a)) Object.assign(a, { read: now, at: Date.now() });
        cx.notify();
      } finally {
        a.loading = false;
      }
    });
  };
  tick(cx);
  cx.timer.every(5000, tick);
}

const answered = () => (Array.isArray(shared(SEEN)) ? shared(SEEN) : []);

// The card shows what is on hold and not answered. False when it couldn't be read: the card stays as it was.
async function alertRead(a) {
  const on = await readCoreFlag("extension_hold");
  if (on === null) return false;
  const got = on ? await readExtensions() : null;
  if (got?.error) return false;
  const list = got?.list?.state === "ok" ? got.list : null;
  const items = [...objects(list?.held), ...toolAsks(list)], seen = answered();
  a.listed = [...items, ...objects(list?.blocked)].map(idOf);
  const shown = items.filter((x) => !seen.includes(idOf(x)));
  if (!list || shown.map(idOf).join() !== a.held.map(idOf).join()) a.note = null;
  a.held = shown;
  a.cover = withCodex(list) ? `${COVER_CODEX} ${CODEX_WHEN}` : COVER;
  return true;
}

// Only what the card showed is remembered, and only once the person answered it.
function alertAnswer(a, shown, cx) {
  const done = shown.map(idOf), seen = answered();
  // What is still listed comes first, so the limit never drops it.
  const keep = [...new Set([...done, ...seen.filter((id) => a.listed.includes(id))])];
  setShared(SEEN, [...new Set([...keep, ...seen])].slice(0, Math.max(500, keep.length)));
  a.held = a.held.filter((x) => !done.includes(idOf(x)));
  a.note = null;
  cx.notify();
}

function alertAllow(a, cx, x) {
  if (a.busy) return;
  a.busy = true;
  a.note = null;
  cx.spawn(async (cx) => {
    try {
      await run(["allow", x.key, x.digest]);
      alertAnswer(a, [x], cx);
      notify({ title: `Allowed: ${clip(x.name, 60)}`, body: restart([x]), level: "success" });
    } catch (err) {
      const said = clip(err?.message ?? err, 300);
      await alertRead(a);
      const now = a.held.find((y) => y.key === x.key);
      a.note = now && idOf(now) !== idOf(x) ? "It changed since this notice, so nothing was allowed. This is how it is now." : said;
    } finally {
      a.busy = false;
    }
    cx.notify();
  });
  cx.notify();
}

function alertSwitch(view, cx, change, on) {
  const a = view.alert;
  if (a.switching) return;
  a.switching = true;
  a.failed = null;
  cx.spawn(async (cx) => {
    try {
      await flip(view, on);
    } catch (err) {
      a.failed = { time: change.time, said: clip(err?.message ?? err, 300) };
    } finally {
      a.switching = false;
    }
    cx.notify();
  });
  cx.notify();
}

export function alertView(view, t) {
  const a = view.alert, change = openChange();
  if (!change && !a.held.length && !a.note) return div();
  const card = v_flex().id("st-alert").w_full().p(12).gap(4).rounded(8).border_1().border_color(t.border).bg(t.popover).text_size(12.5);
  const text = (id, s, color) => div().id(id).line_height("18px").text_color(color).child(s);
  const shown = a.held, n = shown.length;
  const off = shown.filter((y) => !y.tool), asks = shown.filter((y) => y.tool), x = off[0];
  const head = (id, s) => card.child(text(id, s, t.foreground).font_semibold());
  if (change) {
    card.child(question(view, t, change, a.on, (on, cx) => alertSwitch(view, cx, change, on)));
    if (a.failed && a.failed.time === change.time) card.child(text("st-alert-changed-error", a.failed.said, t.blocked));
  }
  if (off.length === 1) {
    head("st-alert-title", x.kind === "project" ? `The settings of ${clip(x.name, 60)} are off until you allow them` : `${kindOf(x)} ${clip(x.name, 60)} is off until you allow it`);
    const stopped = Math.trunc(Number(x.stops)) > 0 ? " \u00b7 A use of it was stopped" : "";
    card.child(text("st-alert-why", `${reason(x)}${stopped}`, t.muted));
    const all = starts(x);
    all.slice(0, 3).forEach((s, i) => card.child(text(`st-alert-start-${i}`, s, t.muted)));
    const rest = Number(/^and (\d+) more$/.exec(all.at(-1))?.[1]) || 1; // the core's own last line
    if (all.length > 3) card.child(text("st-alert-start-more", `${all.length - 4 + rest} more in the details`, t.muted));
    card
      .child(text("st-alert-from", `${x.project === true ? "From a project" : "Personal"}: ${short(x.place)}${agentsOf([x]) && ` \u00b7 ${agentsOf([x])}`}`, t.dim));
  } else if (off.length > 1) {
    const fresh = off.every((y) => y.reason === "new") ? "new " : "";
    const what = off.some((y) => y.kind === "project") ? "items" : off.some((y) => y.kind === "agent") ? "skills, agents and MCP servers" : "skills and MCP servers";
    head("st-alert-title", `${off.length} ${fresh}${what} are off until you allow them`);
    if (agentsOf(off)) card.child(text("st-alert-from", agentsOf(off), t.dim));
  }
  if (asks.length) {
    const servers = new Set(asks.map((y) => y.key)).size;
    const who = agentsOf(asks);
    head(off.length ? "st-alert-tool" : "st-alert-title",
      `${servers === 1 ? clip(asks[0].name, 60) : `${servers} servers`} asked for a tool that is not on your list${who && ` \u00b7 ${who}`}`);
  }
  if (n) card.child(text("st-alert-cover", a.cover, t.dim));
  if (a.note) card.child(text("st-alert-note", a.note, t.blocked));
  const buttons = h_flex().pt(4).gap(8).child(view.button(t, "st-alert-keep", n ? "Keep blocked" : "Close", (_e, cx) => alertAnswer(a, shown, cx)));
  if (n) {
    buttons.child(view.button(t, "st-alert-details", "Show details", (_e, cx) => {
      alertAnswer(a, shown, cx);
      command("app.settings", { section: "modes" });
    }));
  }
  // Allow only where everything that would start is on the card.
  if (n === 1 && x && allowable(x) && allShown(x)) buttons.child(view.button(t, "st-alert-allow", a.busy ? "Allowing\u2026" : "Allow", (_e, cx) => alertAllow(a, cx, x), null, "primary"));
  return n || a.note ? card.child(buttons) : card;
}
