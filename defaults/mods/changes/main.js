import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, Scrollbar, v_virtual_list } from "gpui-base";
import { spaces, panes, focused, exec, readTextFile, watchFolder, theme, settings, windowVisible, layout } from "h0x";
import { FILE, reader, write, network, branchName, deleteBranch, readHead, readBranches, readRemote, readLog, readCommit, linkProblem, literal, markedFile, commitSteps, tooLong, leftBehind, problem, whyNoStart } from "./git.js";
import { header, remoteRow, mergeRow, askBar, identityForm, problemView, branchView, historyList, tickAll, fileList } from "./views.js";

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
    this.link = InputState.new({ placeholder: "https://github.com/you/project.git" });
    this.link.on("submit", (_e, cx) => this.connect(cx));
    this.who = InputState.new({ placeholder: "Your name" });
    this.email = InputState.new({ placeholder: "Your email" });
    this.email.on("submit", (_e, cx) => this.saveIdentity(cx));
    this.unticked = new Set();
    this.writing = {};
    this.late = new Map(); // what failed in a folder left behind, by folder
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
          // Hidden: read once when shown. Changed while a list is being read: that one may miss it.
          if (!shown(layout()) || !windowVisible()) this.missed = true;
          else if (this.loading) this.again = true;
          else this.refresh(cx);
        }
      } catch { if (this.loop === loop) this.watched = null; }
    });
  }

  // One visit to a folder: results from an earlier visit to the same folder are stale too.
  current(context) {
    return this.context === context && key() === context.key;
  }

  // The folder on screen is busy until the returned function is called; another folder is not.
  hold(label) {
    const at = this.context.key;
    this.writing[at] = this.busy = label;
    return () => {
      delete this.writing[at];
      if (this.context?.key === at) this.busy = false;
    };
  }

  refresh(cx) {
    const { cwd, on } = location(), next = key();
    if (next !== this.context?.key) {
      this.context = { key: next }; this.root = null; this.files = []; this.open = null;
      this.setLines([]); this.message = ""; this.input.set_value(""); this.error = null; this.note = this.late.get(next) ?? null; this.late.delete(next); this.watched = null; this.closed = false; this.limited = false;
      this.loading = false; this.busy = this.writing[next] ?? false;
      this.head = null; this.problem = null; this.menu = false; this.naming = null; this.picked = null; this.confirm = null;
      this.branches = null; this.branchError = null; this.history = null; this.historyError = null; this.openCommit = null; this.count = 50;
      this.remote = null; this.merging = false; this.asking = null; this.identity = false; this.linking = false; this.sendFailed = false; this.unticked = new Set();
    }
    // A load left behind in another folder (a slow git, a read that never ends) must not hold this one.
    if (!cwd || (this.busy && this.root) || (this.loading && Date.now() - this.loading.at < STUCK_MS)) return;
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
          this.root = null; this.head = null; this.remote = null; this.merging = false; this.asking = null; this.linking = false; this.identity = false; this.files = []; this.setLines([]); this.open = null; this.menu = false; this.history = null; this.openCommit = null;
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
          files.push({ path, status: s, fresh, staged: !fresh && xy[1] === " ", gone: xy === "AD", ...stat });
        }
        // No branch name is no reason to lose the file list.
        const at = await readHead(git).catch(() => null);
        const merge = await git(["rev-parse", "-q", "--verify", "MERGE_HEAD"]).catch(() => null);
        const remote = await readRemote(git, at?.branch).catch(() => null);
        if (!latest()) return;
        this.root = root; this.on = on; this.head = at; this.problem = null; this.hasHead = head.code === 0; this.files = files; this.limited = entries.length > 1000; this.error = null;
        this.remote = remote; this.merging = merge?.code === 0 && Boolean(merge.stdout.trim());
        // A file stays unticked only while it is listed.
        this.unticked = new Set(files.filter((f) => this.unticked.has(f.path)).map((f) => f.path));
        if (this.asking?.path && !files.some((f) => f.path === this.asking.path)) this.asking = null;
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
      const r = await exec("git", ["diff", ...(this.hasHead ? ["HEAD"] : []), "--no-ext-diff", "--no-textconv", "--no-color", "--", literal(path)], { cwd: root, on, readOnly: true });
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
    this.menu = false; this.note = null; this.asking = null;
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

  // One write at a time; `close` leaves the branch list when it worked. What `work` returns is shown.
  run(work, close, cx, busy = "git") {
    const context = this.context;
    if (this.busy || context?.key !== key()) return;
    const done = this.hold(busy);
    this.note = null; this.confirm = null; this.asking = null;
    cx.spawn(async (cx) => {
      try {
        const said = await work();
        if (this.current(context)) { this.naming = null; this.picked = null; if (close) this.menu = false; if (typeof said === "string") this.note = said; }
      } catch (e) {
        if (this.current(context)) {
          this.note = String(e.message ?? e);
          // Commit and Cancel merge are on the Changes tab.
          if (/CONFLICT|Automatic merge failed/.test(this.note)) {
            this.menu = false;
            if (this.tab !== "changes") { this.tab = "changes"; this.openCommit = null; this.setLines([]); }
          }
        } else this.late.set(context.key, String(e.message ?? e));
        // Back in the same folder already: a folder change shows it otherwise.
        if (!this.current(context) && this.context?.key === context.key) { this.note = this.late.get(context.key); this.late.delete(context.key); }
      } finally { done(); this.reload(cx); cx.notify(); }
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
    // Off a branch, git is told to say how to keep what is left behind.
    const advice = this.head?.branch === null ? ["-c", "advice.detachedHead=true"] : [];
    this.run(async () => leftBehind((await write(root, on, [...advice, "checkout", ...(branch.remote ? ["--track", `refs/remotes/${name}`] : [name]), "--"], "Could not switch")).stderr), true, cx);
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

  // By its full ref: a tag of the same name would win over the short one.
  merge(name, cx, ref = `refs/heads/${name}`) {
    const root = this.root, on = this.on, kind = ref.startsWith("refs/remotes/") ? "remote-tracking branch" : "branch";
    this.run(() => write(root, on, ["merge", "--no-edit", "-m", `Merge ${kind} '${name}'`, ref], "Could not merge"), true, cx);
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

  say(text, cx) { this.note = text; cx.notify(); }

  toggle(path, cx) {
    if (!this.unticked.delete(path)) this.unticked.add(path);
    cx.notify();
  }

  toggleAll(cx) {
    this.unticked = new Set(this.unticked.size ? [] : this.files.map((f) => f.path));
    cx.notify();
  }

  // `who`: the name and email to save for this project first.
  commit(cx, who) {
    if (!this.message.trim() || !this.root || this.busy || this.loading || this.context?.key !== key()) return;
    const root = this.root, on = this.on, context = this.context, message = this.message.trim();
    const files = this.files, unticked = new Set(this.unticked), ticked = files.filter((f) => !unticked.has(f.path));
    if (files.length && !ticked.length) return this.say("Tick at least one file to commit.", cx);
    if (ticked.length < files.length) {
      if (this.merging) return this.say("A merge can only be committed with all files. Tick every file.", cx);
      if (tooLong(ticked.map((f) => f.path))) return this.say("Too many files are ticked for one commit. Tick all files, or commit them in smaller groups.", cx);
    }
    if (ticked.length < files.length && ticked.every((f) => f.gone)) return this.say("These files were added and then deleted, so there is nothing to commit in them. Tick another file.", cx);
    const done = this.hold("commit");
    this.note = null; this.asking = null;
    cx.spawn(async (cx) => {
      try {
        const conflicted = files.filter((f) => f.status === "U").map((f) => f.path);
        const marked = conflicted.length && await markedFile(root, on, conflicted);
        if (marked) throw new Error(`${marked} still has conflict marks (lines starting with <<<<<<<). Edit it, then commit.`);
        for (const [key, value] of who ? [["user.name", who.name], ["user.email", who.email]] : []) await write(root, on, ["config", key, value], "Could not save your name and email");
        for (const args of commitSteps(message, files, unticked)) await write(root, on, args, "Commit failed");
        if (this.current(context)) { this.message = ""; this.input.set_value(""); this.identity = false; this.unticked = new Set(); }
      } catch (e) {
        if (this.current(context)) {
          this.note = String(e.message ?? e);
          if (/tell me who you are|user\.(name|email)|empty ident/i.test(this.note)) { this.identity = true; this.note = "Git does not know your name and email yet. Enter them here; they are saved for this project only."; }
        }
      } finally { done(); this.reload(cx); cx.notify(); }
    });
    cx.notify();
  }

  saveIdentity(cx) {
    const name = this.who.value().trim(), email = this.email.value().trim();
    if (!name || !email || name.startsWith("-") || email.startsWith("-")) return this.say("Enter both your name and your email.", cx);
    if (!this.message.trim()) return this.say("Write a commit message first.", cx);
    this.commit(cx, { name, email });
  }

  ask(text, yes, work, cx, path) {
    this.asking = { text, yes, work, path }; this.note = null;
    cx.notify();
  }

  confirmed(cx) {
    if (this.asking) this.run(this.asking.work, false, cx);
  }

  discard(path, cx) {
    const root = this.root, on = this.on;
    // `checkout` rather than `restore`: old git has it too.
    this.ask(`Throw away your changes in ${path}? This can't be undone.`, "Throw away", async () => { await write(root, on, ["--literal-pathspecs", "checkout", "HEAD", "--", path], "Could not throw away the changes"); }, cx, path);
  }

  undo(commit, cx) {
    const root = this.root, on = this.on;
    this.ask(`Undo the commit "${commit.subject}"? Its changes stay in your files, ready to commit again.`, "Undo commit", async () => {
      const now = await write(root, on, ["rev-parse", "HEAD"], "Could not undo");
      if (now.stdout.trim() !== commit.id) throw new Error("The newest commit changed since you saw it. Nothing was undone.");
      const sent = await write(root, on, ["for-each-ref", "--count=1", "--contains", commit.id, "refs/remotes"], "Could not undo");
      if (sent.stdout.trim()) throw new Error("This commit has been sent since you saw it. Nothing was undone.");
      await write(root, on, ["reset", "--soft", "HEAD~1"], "Could not undo");
    }, cx);
  }

  cancelMerge(cx) {
    const root = this.root, on = this.on;
    this.ask("Cancel the merge? Your files go back to how they were before it, and what you changed to settle conflicts is lost.", "Cancel merge", async () => { await write(root, on, ["merge", "--abort"], "Could not cancel the merge"); }, cx);
  }

  askLink(cx) {
    this.linking = !this.linking; this.note = null;
    if (this.linking) this.link.focus();
    cx.notify();
  }

  // Sends the branch under its own name, and has it follow that one. The full refspec keeps a
  // name like "+x" from forcing.
  async push(root, on, remote, branch, upstream) {
    const context = this.context;
    if (remote.startsWith("-")) throw new Error('A remote whose name starts with "-" is not sent to from here.');
    const follow = upstream === `${remote}/${branch}` ? [] : ["-u"];
    try {
      await network(root, on, ["push", ...follow, remote, `refs/heads/${branch}:refs/heads/${branch}`], "Could not send");
      if (this.current(context)) this.sendFailed = false;
    } catch (e) {
      if (this.current(context)) this.sendFailed = true;
      throw e;
    }
  }

  connect(cx) {
    const root = this.root, on = this.on, link = this.link.value().trim(), known = this.remote, branch = this.head?.branch, sends = this.hasHead && Boolean(branch);
    if (!link || !known) return;
    const refused = linkProblem(link);
    if (refused) return this.say(refused, cx);
    this.run(async () => {
      const name = known.name ?? "origin";
      await write(root, on, ["remote", known.name ? "set-url" : "add", name, link], "Could not connect");
      this.linking = false;
      // Without `upstream`: the link may be new, so the branch is set to follow it again.
      if (sends) await this.push(root, on, name, branch, null);
    }, false, cx, "send");
  }

  send(cx) {
    const root = this.root, on = this.on, { name, upstream, remote } = this.remote, branch = this.head.branch;
    this.run(() => this.push(root, on, upstream && remote !== "." ? remote : name, branch, upstream), false, cx, "send");
  }

  get(cx) {
    const root = this.root, on = this.on, { remote } = this.remote, context = this.context;
    if (this.refused(remote, cx)) return;
    this.run(async () => {
      await network(root, on, ["fetch", remote], "Could not get");
      // The link works: the way out of a failed send is not needed any more.
      if (this.current(context)) this.sendFailed = false;
      const counts = await write(root, on, ["rev-list", "--left-right", "--count", "HEAD...@{upstream}"], "Could not get");
      const [ahead, behind] = counts.stdout.trim().split(/\s+/).map(Number);
      if (ahead && behind) return 'Both sides have new commits, so nothing was changed. Press "Merge them" to bring them together.';
      if (behind) await write(root, on, ["merge", "--ff-only", "@{upstream}"], "Could not get");
    }, false, cx, "get");
  }

  mergeThem(cx) { this.merge(this.remote.upstream, cx, this.remote.ref); }

  gutter(size) { return Math.ceil(this.gutterChars * charWidth(size)) + 2; }

  diffRow({ kind, number, text }, t, size) {
    const height = rowHeight(size);
    if (kind === "f") return div().w_full().px(12).h(height).flex_none().truncate().bg(t.raised).font_semibold().child(text);
    if (kind === "@") return div().w_full().px(12).h(height).flex_none().truncate().bg(t.raised).text_color(t.dim).child(text);
    return h_flex().w_full().h(height).flex_none().gap(10).when(kind === "+", (e) => e.bg(t.ansi2 + "18")).when(kind === "-", (e) => e.bg(t.ansi1 + "18"))
      .child(div().w(this.gutter(size)).flex_none().text_right().text_color(t.dim).child(number === undefined ? "" : String(number)))
      .child(div().flex_1().min_w(0).truncate().child(text));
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
    const ticked = this.files.filter((f) => !this.unticked.has(f.path)).length;
    const enabled = Boolean(this.message.trim() && this.root && !this.busy && !this.loading && (ticked || !this.files.length));
    const view = v_flex().id("changes").size_full().min_h(0).rounded(10).overflow_hidden().bg(t.background).border_1().border_color(t.border).text_color(t.foreground).text_size(13).track_focus(this.handle)
      .on_key_down((e, cx) => {
        if (e.key !== "escape") return;
        if (this.asking || this.linking) { this.asking = null; this.linking = false; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
        else if (this.menu) { this.menu = false; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
        else if (this.typing) { this.typing = false; this.handle.focus(); cx.stop_propagation(); cx.notify(); }
      })
      .child(header(this, t, add, del))
      .when(Boolean(this.error) && this.files.length > 0, (el) => el.child(div().id("changes-stale").px(12).py(4).flex_none().truncate().text_size(11).text_color(t.ansi1).child(`This list may be old: ${this.error}`)));
    const history = this.tab === "history";
    const remote = this.root && !this.menu ? remoteRow(this, t) : null;
    if (remote) view.child(remote);
    if (this.merging) view.child(mergeRow(this, t));
    if (this.problem) view.child(problemView(this, t));
    else if (this.menu) view.child(branchView(this, t));
    else if (history) view.child(historyList(this, t)).child(this.diffView(t, size, !this.openCommit && this.history?.commits.length ? "Select a commit to view its changes" : null));
    else view.when(this.files.length > 0, (el) => el.child(tickAll(this, t))).child(fileList(this, t))
      .when(this.limited, el => el.child(div().px(12).py(4).text_size(11).text_color(t.dim).child("Showing the first 1,000 changed files. With a file unticked, only ticked files shown here are committed.")))
      .child(this.diffView(t, size, !this.open && this.files.length > 0 ? "Select a file to view its changes" : null));
    if (this.asking) view.child(askBar(this, t));
    if (this.identity && !this.problem && !this.menu && !history) view.child(identityForm(this, t));
    view.when(Boolean(this.note), (e) => e.child(div().id("changes-note").max_h(120).flex_none().overflow_y_scroll().px(10).py(6).text_size(11).text_color(t.ansi1).child(this.note)));
    if (this.problem || this.menu || history) return view;
    return view.child(h_flex().flex_none().p(10).gap(8).border_t(1).border_color(t.border)
        .child(div().id("commit-message").flex_1().min_w(0).h(32).px(10).flex().items_center().rounded(8).border_1().border_color(this.typing ? t.accent : t.border).cursor_text().on_mouse_down("left", (_e, cx) => cx.stop_propagation()).child(Input.new(this.input).h_full().text_size(12).text_color(t.foreground)))
        .child(div().id("commit").h(32).px(14).flex().items_center().rounded(8).bg(enabled ? t.solid : t.raised).text_color(enabled ? t.solid_foreground : t.dim).text_size(12).when(enabled, (e) => e.cursor_pointer()).on_click((_e, cx) => this.commit(cx)).child(this.busy === "commit" ? "Committing…" : this.files.length ? `Commit ${ticked}` : "Commit")));
  }
}
