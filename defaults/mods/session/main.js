// "New session from here": props { terminal }, the new session's parent.
// Enter in the name starts, Ctrl/Cmd+Enter in the task; Alt+↑↓ picks the agent, Alt+W the own copy; Esc closes.

import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextareaState, Textarea } from "gpui-base";
import { run, props, closeOverlay, theme, terminals, panes, knownAgents, exec, core } from "h0x";

// The arguments that give an agent its first message; claude and codex take it as `task`.
const TAKES_TASK = {
  claude: null,
  codex: null,
  opencode: (task) => ["--prompt", task],
  gemini: (task) => ["-i", task],
};

// A worktree of the repo at `top`, on `branch`: { path }, or { error } to say.
async function worktree(on, top, branch) {
  try {
    const r = await core(["worktree", "create", "--json", ...(on ? ["--on", on] : []), `--folder=${top}`, "--", branch]);
    const text = (r.code === 0 ? r.stdout : r.stderr || r.stdout || "").trim();
    let reply = null;
    try { reply = JSON.parse(text); } catch {}
    if (r.code !== 0) return { error: reply?.error?.message || text || "h0x-core could not make the worktree." };
    if (typeof reply?.path === "string" && reply.path) return { path: reply.path };
    return { error: "h0x-core did not say where the worktree is." };
  } catch (e) {
    return { error: String(e?.message ?? e) };
  }
}

export default class Session extends View {
  init(_props, cx) {
    const parent = props().terminal;
    const term = terminals().find((t) => t.address === parent);
    this.on = parent.includes("/") ? parent.split("/")[0] : null;
    this.folder = panes().find((p) => p.terminal === parent)?.cwd || term?.foreground?.cwd || term?.cwd || null;
    this.agents = null; // the installed ones, once asked
    this.at = 0;
    this.top = undefined; // undefined: asking git, null: not in git
    this.own = false;
    this.busy = false;
    this.error = "";
    this.name = InputState.new({ placeholder: "optional" });
    this.task = TextareaState.new({ placeholder: "What should it do? (optional)", rows: 4 });
    for (const input of [this.name, this.task]) input.on("change", (_e, cx) => { this.error = ""; cx.notify(); });
    this.name.on("submit", (_e, cx) => this.start(cx));
    this.task.on("submit", (e, cx) => { if (e.secondary) this.start(cx); });
    this.handle = cx.focus_handle();
    this.task.focus();
    cx.timer.after(100, () => this.task.focus());
    cx.spawn(async (cx) => {
      const all = await knownAgents({ on: this.on }).catch(() => []);
      this.agents = all.filter((a) => a.installed);
      this.at = Math.max(0, this.agents.findIndex((a) => a.key === term?.program?.key));
      cx.notify();
    });
    cx.spawn(async (cx) => {
      const r = this.folder && await exec("git", ["rev-parse", "--show-toplevel"], { cwd: this.folder, on: this.on, readOnly: true }).catch(() => null);
      this.top = r?.code === 0 ? r.stdout.trim() : null;
      this.own = Boolean(this.top);
      cx.notify();
    });
  }

  close() {
    closeOverlay(props().overlay);
  }

  start(cx) {
    const agent = this.agents?.[this.at];
    if (this.busy || !agent || this.top === undefined) return;
    const name = this.name.value().trim();
    const task = this.task.value().trim();
    // h0x-core's rule for a terminal's name.
    if (name && !/^[a-z0-9._-]{1,32}$/.test(name)) {
      this.error = "A name is 1 to 32 of a-z 0-9 - _ .";
      return cx.notify();
    }
    // Before a worktree is made: a name is unique among a machine's live terminals.
    if (name && terminals().some((x) => x.name === name && (x.address.includes("/") ? x.address.split("/")[0] : null) === this.on)) {
      this.error = `A session named ${name} is already running.`;
      return cx.notify();
    }
    this.busy = true;
    this.error = "";
    cx.notify();
    cx.spawn(async (cx) => {
      let folder; // default: the parent's
      if (this.own) {
        const made = await worktree(this.on, this.top, name || `${agent.key}-${Date.now().toString(36).slice(-5)}`);
        if (made.error) {
          this.error = made.error;
          this.busy = false;
          return cx.notify();
        }
        folder = made.path;
      }
      const known = agent.key in TAKES_TASK;
      // Not handed to an agent we can't give it to: it waits on the clipboard.
      if (task && !known) cx.write_to_clipboard(task);
      const flags = task && TAKES_TASK[agent.key];
      this.close();
      run("session.new", {
        terminal: props().terminal,
        argv: flags ? [...agent.run, ...flags(task)] : agent.run,
        name: name || undefined,
        folder,
        task: task && known && !flags ? task : undefined,
      });
    });
  }

  key(e, cx) {
    const n = this.agents?.length ?? 0;
    if (e.key === "escape") this.close();
    else if (e.modifiers?.alt && (e.key === "up" || e.key === "down") && n) this.at = (this.at + (e.key === "down" ? 1 : n - 1)) % n;
    else if (e.modifiers?.alt && e.key === "w" && this.top) this.own = !this.own;
    else return;
    cx.stop_propagation();
    cx.notify();
  }

  render() {
    const t = theme();
    const agent = this.agents?.[this.at];
    const label = (text) => div().pt(12).pb(6).text_size(11.5).text_color(t.dim).child(text);
    const note = (text, color = t.dim) => div().pt(6).text_size(11.5).text_color(color).child(text);
    const button = (id, text, primary, action) => h_flex().id(id).h(32).px(14).items_center().rounded(8)
      .border_1().border_color(primary ? t.solid : t.input).bg(primary ? t.solid : t.raised)
      .text_color(primary ? t.solid_foreground : t.foreground).text_size(12.5).font_medium().cursor_pointer()
      .hover((s) => s.opacity(0.88)).on_click(action).child(text);
    const field = (el) => el.px(10).rounded(9).border_1().border_color(t.input).bg(t.background).text_size(12.8).text_color(t.foreground);
    return v_flex().id("session").track_focus(this.handle).on_key_down((e, cx) => this.key(e, cx))
      .size_full().p(18).bg(t.popover).text_color(t.foreground)
      .child(h_flex().items_center().child(div().flex_1().text_size(15).font_semibold().child("New session from here"))
        .child(div().text_size(11).text_color(t.dim).child("Esc")))
      .child(label("Agent (Alt+↑↓)"))
      .child(h_flex().flex_wrap().gap(6).children((this.agents ?? []).map((a, i) =>
        div().id(`ns-agent-${a.key}`).px(10).py(4).rounded(7).border_1().border_color(i === this.at ? t.accent : t.input)
          .text_size(12.5).cursor_pointer().hover((s) => s.bg(t.hover))
          .on_click((_e, cx) => { this.at = i; cx.notify(); })
          .child(a.name))))
      .when(!agent, (el) => el.child(note(this.agents ? "No agent is installed there." : "Checking installed agents…")))
      .child(label("Name"))
      .child(field(Input.new(this.name).h(34)))
      .child(label("Task (Ctrl/Cmd+Enter starts)"))
      .child(field(Textarea.new(this.task)).h(96))
      .when(Boolean(agent) && !(agent.key in TAKES_TASK), (el) => el.child(note(`${agent.name} can't be given a first task: it is copied, paste it there.`)))
      .child(h_flex().id("ns-own").pt(14).gap(8).items_center().text_size(12.8).text_color(this.top ? t.foreground : t.dim)
        .when(Boolean(this.top), (el) => el.cursor_pointer().on_click((_e, cx) => { this.own = !this.own; cx.notify(); }))
        .child(div().size(14).rounded(4).border_1().border_color(t.input).text_size(10).flex().items_center().justify_center().child(this.own ? "✓" : ""))
        .child("Own copy of the files (Alt+W)"))
      .when(this.top === null, (el) => el.child(note("This folder is not in a git repository.")))
      .when(Boolean(this.error), (el) => el.child(note(this.error, t.blocked)))
      .child(div().flex_1())
      .child(h_flex().gap(8).justify_end()
        .child(button("ns-cancel", "Cancel", false, () => this.close()))
        .child(button("ns-start", this.busy ? "Starting…" : "Start", true, (_e, cx) => this.start(cx))));
  }
}
