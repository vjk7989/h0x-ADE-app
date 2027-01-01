import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, Scrollbar, v_virtual_list } from "gpui-base";
import { spaces, panes, focused, exec, readTextFile, watchFolder, theme, settings, windowVisible, layout } from "h0x";
import { FILE, reader, write, branchName, deleteBranch, readHead, readBranches, readLog, readCommit, ago, problem, whyNoStart } from "./git.js";

// Whether the layout shows this panel (as the sessions panel asks): no hidden
// node on the way, and the selected child of each stack. Not in the layout: shown.
const placed = (n) => n?.content?.mod === "changes" || (n?.children ?? []).some(placed);
function shown(root) {
  const walk = (n) => {
    if (!n || n.hidden) return false;
    if (n.content?.mod === "changes") return true;
    const children = (n.children ?? []).filter((c) => !c.hidden);
    if (n.type === "stack") return walk(children.find((c) => c.id === n.active) ?? children[0]);
    return children.some(walk);
  };
  return !placed(root) || walk(root);
}

function location() {
  const space = spaces().find((s) => s.active), f = focused();
  const pane = f?.pane ? panes().find(p => p.pane === f.pane) : null;
  const on = f?.pane === null ? (f.terminal?.includes("/") ? f.terminal.split("/")[0] : null) : space?.machine ?? null;
  return { cwd: pane?.cwd || f?.cwd || space?.folder, on };
}
const key = () => JSON.stringify(location());
// A load cut off at the runtime's time limit never clears its mark; after this long it is loaded over.
const STUCK_MS = 120000;
const countLines = (text) => text ? text.split("\n").length - Number(text.endsWith("\n")) : 0;
const wideGlyph = /[\p{Ideographic}\p{Emoji_Presentation}\p{Extended_Pictographic}\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\ufe10-\ufe19\ufe30-\ufe6f\uff01-\uff60\uffe0-\uffe6]/gu;

// Keep room for spacing marks and give wide glyphs at least two columns.
function displayColumns(text) {
  let columns = text.length;
  for (const glyph of text.match(wideGlyph) ?? []) {
    if (glyph.length === 1) columns++;
  }
  return columns;
}

// The diff was laid out for 11px text: 20px rows, 7px characters.
const rowHeight = size => Math.ceil(size * 1.8), charWidth = size => size * 0.64;

// Text draws a tab as nothing: pad each to the next 4-column stop.
const untab = (text) => text.replace(/[^\t]*\t/g, (s) => s.slice(0, -1).padEnd((s.length - 1) - (s.length - 1) % 4 + 4));

// Numbers each diff line once, so a frame only draws the rows on screen.
function diffRows(lines) {
  let old = 0, next = 0;
  return lines.map((line) => {
    const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(line);
    if (match) { old = +match[1]; next = +match[2]; return { kind: "@", text: line }; }
    const kind = line[0];
    if (kind === FILE) return { kind: "f", text: line.slice(1) };
    if (kind === "-") return { kind, number: old++, text: untab(line.slice(1)) || " " };
    if (kind === "+") return { kind, number: next++, text: untab(line.slice(1)) || " " };
    if (kind === " ") { old++; return { kind, number: next++, text: untab(line.slice(1)) || " " }; }
    return { kind: "", text: line };
  });
}

export default class Changes extends View {
  init(_props, cx) {
    this.files = []; this.rows = []; this.longest = 0; this.gutterChars = 4; this.message = ""; this.handle = cx.focus_handle();
    this.input = InputState.new({ placeholder: "Commit message" });
    this.input.on("change", (_e, cx) => {
      const hadMessage = Boolean(this.message.trim());
      this.message = this.input.value();
      if (hadMessage !== Boolean(this.message.trim())) cx.notify();
    });
    this.input.on("submit", (_e, cx) => this.commit(cx));
    this.input.on("focus", (_e, cx) => { this.typing = true; cx.notify(); });
    this.input.on("blur", (_e, cx) => { this.typing = false; cx.notify(); });
    this.filter = InputState.new({ placeholder: "Find a branch" });
    this.filter.on("change", (_e, cx) => cx.notify());
    this.name = InputState.new({ placeholder: "Branch name" });
    this.name.on("submit", (_e, cx) => this.saveName(cx));
    this.tab = "changes";
    this.refresh(cx);
    cx.timer.every(1000, (cx) => this.tick(cx));
  }

  // Every 10 s while shown. Hidden (another panel tab, a closed panel) or the window in the
  // background: no git until shown or back, then at once.
  tick(cx) {
    this.ticks = ((this.ticks ?? 0) + 1) % 10;
    if (!shown(layout()) || !windowVisible()) this.missed = true;
    else if (!this.ticks || this.missed) {
      this.missed = false;
      this.refresh(cx);
    }
  }

  watch(root, cx) {
    if (this.on || this.watched === root) return;
    this.watched = root;
    this.holder ??= `changes:${Math.random()}`;
    // The wait this panel leaves ends with an error, which is not this one's.
    const loop = this.loop = {};
    cx.spawn(async (cx) => {
      try {
        while (this.watched === root) {
          await watchFolder(root, this.holder);
          if (this.watched !== root) return;
          // Changed while a list is being read: that one may miss it.
          if (this.loading) this.again = true;
          else this.refresh(cx);
        }
      } catch { if (this.loop === loop) this.watched = null; }
    });
  }

  // One visit to a folder: results from an earlier visit to the same folder are stale too.
  current(context) {
    return this.context === context && key() === context.key;
  }

  refresh(cx) {
    const { cwd, on } = location(), next = key();
    if (next !== this.context?.key) {
      this.context = { key: next }; this.root = null; this.files = []; this.open = null;
      this.setLines([]); this.message = ""; this.input.set_value(""); this.error = null; this.note = null; this.watched = null; this.closed = false; this.limited = false;
      this.loading = false;
      this.head = null; this.problem = null; this.menu = false; this.naming = null; this.picked = null; this.confirm = null;
      this.branches = null; this.branchError = null; this.history = null; this.historyError = null; this.openCommit = null; this.count = 50;
    }
    // A load left behind in another folder (a slow git, a read that never ends) must not hold this one.
    if (!cwd || this.busy || (this.loading && Date.now() - this.loading.at < STUCK_MS)) return;
    const context = this.context, mark = this.loading = { at: Date.now() };
    // False once another folder or a later load took over.
    const latest = () => this.current(context) && this.loading === mark;
    cx.spawn(async (cx) => {
      try {
        let top;
        try { top = await exec("git", ["rev-parse", "--show-toplevel"], { cwd, on, readOnly: true }); }
        catch (e) {
          if (this.root) throw e;
          top = { code: 127, stdout: "", stderr: String(e.message ?? e) };
        }
        if (!latest()) return;
        if (top.code !== 0) {
          const found = problem(top, cwd);
          if (found.kind === "none") found.why = await whyNoStart(cwd, on);
          if (!latest()) return;
          this.root = null; this.head = null; this.files = []; this.setLines([]); this.open = null; this.menu = false; this.history = null; this.openCommit = null;
          this.problem = found; this.error = found.error; return;
        }
        // readOnly also writes nothing under .git: the folder watch would see it, and every refresh would start the next one.
        const root = top.stdout.trim(), git = (args) => exec("git", args, { cwd: root, on, readOnly: true });
        const status = await git(["status", "--porcelain=v1", "-z", "--no-renames", "--untracked-files=all"]);
        if (status.code !== 0) throw new Error(status.stderr);
        const head = await git(["rev-parse", "--verify", "HEAD"]);
        const stats = {};
        const results = head.code === 0 ? [await git(["diff", "--no-ext-diff", "--no-textconv", "HEAD", "--numstat", "-z", "--no-renames"])] : [await git(["diff", "--no-ext-diff", "--no-textconv", "--cached", "--numstat", "-z", "--no-renames"]), await git(["diff", "--no-ext-diff", "--no-textconv", "--numstat", "-z", "--no-renames"])];
        for (const result of results) {
          if (result.code !== 0) throw new Error(result.stderr);
          for (const entry of result.stdout.split("\0")) {
            const [a, d, ...parts] = entry.split("\t");
            if (!parts.length) continue;
            const path = parts.join("\t"), old = stats[path] ?? { add: 0, del: 0 };
            stats[path] = { add: old.add + (Number(a) || 0), del: old.del + (Number(d) || 0), binary: a === "-" };
          }
        }
        const files = [];
        const entries = status.stdout.split("\0").filter(Boolean);
        for (const entry of entries.slice(0, 1000)) {
          const xy = entry.slice(0, 2), path = entry.slice(3), fresh = xy === "??";
          const conflict = xy.includes("U") || xy === "AA" || xy === "DD";
          const s = conflict ? "U" : xy.includes("D") ? "D" : fresh || xy.includes("A") ? "A" : "M";
          const stat = stats[path] ?? { add: 0, del: 0 };
          files.push({ path, status: s, fresh, ...stat });
        }
        const at = await readHead(git);
        if (!latest()) return;
        this.root = root; this.on = on; this.head = at; this.problem = null; this.hasHead = head.code === 0; this.files = files; this.limited = entries.length > 1000; this.error = null;
        this.watch(root, cx);
        if (this.menu) await this.loadBranches(context);
        if (this.tab === "history") { await this.loadHistory(context); return; }
        if (this.open && !files.some((f) => f.path === this.open)) { this.open = null; this.setLines([]); }
        // The first file's diff shows until you pick another.
        if (!this.open && !this.closed && files.length) this.open = files[0].path;
        if (this.open) {
          try { await this.load(this.open, context); }
          catch { if (this.current(context)) this.setLines(["Cannot preview this diff (too large or unreadable)"]); }
        }
      } catch (e) { if (latest()) this.error = String(e); }
      finally {
        if (this.loading === mark) {
          this.loading = false;
          if (this.again) { this.again = false; this.refresh(cx); }
        }
        cx.notify();
      }
    });
  }

  async load(path, context) {
    const file = this.files.find((f) => f.path === path), root = this.root, on = this.on;
    if (!file) return;
    let lines;
    if (file.fresh || (!this.hasHead && file.status === "A")) {
      const text = await readTextFile(`${root}/${path}`, { on }).catch(() => null);
      if (text === null) lines = ["Cannot preview this file (binary, too large, or unreadable)"];
      else if (text.includes("\0")) lines = ["Binary file · no text diff"];
      else {
        file.add = countLines(text);
        lines = [`@@ -0,0 +1,${file.add} @@`, ...text.slice(0, 400000).replace(/\n$/, "").split("\n").slice(0, 1500).map(l => `+${l}`)];
      }
    } else {
      const r = await exec("git", ["diff", ...(this.hasHead ? ["HEAD"] : []), "--no-ext-diff", "--no-textconv", "--no-color", "--", path], { cwd: root, on, readOnly: true });
      if (r.code !== 0) throw new Error(r.stderr);
      const all = r.stdout.replace(/\n$/, "").split("\n"), first = all.findIndex((l) => l.startsWith("@@"));
      lines = first < 0 ? [file.binary ? "Binary file changed" : "No text diff available"] : all.slice(first);
    }
    if (this.current(context) && this.tab !== "history" && this.open === path) this.setDiff(lines);
  }

  setDiff(lines) {
    const shown = lines.slice(0, 1500).map(line => line.length > 4000 ? line.slice(0, 4000) + "… (line truncated)" : line);
    if (lines.length > 1500) shown.push("… (only the first 1,500 lines are shown)");
    this.setLines(shown);
  }

  async loadBranches(context) {
    try {
      const found = await readBranches(reader(this.root, this.on));
      if (this.current(context)) { this.branches = found; this.branchError = null; }
    } catch (e) { if (this.current(context)) this.branchError = String(e.message ?? e); }
  }

  async loadHistory(context) {
    const count = this.count;
    try {
      const found = this.hasHead ? await readLog(reader(this.root, this.on), count) : { commits: [], more: false };
      if (!this.current(context) || this.tab !== "history" || count !== this.count) return;
      this.history = found; this.historyError = null;
      // Another branch: the open commit may be gone from the list.
      if (this.openCommit && !found.commits.some((c) => c.id === this.openCommit)) { this.openCommit = null; this.setLines([]); }
    } catch (e) { if (this.current(context)) this.historyError = String(e.message ?? e); }
  }

  // Loads again now, or right after the load that is running.
  reload(cx) {
    if (this.loading) this.again = true;
    else this.refresh(cx);
  }

  showTab(tab, cx) {
    this.menu = false; this.note = null;
    if (this.tab !== tab) {
      this.tab = tab; this.openCommit = null; this.setLines([]);
      this.reload(cx);
    }
    cx.notify();
  }

  showMore(cx) {
    const context = this.context;
    this.count += 50;
    cx.spawn(async (cx) => { await this.loadHistory(context); cx.notify(); });
  }

  pickCommit(id, cx) {
    this.openCommit = this.openCommit === id ? null : id; this.setLines([]); this.note = null;
    const context = this.context, root = this.root, on = this.on;
    const wanted = () => this.current(context) && this.tab === "history" && this.openCommit === id;
    if (this.openCommit) cx.spawn(async (cx) => {
      try {
        const lines = await readCommit(reader(root, on), id);
        if (wanted()) this.setDiff(lines);
      } catch (e) { if (wanted()) this.note = `Cannot preview this commit (too large or unreadable): ${e.message ?? e}`; }
      cx.notify();
    });
    cx.notify();
  }

  toggleMenu(cx) {
    this.menu = !this.menu; this.naming = null; this.picked = null; this.confirm = null; this.note = null;
    const context = this.context;
    if (this.menu) {
      this.filter.set_value("");
      cx.spawn(async (cx) => { await this.loadBranches(context); cx.notify(); });
    }
    cx.notify();
  }

  // One write at a time; `close` leaves the branch list when it worked.
  run(work, close, cx) {
    const context = this.context;
    if (this.busy || context?.key !== key()) return;
    this.busy = "git"; this.note = null; this.confirm = null;
    cx.spawn(async (cx) => {
      try {
        await work();
        if (this.current(context)) { this.naming = null; this.picked = null; if (close) this.menu = false; }
      } catch (e) { if (this.current(context)) this.note = String(e.message ?? e); }
      finally { this.busy = false; this.reload(cx); cx.notify(); }
    });
    cx.notify();
  }

  // A leading "-" would be read as an option.
  refused(name, cx) {
    if (!name?.startsWith("-")) return false;
    this.note = `"${name}" starts with "-", so it is not used here. Rename it in a terminal.`;
    cx.notify();
    return true;
  }

  switchTo(branch, cx) {
    const root = this.root, on = this.on, name = branch.name;
    if (!branch.remote && name === this.head?.branch) { this.menu = false; cx.notify(); return; }
    // The closing `--` keeps the name from being read as a path.
    if (this.refused(name, cx)) return;
    this.run(() => write(root, on, ["checkout", ...(branch.remote ? ["--track"] : []), name, "--"], "Could not switch"), true, cx);
  }

  askName(from, cx) {
    this.naming = { from }; this.confirm = null; this.note = null;
    this.name.set_value(from ?? "");
    this.name.focus();
    cx.notify();
  }

  saveName(cx) {
    const root = this.root, on = this.on, from = this.naming?.from, name = this.name.value().trim();
    if (!this.naming || !name || this.refused(from, cx)) return;
    this.run(async () => {
      await branchName(root, on, name);
      if (from) await write(root, on, ["branch", "-m", "--", from, name], "Could not rename");
      else await write(root, on, ["checkout", "-b", name, "--"], "Could not make the branch");
    }, !from, cx);
  }

  merge(name, cx) {
    const root = this.root, on = this.on;
    if (this.refused(name, cx)) return;
    this.run(() => write(root, on, ["merge", "--no-edit", name], "Could not merge"), true, cx);
  }

  remove(name, cx) {
    const root = this.root, on = this.on;
    if (this.confirm !== name) { this.confirm = name; this.note = null; cx.notify(); return; }
    this.run(() => deleteBranch(root, on, name), false, cx);
  }

  start(cx) {
    if (this.problem?.kind !== "none" || this.problem.why) return;
    const { cwd, on } = location();
    this.run(() => write(cwd, on, ["init"], "Could not start version control"), false, cx);
  }

  setLines(lines) {
    this.rows = diffRows(lines);
    this.longest = Math.max(0, ...this.rows.map(row => displayColumns(row.text)));
    this.gutterChars = Math.max(4, String(Math.max(0, ...this.rows.map(row => row.number ?? 0))).length);
  }

  pick(path, cx) {
    this.open = this.open === path ? null : path; this.setLines([]); this.note = null;
    this.closed = !this.open;
    const context = this.context;
    if (this.open) cx.spawn(async (cx) => {
      try { await this.load(path, context); }
      catch (e) { if (this.current(context) && this.open === path) this.note = `Cannot preview this diff (too large or unreadable): ${e}`; }
      cx.notify();
    });
    cx.notify();
  }

  commit(cx) {
    if (!this.message.trim() || !this.root || this.busy || this.loading || this.context?.key !== key()) return;
    const root = this.root, on = this.on, context = this.context, message = this.message.trim();
    this.busy = "commit"; this.note = null;
    cx.spawn(async (cx) => {
      try {
        for (const args of [["add", "-A"], ["commit", "-m", message]]) await write(root, on, args, "Commit failed");
        if (this.current(context)) { this.message = ""; this.input.set_value(""); }
      } catch (e) { if (this.current(context)) this.note = String(e.message ?? e); }
      finally { this.busy = false; this.reload(cx); cx.notify(); }
    });
    cx.notify();
  }

  gutter(size) { return Math.ceil(this.gutterChars * charWidth(size)) + 2; }

  diffRow({ kind, number, text }, t, size) {
    const height = rowHeight(size);
    if (kind === "f") return div().w_full().px(12).h(height).flex_none().truncate().bg(t.raised).font_semibold().child(text);
    if (kind === "@") return div().w_full().px(12).h(height).flex_none().truncate().bg(t.raised).text_color(t.dim).child(text);
    return h_flex().w_full().h(height).flex_none().gap(10).when(kind === "+", (e) => e.bg(t.ansi2 + "18")).when(kind === "-", (e) => e.bg(t.ansi1 + "18"))
      .child(div().w(this.gutter(size)).flex_none().text_right().text_color(t.dim).child(number === undefined ? "" : String(number)))
      .child(div().flex_1().min_w(0).truncate().child(text));
  }

  button(id, label, t, press, on = true) {
    return div().id(id).h(24).px(8).flex_none().flex().items_center().rounded(6).border_1().border_color(t.border).text_size(11).text_color(on ? t.foreground : t.dim)
      .when(on, (e) => e.cursor_pointer().hover((s) => s.bg(t.hover))).on_click((_e, cx) => { if (on) press(cx); }).child(label);
  }

  header(t, add, del) {
    const tab = (id, label) => div().id(`tab-${id}`).h(26).px(8).flex_none().flex().items_center().rounded(7).text_size(12).cursor_pointer()
      .when(this.tab === id && !this.menu, (e) => e.bg(t.selected)).when(this.tab !== id, (e) => e.text_color(t.muted)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.showTab(id, cx)).child(label);
    const head = h_flex().h(42).flex_none().px(8).gap(4).items_center().border_b(1).border_color(t.border);
    if (!this.root) head.child(div().px(6).font_semibold().child("Changes")).child(div().flex_1());
    else head.child(h_flex().flex_1().min_w(0).child(h_flex().id("branch-button").h(26).min_w(0).px(6).gap(6).items_center().rounded(7).cursor_pointer()
        .when(Boolean(this.menu), (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.toggleMenu(cx))
        .child(svg("mods/workspace-chrome/git-branch.svg").size(13).flex_none().text_color(t.dim))
        .child(div().min_w(0).truncate().font_semibold().child(this.head?.label ?? ""))
        .when(this.head?.branch === null, (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child("not on a branch")))))
      .child(tab("changes", `Changes ${this.files.length}`)).child(tab("history", "History"));
    return head.child(div().flex_none().text_size(11).text_color(t.ansi2).child(`+${add}`)).child(div().flex_none().text_size(11).text_color(t.ansi1).child(`−${del}`));
  }

  problemView(t) {
    const { kind, text, why, fix } = this.problem;
    return v_flex().id("changes-problem").flex_1().min_h(0).overflow_y_scroll().p(14).gap(10).items_start()
      .child(div().w_full().child(text))
      .when(Boolean(fix), (e) => e.child(div().w_full().text_size(11).text_color(t.muted).child(fix)))
      .when(Boolean(why), (e) => e.child(div().w_full().text_color(t.muted).child(why)))
      .when(kind === "none" && !why, (e) => e.child(div().id("start-version-control").h(32).px(14).flex().items_center().rounded(8).bg(t.solid).text_color(t.solid_foreground).text_size(12).cursor_pointer()
        .on_click((_e, cx) => this.start(cx)).child(this.busy ? "Starting…" : "Start version control")));
  }

  field(id, state, t) {
    return div().id(id).flex_1().min_w(0).h(28).px(8).flex().items_center().rounded(7).border_1().border_color(t.border).cursor_text()
      .on_mouse_down("left", (_e, cx) => cx.stop_propagation()).child(Input.new(state).h_full().text_size(12).text_color(t.foreground));
  }

  branchRow(b, t) {
    const current = !b.remote && b.name === this.head?.branch, picked = this.picked === b.name && !b.remote;
    const row = h_flex().h(28).flex_none().gap(4).items_center().rounded(7).when(current, (e) => e.bg(t.selected))
      .child(h_flex().id(`branch-${b.name}`).flex_1().min_w(0).h(28).px(8).gap(8).items_center().rounded(7).cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.switchTo(b, cx))
        .child(div().w(10).flex_none().text_color(t.ansi2).child(current ? "✓" : ""))
        .child(div().flex_1().min_w(0).truncate().child(b.name))
        .when(Boolean(b.track), (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child(b.track)))
        .when(Boolean(b.worktree) && !current, (e) => e.child(div().flex_none().text_size(10).text_color(t.dim).child("in another work copy"))));
    if (!b.remote) row.child(div().id(`branch-more-${b.name}`).w(24).h(24).flex_none().flex().items_center().justify_center().rounded(6).cursor_pointer().hover((s) => s.bg(t.hover))
      .on_click((_e, cx) => { this.picked = picked ? null : b.name; this.confirm = null; cx.notify(); }).child("⋯"));
    const into = this.head?.branch ?? this.head?.label;
    return v_flex().flex_none().child(row).when(picked, (e) => e.child(h_flex().flex_wrap().pl(26).py(4).gap(6)
      .child(this.button("branch-rename", "Rename", t, (cx) => this.askName(b.name, cx), !this.busy))
      .when(!current, (a) => a.child(this.button("branch-merge", `Merge into ${into}`, t, (cx) => this.merge(b.name, cx), !this.busy))
        .child(this.button("branch-delete", this.confirm === b.name ? "Press again to delete" : "Delete", t, (cx) => this.remove(b.name, cx), !this.busy)))));
  }

  branchView(t) {
    const all = this.branches?.list ?? [], find = all.length > 10 ? this.filter.value().trim().toLowerCase() : "";
    const found = find ? all.filter((b) => b.name.toLowerCase().includes(find)) : all;
    const local = found.filter((b) => !b.remote), remote = found.filter((b) => b.remote);
    const heading = (text) => div().flex_none().px(8).pt(8).pb(2).text_size(10).text_color(t.dim).child(text);
    const note = (text) => div().flex_none().px(8).py(4).text_size(11).text_color(t.dim).child(text);
    return v_flex().id("changes-branches").flex_1().min_h(0).overflow_y_scroll().p(6)
      .child(h_flex().flex_none().gap(6).pb(4).when(all.length > 10, (e) => e.child(this.field("branch-filter", this.filter, t)))
        .when(all.length <= 10, (e) => e.child(div().flex_1()))
        .child(this.button("new-branch", "New branch", t, (cx) => this.askName(null, cx), !this.busy)))
      .when(Boolean(this.naming), (e) => e.child(v_flex().flex_none().pb(4).gap(4)
        .child(note(this.naming.from ? `New name for ${this.naming.from}` : "Name of the new branch, starting from the current commit"))
        .child(h_flex().gap(6).child(this.field("branch-name", this.name, t))
          .child(this.button("branch-save", this.naming.from ? "Rename" : "Create", t, (cx) => this.saveName(cx), !this.busy)))))
      .when(Boolean(this.branchError), (e) => e.child(div().flex_none().px(8).text_size(11).text_color(t.ansi1).child(`Cannot list the branches: ${this.branchError}`)))
      .when(!this.branches && !this.branchError, (e) => e.child(note("Loading branches…")))
      .when(local.length > 0, (e) => e.child(heading("Branches")).children(local.map((b) => this.branchRow(b, t))))
      .when(remote.length > 0, (e) => e.child(heading("Remote branches")).children(remote.map((b) => this.branchRow(b, t))))
      .when(Boolean(find) && !found.length, (e) => e.child(note("No branch has that name")))
      .when(Boolean(this.branches?.cut), (e) => e.child(note("Showing the first 300 branches")));
  }

  historyList(t) {
    const commits = this.history?.commits ?? [], now = Date.now();
    const text = this.historyError ? `Cannot read the history: ${this.historyError}` : !this.history ? "Loading history…" : !commits.length ? "No commits yet" : null;
    return div().flex_1().min_h(44).max_h(commits.length * 44 + 52).relative().border_b(1).border_color(t.border)
      .child(v_flex().id("changes-history").absolute().inset_0().overflow_y_scroll().p(6)
        .when(Boolean(text), (e) => e.child(div().p(8).text_color(this.historyError ? t.ansi1 : t.dim).child(text)))
        .children(commits.map((c) => v_flex().id(`commit-${c.id}`).h(44).flex_none().px(8).justify_center().rounded(7).cursor_pointer().when(this.openCommit === c.id, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.pickCommit(c.id, cx))
          .child(h_flex().min_w(0).gap(4).child(div().flex_1().min_w(0).truncate().child(c.subject))
            .children(c.refs.slice(0, 3).map((ref) => div().max_w(90).flex_none().truncate().px(4).rounded(4).border_1().border_color(t.border).text_size(10).text_color(t.muted).child(ref))))
          .child(div().truncate().text_size(11).text_color(t.dim).child(`${c.author} · ${ago(c.time, now)}`))))
        .when(Boolean(this.history?.more), (e) => e.child(h_flex().flex_none().p(6).justify_center().child(this.button("history-more", "Show more", t, (cx) => this.showMore(cx))))))
      .child(Scrollbar.vertical("changes-history").absolute().inset_0());
  }

  fileList(t) {
    // overflow_y_scrollbar() wraps the list, so its flex sizing never reached the panel's layout.
    return div().flex_1().min_h(44).max_h(this.files.length * 28 + 12).relative().border_b(1).border_color(t.border)
      .child(v_flex().id("changes-list").absolute().inset_0().overflow_y_scroll().p(6).children(this.files.map((f) => {
        const parts = f.path.split("/"), name = parts.pop();
        return h_flex().id(`change-${f.path}`).h(28).flex_none().px(8).gap(8).items_center().rounded(7).cursor_pointer().when(this.open === f.path, (e) => e.bg(t.selected)).hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.pick(f.path, cx))
          .child(div().w(14).text_size(11).text_color(f.status === "A" ? t.ansi2 : f.status === "D" ? t.ansi1 : f.status === "U" ? t.ansi1 : t.blocked).child(f.status))
          .child(h_flex().flex_1().min_w(0).child(div().text_color(t.dim).truncate().child(parts.length ? parts.join("/") + "/" : "")).child(div().max_w(260).min_w(0).truncate().child(name)))
          .when(f.add > 0, (e) => e.child(div().text_size(11).text_color(t.ansi2).child(`+${f.add}`))).when(f.del > 0, (e) => e.child(div().text_size(11).text_color(t.ansi1).child(`−${f.del}`)));
      })).when(!this.files.length, (e) => e.child(div().p(8).text_color(t.dim).child(this.error || (this.loading ? "Loading changes…" : this.root ? "No uncommitted changes" : "No folder")))))
      .child(Scrollbar.vertical("changes-list").absolute().inset_0());
  }

  diffView(t, size, hint) {
    return div().flex_1().min_h(0).relative().font_family(settings().font_family ?? "JetBrains Mono").text_size(size)
      .child(div().id("changes-diff-x").size_full().overflow_x_scrollbar()
        .child(div().w_full().min_w(Math.max(300, this.longest * charWidth(size) + this.gutter(size) + 20)).h_full().child(v_virtual_list("changes-diff", this.rows.length, rowHeight(size), (i) => String(i),
          (range) => this.rows.slice(range.start, range.end).map((row) => this.diffRow(row, t, size))).size_full())))
      .child(Scrollbar.vertical("changes-diff").viewport_from_layout().absolute().inset_0())
      .when(Boolean(hint), (e) => e.child(div().absolute().top(6).px(12).text_size(11).text_color(t.dim).child(hint)));
  }

  render(cx) {
    // The reset sets the message field, which drawing may not.
    if (key() !== this.context?.key) cx.timer.after(0, (cx) => { this.refresh(cx); cx.notify(); });
    const t = theme(), size = settings().font_size, add = this.files.reduce((n, f) => n + f.add, 0), del = this.files.reduce((n, f) => n + f.del, 0);
    const enabled = Boolean(this.message.trim() && this.root && !this.busy && !this.loading);
    const view = v_flex().id("changes").size_full().min_h(0).rounded(10).overflow_hidden().bg(t.background).border_1().border_color(t.border).text_color(t.foreground).text_size(13).track_focus(this.handle)
      .on_key_down((e, cx) => {
        if (e.key !== "escape") return;
        if (this.menu) { this.menu = false; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
        else if (this.typing) { this.typing = false; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
      })
      .child(this.header(t, add, del))
      .when(Boolean(this.error) && this.files.length > 0, (el) => el.child(div().id("changes-stale").px(12).py(4).flex_none().truncate().text_size(11).text_color(t.ansi1).child(`This list may be old: ${this.error}`)));
    const history = this.tab === "history";
    if (this.problem) view.child(this.problemView(t));
    else if (this.menu) view.child(this.branchView(t));
    else if (history) view.child(this.historyList(t)).child(this.diffView(t, size, !this.openCommit && this.history?.commits.length ? "Select a commit to view its changes" : null));
    else view.child(this.fileList(t))
      .when(this.limited, el => el.child(div().px(12).py(4).text_size(11).text_color(t.dim).child("Showing the first 1,000 changed files")))
      .child(this.diffView(t, size, !this.open && this.files.length > 0 ? "Select a file to view its changes" : null));
    view.when(Boolean(this.note), (e) => e.child(div().id("changes-note").max_h(120).flex_none().overflow_y_scroll().px(10).py(6).text_size(11).text_color(t.ansi1).child(this.note)));
    if (this.problem || this.menu || history) return view;
    return view.child(h_flex().flex_none().p(10).gap(8).border_t(1).border_color(t.border)
        .child(div().id("commit-message").flex_1().min_w(0).h(32).px(10).flex().items_center().rounded(8).border_1().border_color(this.typing ? t.accent : t.border).cursor_text().on_mouse_down("left", (_e, cx) => cx.stop_propagation()).child(Input.new(this.input).h_full().text_size(12).text_color(t.foreground)))
        .child(div().id("commit").h(32).px(14).flex().items_center().rounded(8).bg(enabled ? t.solid : t.raised).text_color(enabled ? t.solid_foreground : t.dim).text_size(12).when(enabled, (e) => e.cursor_pointer()).on_click((_e, cx) => this.commit(cx)).child(this.busy === "commit" ? "Committing…" : "Commit")));
  }
}
