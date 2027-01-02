// Workspaces: up to five saved snapshots of the whole window (every space, its tabs and splits, each agent with its session), opened from
// the tab bar's button as a modal dialog. A click on a row lists what can start;
// "Open" (not needed for shells alone) restores it alongside what is open and closes the dialog when it is done
// (it stays open until then: a closed dialog stops its running restore). "Save over" and the bin
// ask a second click. "New…" saves the whole window under a name, "Save this tab…" the shown tab. The engine is
// snapshot.js.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { props, closeOverlay, notify, theme, sharedSaved, machines } from "h0x";
import { MAX, MAX_SPACES, read, counts, saveNew, saveOver, remove, preview, restore, importOld } from "./snapshot.js";

// "now", "5m", "3h", "2d", "4mo", "1y".
function ago(ms, now) {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "";
  const m = Math.floor(Math.max(0, now - ms) / 60000);
  if (m < 1) return "now";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  const d = Math.floor(h / 24);
  if (d < 30) return `${d}d`;
  return d < 365 ? `${Math.floor(d / 30)}mo` : `${Math.floor(d / 365)}y`;
}

const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
const skippedLines = (skipped) => Object.entries(skipped).map(([machine, n]) => {
  // Only a machine not listed at all is surely not connected: "unavailable" is also a layout that cannot be read.
  const layout = machines().find((m) => m.name === machine)?.layout;
  const why = layout === "loading" ? "is still connecting" : layout ? "isn't available now" : "isn't connected";
  return `${visible(machine)} ${why}: ${plural(n, "space")} skipped`;
});

const NEWER = "Saved by a newer Hyper-0x. Update this app to change saved workspaces.";
const closedLine = (n) => `${plural(n, "agent")} ${n === 1 ? "has no saved command and stays" : "have no saved command and stay"} closed`;

// Control, invisible, direction and space characters but the ASCII one, shown as \u{hex}.
const HIDDEN = /[\p{C}\p{Default_Ignorable_Code_Point}\p{Z}\u2800]/gu;
const visible = (s) => String(s).replace(HIDDEN, (c) => (c === " " ? c : `\\u{${c.codePointAt(0).toString(16)}}`));
const commandText = (argv) => argv.map((w) => visible(w === "" || /[\s"']/.test(w) ? `"${w.replaceAll('"', '\\"')}"` : w)).join(" ");

export default class Workspaces extends View {
  init(_props, cx) {
    this.busy = null; // "Looking…" | "Restoring…" | "Saving…": every button is off meanwhile
    this.plan = null; // { item, ...preview() }: what waits for "Open"
    this.confirm = null; // { kind: "over" | "delete", id }: waits for the second click
    this.naming = false; // "window" | "tab": what the name being asked is for
    this.handle = cx.focus_handle();
    this.handle.focus();
    // Sessions' older saved layouts come over once.
    try {
      const r = importOld();
      if (r.newer) this.say(NEWER, "", "warning");
      if (r.skipped > 0)
        notify({ title: `${plural(r.skipped, "saved layout")} not imported`, body: `Workspaces keeps ${MAX}. Delete one, then ask your agent to copy the rest from shared.json.`, level: "warning" });
    } catch {}
  }

  say(title, body = "", level = "info") {
    notify({ title, body, level });
  }

  // "Saved" is said once it is on the disk.
  async saySaved(name, { missed, kept = [], unseen, left }) {
    const names = (list) => list.map((m) => (m === null ? "this computer" : visible(m))).join(", ");
    const body = [
      kept.length ? `Not available now: ${names(kept)}. The spaces saved there before are kept.` : "",
      unseen.length ? `Not available now: ${names(unseen)}. Spaces there are not saved.` : "",
      left ? `${plural(left, "space")} left out: a workspace holds ${MAX_SPACES}.` : "",
      missed ? `The conversation of ${plural(missed, "agent")} could not be found, so ${missed === 1 ? "it starts" : "they start"} without it. Save again to retry.` : "",
    ].filter(Boolean).join(" ");
    try {
      await sharedSaved();
      this.say(`Saved “${name}”`, body, body ? "warning" : "success");
    } catch (e) {
      this.say(`“${name}” is not saved yet`, String(e?.message ?? e), "error");
    }
  }

  // Runs a task that holds the buttons off; `label` shows while it runs. The dialog closes after `close` ones, unless
  // the task answers false.
  work(label, cx, task, close) {
    if (this.busy) return;
    this.busy = label;
    this.confirm = null;
    // cancel() drops it: a late answer then changes nothing.
    const job = (this.job = {});
    cx.notify();
    cx.spawn(async (cx) => {
      let stay = false;
      try {
        stay = (await task(cx)) === false;
      } catch (e) {
        if (this.job === job) this.say("Workspaces stopped", String(e?.message ?? e), "error");
      }
      if (this.job !== job) return;
      this.busy = null;
      if (close && !stay) closeOverlay(props().overlay);
      cx.notify();
    });
  }

  open(item, cx) {
    if (this.busy) return;
    // A name box that had the keys is not drawn while it works: Esc must still arrive.
    this.handle.focus();
    this.work("Looking…", cx, async (task) => {
      const job = this.job;
      const plan = { item, ...(await preview(item, () => this.job === job)) };
      if (this.job !== job) return false;
      if (plan.starts.length) {
        this.plan = plan;
        return false;
      }
      this.busy = "Restoring…";
      task.notify();
      return this.bring(task, plan);
    }, true);
  }

  // "Open" under the list.
  start(cx) {
    const plan = this.plan;
    if (this.busy || !plan) return;
    this.plan = null;
    this.work("Restoring…", cx, (task) => this.bring(task, plan), true);
  }

  // Restores what was listed; false keeps the dialog open.
  async bring(task, plan) {
    const { item } = plan;
    const r = await restore(task, item, plan);
    if (r.state === "changed") {
      this.say(`Stopped opening “${item.name}”`, `Something changed since the list was shown. Open it again to see the new list.${r.opened ? " What had already started stays open." : ""}`, "warning");
      return false;
    }
    if (r.newer) this.say(NEWER, "", "warning");
    if (r.state === "already" && r.closed) this.say(`Not all of “${item.name}” is open`, closedLine(r.closed), "warning");
    else if (r.state === "already") this.say("Already open", `“${item.name}” is open as it was saved.`);
    else if (r.state === "timeout") this.say("Couldn't finish restoring", `“${item.name}” stopped before all its panes started.`, "warning");
    else {
      // One toast for all of it: what came back, and the spaces on machines that are not connected.
      const gone = skippedLines(r.skipped);
      const back = r.spaces ? [plural(r.spaces, "space"), r.tabs ? plural(r.tabs, "new tab") : "", r.restarted ? `${plural(r.restarted, "agent")} restarted` : ""].filter(Boolean).join(", ") : "";
      const lost = [
        r.lost.length ? `Started without their earlier conversation: ${r.lost.join(", ")}` : "",
        r.closed ? closedLine(r.closed) : "",
      ];
      const body = [...gone, back, ...lost].filter(Boolean).join(". ");
      if (gone.length) this.say(r.spaces ? `Restored “${item.name}” in part` : `Couldn't restore “${item.name}”`, body, "warning");
      else this.say(`Restored “${item.name}”`, body, lost.some(Boolean) ? "warning" : "success");
    }
  }

  // The second click of "Save over" / the bin.
  ask(kind, id, cx) {
    const item = read().find((x) => x.id === id);
    if (!item || this.busy) return;
    if (this.confirm?.kind !== kind || this.confirm.id !== id) {
      this.confirm = { kind, id };
      return cx.notify();
    }
    this.confirm = null;
    if (kind === "delete") {
      if (remove(id) === "newer") this.say(NEWER, "", "warning");
      return cx.notify();
    }
    this.work("Saving…", cx, async () => {
      const r = await saveOver(id);
      if (r === "empty") this.say("Nothing to save", "No space has a terminal.", "warning");
      else if (r === "missing") this.say("That workspace is gone", "", "warning");
      else if (r === "newer") this.say(NEWER, "", "warning");
      else await this.saySaved(item.name, r);
    }, false);
  }

  save(name, cx) {
    const tabOnly = this.naming === "tab";
    this.naming = false;
    this.work("Saving…", cx, async () => {
      const r = await saveNew(name, tabOnly);
      if (r === "full") this.say(`${MAX} workspaces are saved`, "Delete one or save over one.", "warning");
      else if (r === "newer") this.say(NEWER, "", "warning");
      else if (r === "empty") this.say("Nothing to save", tabOnly ? "This tab has no terminal." : "No space has a terminal.", "warning");
      else await this.saySaved(r.name, r);
    }, false);
  }

  // Leaves the list, or a look still running: neither has started anything.
  cancel(cx) {
    if (this.busy === "Looking…") this.job = this.busy = null;
    this.plan = null;
    this.handle.focus();
    cx.notify();
  }

  askName(what = "window") {
    this.naming = what;
    this.confirm = null;
    this.input = InputState.new({ placeholder: "Name" });
    this.input.on("submit", (_e, cx) => this.save(this.input.value(), cx));
    this.input.focus();
  }

  render(cx) {
    const t = theme();
    const items = read();
    const full = items.length >= MAX;
    const now = Date.now();
    const link = (id, label, color, onClick) =>
      div().id(id).flex_none().px(7).h(24).flex().items_center().rounded(6).text_size(12).text_color(color).cursor_pointer()
        .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_mouse_down("left", (_e, cx) => cx.stop_propagation()).on_click((e, cx) => { cx.stop_propagation(); onClick(e, cx); }).child(label);
    const row = (it) => {
      const c = counts(it);
      const over = this.confirm?.kind === "over" && this.confirm.id === it.id;
      const del = this.confirm?.kind === "delete" && this.confirm.id === it.id;
      return h_flex().id(`ws-row-${it.id}`).h(46).px(10).gap(8).items_center().border_b(1).border_color(t.border)
        .when(!this.busy, (el) => el.cursor_pointer().hover((s) => s.bg(t.hover)).on_click((_e, cx) => this.open(it, cx)))
        .child(
          v_flex().flex_1().min_w(0).gap(1)
            .child(div().truncate().text_size(13.5).font_semibold().text_color(t.foreground).child(it.name))
            .child(div().truncate().text_size(11.5).text_color(t.dim).child(over ? "Replaces it with the whole window" : [ago(it.saved, now), plural(c.spaces, "space"), plural(c.tabs, "tab"), plural(c.panes, "pane")].filter(Boolean).join(" · "))),
        )
        .when(!this.busy, (el) => el
          .child(link(`ws-over-${it.id}`, over ? "Replace?" : "Save over", over ? t.accent : t.muted, (_e, cx) => this.ask("over", it.id, cx)))
          .child(link(`ws-del-${it.id}`, del ? "Delete?" : svg("mods/workspace-chrome/x.svg").size(13), del ? t.blocked : t.muted, (_e, cx) => this.ask("delete", it.id, cx))));
    };
    const plan = this.plan;
    const note = (text) => div().px(10).py(6).text_size(12).text_color(t.muted).child(text);
    const entry = (s) =>
      v_flex().px(10).py(6).gap(2).border_b(1).border_color(t.border)
        .child(div().text_size(11.5).text_color(t.dim).child([s.machine === null ? "This computer" : visible(s.machine), visible(s.folder) || "default folder", visible(s.agent ?? "")].filter(Boolean).join(" · ")))
        .child(div().text_size(12.5).text_color(t.foreground).child(commandText(s.argv)))
        .when(s.lost, (el) => el.child(div().text_size(11.5).text_color(t.blocked).child("starts without its earlier conversation")));
    return v_flex()
      .id("workspaces")
      .track_focus(this.handle)
      .on_key_down((e, cx) => {
        if (e.key !== "escape") return;
        // While it restores or saves, Esc must not close the dialog: that would stop the task.
        cx.stop_propagation();
        if (this.busy && this.busy !== "Looking…") return;
        if (this.busy || this.plan) return this.cancel(cx);
        if (this.naming) this.naming = false;
        else if (this.confirm) this.confirm = null;
        else return closeOverlay(props().overlay);
        this.handle.focus();
        cx.notify();
      })
      // The dialog is as tall as what is in it (it has no height): nothing here may be flex_1 or it collapses.
      .w_full()
      .min_h(0)
      .p(16)
      .gap(10)
      .rounded(8)
      .bg(t.popover)
      .text_size(13)
      .child(h_flex().items_center().child(div().flex_1().min_w(0).text_size(15).font_semibold().text_color(t.foreground).child(plan ? `Open “${visible(plan.item.name)}”?` : "Workspaces")).child(div().text_size(11).text_color(t.dim).child(this.busy ?? "Esc")))
      .when(Boolean(plan), (el) => el
        .child(note("This can start:"))
        .child(v_flex().max_h(300).overflow_y_scrollbar().border_t(1).border_color(t.border)
          .children(plan.starts.map(entry))
          .children(skippedLines(plan.skipped).map(note))
          .when(plan.closed > 0, (el) => el.child(note(closedLine(plan.closed)))))
        .child(h_flex().h(30).gap(10).items_center().justify_end()
          .child(link("ws-cancel", "Cancel", t.muted, (_e, cx) => this.cancel(cx)))
          .child(link("ws-start", "Open", t.accent, (_e, cx) => this.start(cx)))))
      .when(!plan, (el) => el
        .child(
          v_flex().max_h(300).overflow_y_scrollbar().border_t(1).border_color(t.border)
            .children(items.map(row))
            .when(items.length === 0, (el) => el.child(div().py(14).px(10).text_size(12.5).line_height("18px").text_color(t.muted).child("No workspaces yet. New… saves the whole window: its spaces, tabs, splits and each agent's session."))),
        )
        .child(
          h_flex().h(30).gap(10).items_center()
            .when(this.naming && !this.busy, (el) => el.child(Input.new(this.input).flex_1().min_w(0).h(30).px(10).rounded(6).border_1().border_color(t.input).bg(t.background).text_size(12.5).text_color(t.foreground))
              .child(link("ws-name-save", "Save", t.accent, (_e, cx) => this.save(this.input.value(), cx)))
              .child(link("ws-name-cancel", "Cancel", t.muted, (_e, cx) => { this.naming = false; cx.notify(); })))
            .when(!this.naming && !full && !this.busy, (el) => el
              .child(link("ws-new", "New…", t.foreground, (_e, cx) => { this.askName("window"); cx.notify(); }))
              .child(link("ws-new-tab", "Save this tab…", t.foreground, (_e, cx) => { this.askName("tab"); cx.notify(); })))
            .when(!this.naming && full, (el) => el.child(div().id("ws-full").text_size(12).text_color(t.dim).child(`${MAX} saved: delete one or save over one`)))
            .when(!this.naming && this.busy, (el) => el.child(div().id("ws-busy").text_size(12).text_color(t.dim).child(this.busy)))
            .when(this.busy === "Looking…", (el) => el.child(link("ws-cancel", "Cancel", t.muted, (_e, cx) => this.cancel(cx)))),
        ));
  }
}
