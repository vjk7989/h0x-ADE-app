// Sessions: the agent sessions that ran in the shown space's folder, from
// h0x-core (`session list`), newest first with pinned ones on top. Pinned,
// hidden and renamed live in shared("sessions"), keyed by machine, folder,
// agent and id; shared("sessions.count") keeps each folder's visible count for
// the spaces list. A list is asked for when the space changes or the window
// comes back, never per frame. The ⋯ menu (mod "menu", tab "session") and the
// delete dialog (mod "confirm" with buttons) send "sessions.<command>" here.
// "Resume all agents" brings back the shown space's agent panes whose agent no
// longer runs. Saving and restoring whole spaces lives in the Workspaces mod.

import { View, div, svg, image } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { spaces, panes, terminals, core, exec, home, knownAgents, run, openOverlay, notify, nextCommand, shared, setShared, theme, window, windowVisible, layout } from "h0x";

const placed = (n) => n?.content?.mod === "sessions" || (n?.children ?? []).some(placed);

// Whether the layout shows this panel: no hidden node on the way, and the
// selected child of each stack. Not in the layout (an overlay, a pane): shown.
function shown(root) {
  const walk = (n) => {
    if (!n || n.hidden) return false;
    if (n.content?.mod === "sessions") return true;
    const children = (n.children ?? []).filter((c) => !c.hidden);
    if (n.type === "stack") return walk(children.find((c) => c.id === n.active) ?? children[0]);
    return children.some(walk);
  };
  return !placed(root) || walk(root);
}

// A space's folder as the spaces list keys its count.
const where = (s) => JSON.stringify([s.machine ?? null, s.folder]);

// Stored maps (shared values people's files can hold anything in): only a
// plain object counts, and only its own keys ("constructor" is a name too).
const plain = (v) => (v && typeof v === "object" && !Array.isArray(v) ? v : null);
const has = (o, k) => Boolean(plain(o)) && Object.prototype.hasOwnProperty.call(o, k);
const own = (o, k) => (has(o, k) ? o[k] : undefined);
// Sets an own key, "__proto__" included.
const put = (o, k, v) => Object.defineProperty(o, k, { value: v, enumerable: true, writable: true, configurable: true });

// One `h0x-core session <verb>`: its JSON, or { error: { kind, message } }.
// An older core without `session` answers kind "usage".
async function ask(on, verb, rest) {
  const args = ["session", verb, "--json", ...(on ? (on.startsWith("-") ? [`--on=${on}`] : ["--on", on]) : []), ...(rest.length ? ["--", ...rest] : [])];
  let r;
  try {
    r = await core(args);
  } catch (e) {
    return { error: { kind: "unavailable", message: String(e?.message ?? e) } };
  }
  if (r.code === 0) {
    try {
      return JSON.parse(r.stdout);
    } catch {
      return { error: { kind: "unreadable", message: "h0x-core answered something unreadable." } };
    }
  }
  try {
    const error = JSON.parse(r.stderr || r.stdout).error;
    if (error?.kind) return { error };
  } catch {}
  const text = (r.stderr || r.stdout || "").trim();
  return { error: { kind: /unrecognized subcommand/i.test(text) ? "usage" : "failed", message: text || "h0x-core failed." } };
}

// "now", "5m", "3h", "2d", "4mo", "1y".
export function ago(ms, now) {
  if (typeof ms !== "number" || !Number.isFinite(ms)) return "";
  const m = Math.floor(Math.max(0, now - ms) / 60000);
  if (m < 1) return "now";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  const d = Math.floor(h / 24);
  if (d < 30) return `${d}d`;
  return d < 365 ? `${Math.floor(d / 30)}mo` : `${Math.floor(d / 365)}y`;
}

// Rows drawn before "Show N more".
const LIMIT = 50;

// Its words as a person would type them.
const shell = (argv) => argv.map((w) => (w === "" || /[\s"'$`\\]/.test(w) ? JSON.stringify(w) : w)).join(" ");

const used = (on, agent, id) => `${on ?? ""}\n${agent}\n${id}`;

const SHELLS = ["zsh", "bash", "fish", "sh", "dash", "nu", "pwsh", "powershell", "cmd", "elvish", "xonsh", "tcsh", "csh", "ksh", "ion"];
const stem = (p) => p.split(/[\\/]/).pop().replace(/\.exe$/i, "").toLowerCase();

// Options that start a plain shell; any other word may carry a command.
const PLAIN = ["-l", "-i", "-il", "-li", "--login", "--interactive", "-nologo", "-noprofile"];

// Whether we know only a shell waits in a terminal, so closing it stops nothing. `foreground` null: the core could not
// read it. No `foreground` key: an older core, which only says what the terminal started with.
function atShell(r) {
  const fg = r?.foreground;
  if (fg === null) return false;
  const [first, ...rest] = fg ? fg.argv ?? [] : r?.argv ?? [];
  if (!SHELLS.includes(stem(first ?? "").replace(/^-/, ""))) return false;
  // PowerShell as the app starts it is back at its prompt after its command.
  return rest.every((w) => PLAIN.includes(w.toLowerCase())) || (Boolean(fg) && rest.some((w) => /^-noexit$/i.test(w)));
}

// The computer a terminal is on: the same session id on another one is another conversation.
const computer = (address) => (address.includes("/") ? address.split("/")[0] : "");
// The conversation a terminal has (its label h0x.session, `<agent>:<id>`), else null.
const conversation = (r) => {
  const label = (r?.asleep || r?.state === "live") && r.labels?.["h0x.session"];
  return label ? `${computer(r.address)}\n${label.replace(":", "\n")}` : null;
};
// Whether its conversation is taken: an agent runs there, or sleeps and comes back with it.
const holds = (r) => Boolean(conversation(r)) && (r.asleep || !atShell(r));
// The conversations that are open now: no second agent may write to one.
const held = () => terminals().filter(holds).map(conversation);

// Gives each agent pane without a session of its own the newest one of its agent
// in its folder (`base` when it has none) that no terminal has, else null.
async function assign(on, base, items) {
  const lists = new Map();
  const taken = new Set([...terminals().map(conversation).filter(Boolean), ...items.filter((x) => x.session).map((x) => used(on, x.agent, x.session))]);
  for (const item of items) {
    if (item.session) continue;
    const folder = item.cwd || base;
    if (!lists.has(folder)) {
      const r = await ask(on, "list", folder ? [folder] : []);
      lists.set(folder, Array.isArray(r.sessions) ? r.sessions : []);
    }
    const x = lists.get(folder).find((x) => x.agent === item.agent && !taken.has(used(on, x.agent, x.id)));
    if (x) taken.add(used(on, x.agent, x.id));
    item.session = x?.id ?? null;
  }
}

// What an agent pane starts: its session's resume argv, once per session id;
// else (no session, gone, an older core) `fresh`, and `lost` gets its agent.
async function launch(on, item, fresh, started, lost) {
  if (item.session && !started.has(used(on, item.agent, item.session))) {
    started.add(used(on, item.agent, item.session));
    const r = await ask(on, "resume", [item.agent, item.session]);
    if (!r.error && Array.isArray(r.argv) && r.argv.length) return r.argv;
  }
  lost.push(item.agent);
  return fresh?.length ? fresh : undefined;
}

export default class Sessions extends View {
  init(_props, cx) {
    this.list = [];
    this.state = "loading"; // "ready" | "old" (core without `session`) | "error"
    this.programs = [];
    this.check(cx);
    cx.spawn(async (cx) => {
      this.programs = await knownAgents().catch(() => []);
      cx.notify();
    });
    cx.timer.every(1000, (cx) => this.check(cx));
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        this.command(command, cx);
        cx.notify();
      }
    });
  }

  // Another space, or the window back in front: ask again.
  // Hidden (another panel tab, a closed panel): asks nothing until shown again.
  check(cx) {
    const active = windowVisible();
    const back = active && this.active === false;
    this.active = active;
    if (!active) return; // nothing to look at; `back` asks again
    const s = spaces().find((x) => x.active);
    if (!shown(layout())) {
      this.missed ||= back;
      return;
    }
    if ((s ? where(s) : null) !== this.key || back || this.missed) {
      this.missed = false;
      this.refresh(cx);
    }
  }

  refresh(cx) {
    const s = spaces().find((x) => x.active);
    const key = s ? where(s) : null;
    if (key !== this.key) {
      this.key = key;
      this.list = [];
      this.state = "loading";
      this.renaming = null;
    }
    if (!s) {
      this.state = "ready";
      return;
    }
    const on = s.machine ?? null;
    // Empty: the machine's home (`--on` without a folder means that already).
    const folder = s.folder || (on ? "" : home());
    cx.spawn(async (cx) => {
      const r = await ask(on, "list", folder ? [folder] : []);
      if (this.key !== key) return;
      this.space = { id: s.id, on, folder };
      if (r.error) {
        this.state = r.error.kind === "usage" ? "old" : "error";
        this.error = r.error.message;
        this.list = [];
      } else {
        this.state = "ready";
        this.list = (Array.isArray(r.sessions) ? r.sessions : []).map((x) => ({ ...x, mark: JSON.stringify([on, s.folder, x.agent, x.id]) }));
      }
      cx.notify();
    });
  }

  // Shown ones, pinned first, each with its HyperOx-side state as `mine`; made
  // again only when the list or the marks changed.
  rows() {
    const marks = plain(shared("sessions"));
    const seen = JSON.stringify(marks);
    if (this.made?.list !== this.list || this.made.seen !== seen) {
      const shown = this.list.map((x) => ({ ...x, mine: plain(own(marks, x.mark)) ?? {} })).filter((x) => !x.mine.hidden);
      this.made = { list: this.list, seen, rows: [...shown.filter((x) => x.mine.pinned), ...shown.filter((x) => !x.mine.pinned)] };
    }
    return this.made.rows;
  }

  // Merges into (null: forgets) a session's HyperOx-side state.
  setMark(x, change) {
    const all = { ...plain(shared("sessions")) };
    const next = change && { ...plain(own(all, x.mark)), ...change };
    for (const k of Object.keys(next ?? {})) if (!next[k]) delete next[k];
    if (next && Object.keys(next).length) put(all, x.mark, next);
    else delete all[x.mark];
    setShared("sessions", all);
  }

  program(x) {
    return this.programs.find((p) => p.key === x.agent);
  }

  title(x) {
    return x.mine?.name || x.title || `${this.program(x)?.name ?? x.agent} session`;
  }

  fail(title, message) {
    notify({ title, body: message ?? "", level: "error" });
  }

  menu(x) {
    this.target = x;
    openOverlay({ mod: "menu", kind: "popup", width: 220, height: 300, props: { tab: "session", target: { pinned: Boolean(x.mine?.pinned), local: !this.space?.on } } });
  }

  command(c, cx) {
    const x = this.target;
    if (!x) return;
    if (c === "resume" || c === "resume-tab") this.resume(x, c === "resume-tab", cx);
    else if (c === "pin" || c === "unpin") this.setMark(x, { pinned: c === "pin" });
    else if (c === "rename") this.rename(x);
    else if (c === "copy") this.withArgv(x, cx, (argv, cx) => {
      cx.write_to_clipboard(shell(argv));
      notify({ title: "Copied the resume command", body: shell(argv), level: "success" });
    });
    else if (c === "reveal") this.reveal(x, cx);
    else if (c === "delete") this.askDelete(x);
    else if (c === "hide") this.setMark(x, { hidden: true });
    else if (c === "trash") this.trash(x, cx);
  }

  withArgv(x, cx, then) {
    const on = this.space?.on ?? null;
    cx.spawn(async (cx) => {
      const r = await ask(on, "resume", [x.agent, x.id]);
      if (r.error || !Array.isArray(r.argv) || !r.argv.length) return this.fail("Couldn't resume the session", r.error?.message);
      then(r.argv, cx);
      cx.notify();
    });
  }

  // In this tab: beside the focused pane. Either way in the folder it ran in.
  resume(x, newTab, cx) {
    const { id, folder, on } = this.space ?? {};
    // Open already, or asleep: a second agent on one conversation would write over the first.
    const kept = terminals().find((r) => conversation(r) === used(on, x.agent, x.id) && holds(r));
    if (kept) {
      const pane = panes().find((p) => p.terminal === kept.address);
      if (pane) return run("pane.focus", { pane: pane.pane });
      // A sleeping one gets a pane, as a parked terminal does; shown, it wakes.
      return kept.asleep ? run("terminal.keep", { terminal: kept.address, place: newTab ? "tab" : "right" }) : run("agent.focus", { terminal: kept.address });
    }
    this.withArgv(x, cx, (argv) => {
      const at = folder ? { folder } : {};
      if (newTab) run("tab.new", { space: id, ...at, argv });
      else run("terminal.open", { argv, ...at, place: "right" });
    });
  }

  rename(x) {
    this.renaming = x.mark;
    this.input = InputState.new({ value: this.title(x) });
    this.input.set_selected_range({ start: 0, end: this.title(x).length });
    this.input.on("submit", (_e, cx) => {
      this.setMark(x, { name: this.input.value().trim() });
      this.renaming = null;
      cx.notify();
    });
    this.input.focus();
  }

  // This computer's file manager, with the file selected where it can be.
  reveal(x, cx) {
    const platform = window()?.platform;
    // Explorer splits its argument on commas and quotes (same guard as links.rs, ADR-050).
    if (typeof x.path !== "string" || !x.path) return this.fail("Couldn't show the file", "This session has no file to show.");
    if (platform === "windows" && /[,"`]/.test(x.path)) return this.fail("Couldn't show the file", "The path has a comma or quote that Explorer can't take.");
    const [command, args] =
      platform === "windows" ? ["explorer", [`/select,${x.path.replace(/\//g, "\\")}`]]
      : platform === "macos" ? ["open", ["-R", x.path]]
      : ["xdg-open", [x.path.replace(/\/[^/]*$/, "") || "/"]];
    cx.spawn(async () => {
      // Explorer exits 1 even when it showed the file: only not starting counts.
      await exec(command, args).catch((e) => this.fail("Couldn't show the file", String(e?.message ?? e)));
    });
  }

  askDelete(x) {
    const bin = this.space?.on ? `the Recycle Bin or Trash on ${this.space.on}` : window()?.platform === "windows" ? "the Recycle Bin" : "the Trash";
    openOverlay({
      mod: "confirm",
      kind: "dialog",
      width: 460,
      height: 210,
      props: {
        title: "Delete session?",
        detail: `“${this.title(x)}”. Remove from Hyper-0x hides it here; the agent keeps it. Delete completely moves its files to ${bin}.`,
        buttons: [
          { label: "Remove from Hyper-0x", command: { name: "sessions.hide" }, primary: true },
          { label: "Delete completely", command: { name: "sessions.trash" } },
        ],
      },
    });
  }

  trash(x, cx) {
    const on = this.space?.on ?? null;
    cx.spawn(async (cx) => {
      const r = await ask(on, "trash", [x.agent, x.id]);
      if (r.error?.kind === "unsupported")
        notify({ title: "This session can only be removed from Hyper-0x", body: `${this.program(x)?.name ?? x.agent} keeps it where Hyper-0x can't delete it. Use Remove from Hyper-0x to hide it.`, level: "warning" });
      else if (r.error && r.error.kind !== "not_found") this.fail("Couldn't delete the session", r.error.message);
      // Gone: its HyperOx-side state goes too.
      else this.setMark(x, null);
      this.refresh(cx);
    });
  }

  // The shown space's kept agent panes whose agent no longer runs (a reboot
  // left a shell, or it ended) and where nothing else runs now.
  stale() {
    const s = spaces().find((x) => x.active);
    const tabs = new Set((s?.tabs ?? []).map((t) => t.id));
    const ts = terminals();
    return panes().flatMap((p) => {
      const t = tabs.has(p.tab) && p.terminal ? ts.find((x) => x.address === p.terminal) : null;
      const agent = t?.labels?.["h0x.agent"];
      if (!agent || t.asleep || (t.state === "live" && (t.program?.agent || !atShell(t)))) return [];
      const own = t.labels["h0x.session"];
      return [{ pane: p.pane, tab: p.tab, terminal: p.terminal, agent, session: own?.startsWith(`${agent}:`) ? own.slice(agent.length + 1) : null, cwd: p.cwd, argv: this.program({ agent })?.run ?? t.argv }];
    });
  }

  // Each stale pane gives way to its agent resumed in its place, once that is there.
  resumeAll(cx) {
    const s = spaces().find((x) => x.active);
    const items = this.stale();
    if (!s || !items.length) return;
    const on = s.machine ?? null;
    cx.spawn(async (cx) => {
      await assign(on, s.folder || (on ? "" : home()), items);
      const started = new Set(held());
      const lost = [];
      for (const item of items) {
        const argv = await launch(on, item, item.argv, started, lost);
        if (!argv) continue;
        const seen = new Set(panes().map((p) => p.pane));
        run("pane.split", { direction: "right", pane: item.pane, argv });
        // The command applies after run() returns.
        const up = () => panes().some((p) => p.tab === item.tab && !seen.has(p.pane));
        for (let i = 0; i < 200 && !up(); i++) await cx.sleep(50);
        if (!up()) return this.fail("Couldn't resume all agents", "One did not start. Its pane is still there: try again.");
        const now = terminals().find((x) => x.address === item.terminal);
        if (now?.state !== "live" || atShell(now)) run("pane.close", { pane: item.pane });
      }
      if (lost.length) notify({ title: "Not every conversation came back", body: `Started without an earlier one: ${lost.map((agent) => this.program({ agent })?.name ?? agent).join(", ")}.`, level: "warning" });
      cx.notify();
    });
  }

  // "Resume all agents", offered while some agent pane of the shown space has stopped.
  resumeView(t) {
    return v_flex().px(6).pb(6).gap(1).flex_none()
      .child(h_flex().id("sessions-resume-all").px(8).h(24).flex_none().items_center().rounded(6).text_size(12).text_color(t.muted)
        .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click((_e, cx) => this.resumeAll(cx)).child("Resume all agents"));
  }

  // Text size and color come from the list; `programs` by key, made once per list.
  row(x, i, t, now, programs) {
    const p = programs.get(x.agent);
    const title = x.mine.name || x.title || `${p?.name ?? x.agent} session`;
    const icon = p?.icon ? (p.tint ? svg(p.icon).size(14).flex_none().text_color(t.muted) : image(p.icon).size(14).flex_none()) : div().size(14).flex_none();
    const name = this.renaming === x.mark
      ? div().flex_1().min_w(0)
          .on_key_down((e, cx) => {
            if (e.key !== "escape") return;
            this.renaming = null;
            cx.stop_propagation();
            cx.notify();
          })
          .child(Input.new(this.input).h(24).px(6).rounded(6).border_1().border_color(t.accent).bg(t.background).text_size(12.5))
      : div().flex_1().min_w(0).truncate().child(title);
    const menu = (_e, cx) => { cx.stop_propagation(); this.menu(x); };
    let el = h_flex().id(`session-${i}`).h(30).px(8).gap(8).items_center().rounded(7).hover(this.hovers.row).on_mouse_down("right", menu).child(icon).child(name);
    if (x.mine.pinned) el = el.child(svg("mods/workspace-chrome/pin.svg").size(12).flex_none().text_color(t.dim));
    return el.child(div().flex_none().text_size(11).text_color(t.dim).child(ago(x.last_used, now)))
      .child(div().id(`session-more-${i}`).flex_none().px(4).rounded(4).text_color(t.dim).hover(this.hovers.more).on_click(menu).child("⋯"));
  }

  // Pinned rows and the newest `limit` others (a frame has a time budget);
  // "Show N more" raises it.
  listView(rows, t) {
    const now = Date.now();
    const programs = new Map(this.programs.map((p) => [p.key, p]));
    this.hovers = { row: (s) => s.bg(t.hover), more: (s) => s.bg(t.raised).text_color(t.foreground) };
    const limit = this.limit ?? LIMIT;
    let others = 0;
    const shown = rows.filter((x) => x.mine.pinned || others++ < limit);
    const left = rows.length - shown.length;
    return v_flex().gap(1).text_size(12.8).text_color(t.foreground)
      .children(shown.map((x, i) => this.row(x, i, t, now, programs)))
      .when(left > 0, (el) => el.child(h_flex().id("sessions-show-more").h(28).px(8).items_center().rounded(7).text_size(12).text_color(t.muted)
        .hover(this.hovers.row).on_click((_e, cx) => { this.limit = limit + LIMIT; cx.notify(); }).child(`Show ${left} more`)));
  }

  render() {
    const t = theme();
    const rows = this.rows();
    // The spaces list's count, written only when it changes.
    if (this.state === "ready" && this.key) {
      const counts = plain(shared("sessions.count"));
      if (own(counts, this.key) !== rows.length) setShared("sessions.count", put({ ...counts }, this.key, rows.length));
    }
    const note = (text) => div().px(12).py(10).text_size(12.5).text_color(t.dim).child(text);
    const body =
      this.state === "old" ? note("Update h0x-core to see sessions")
      : this.state === "error" ? note(this.error || "Couldn't list sessions")
      : this.state === "loading" ? note("Loading…")
      : !rows.length ? note("No agent sessions in this folder yet")
      : this.listView(rows, t);
    return v_flex().id("sessions").size_full().min_h(0).bg(t.chrome)
      .child(h_flex().h(34).flex_none().px(12).items_center().text_size(11.5).text_color(t.dim).child(div().flex_1().child("Sessions"))
        .when(this.state === "ready" && rows.length > 0, (el) => el.child(String(rows.length))))
      .when(this.stale().length > 0, (el) => el.child(this.resumeView(t)))
      .child(v_flex().id("sessions-list").flex_1().min_h(0).px(6).pb(10).overflow_y_scrollbar().child(body));
  }
}
