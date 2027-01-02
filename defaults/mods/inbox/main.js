// The agents that wait for you, longest first. ↑/↓ and Enter (or a click) go to one.

import { View, div } from "gpui-kit";
import { v_flex, h_flex, ScrollHandle } from "gpui-base";
import { terminals, spaces, panes, machines, run, theme, props, closeOverlay, windowVisible } from "h0x";

const REASON = { __proto__: null, permission: "permission", question: "question", auth: "sign-in" };

// Control, invisible, direction and space characters but the ASCII one, shown as \u{hex}.
const HIDDEN = /[\p{C}\p{Default_Ignorable_Code_Point}\p{Z}\u2800]/gu;
const visible = (s) => String(s).replace(HIDDEN, (c) => (c === " " ? c : `\\u{${c.codePointAt(0).toString(16)}}`));

function duration(ms) {
  const m = Math.floor(ms / 60000);
  if (m < 1) return "<1m";
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  return h < 24 ? `${h}h` : `${Math.floor(h / 24)}d`;
}

// Never an agent's title, message or command line: they can hold a secret.
function rows() {
  const all = terminals();
  const byAddress = new Map(all.map((k) => [k.address, k]));
  const tabOf = new Map(panes().filter((p) => p.terminal).map((p) => [p.terminal, p.tab]));
  const places = new Map(spaces().flatMap((s) => s.tabs.map((tab) => [tab.id, `${s.name} / ${tab.name}`])));
  // A sub-agent without a pane is where its nearest ancestor with one is.
  const place = (k) => {
    const walked = new Set();
    for (; k && !walked.has(k.address); k = byAddress.get(k.parent)) {
      if (tabOf.has(k.address)) return places.get(tabOf.get(k.address));
      walked.add(k.address);
    }
  };
  // What a computer out of reach last said is old.
  const away = new Set(machines().filter((m) => m.name && m.layout !== "ready").map((m) => m.name));
  return all
    .filter((k) => k.state === "live" && !k.asleep && (k.status === "blocked" || k.status === "error"))
    .filter((k) => !(k.address.includes("/") && away.has(k.address.split("/")[0])))
    .map((k) => {
      const slash = k.address.indexOf("/");
      const where = place(k);
      return {
        address: k.address,
        name: visible(k.labels?.["h0x.name"] || k.name || k.program?.name || "agent"),
        reason: REASON[k.report?.kind] ?? (k.status === "error" ? "error" : "needs you"),
        where: visible([slash < 0 ? "This computer" : k.address.slice(0, slash), where].filter(Boolean).join(" · ")),
        since: typeof k.status_ms === "number" ? k.status_ms : null,
      };
    })
    .sort((a, b) => (a.since ?? Infinity) - (b.since ?? Infinity) || (a.address < b.address ? -1 : 1));
}

export default class Inbox extends View {
  init(_props, cx) {
    this.selected = null; // an address, so it stays put when rows come and go
    this.at = null; // its row when last seen (-1: the list was empty)
    this.moved = 0; // when the mark last went to another agent by itself
    this.scroll = ScrollHandle.new();
    this.handle = cx.focus_handle();
    this.handle.focus();
    cx.timer.every(30000, (cx) => { if (windowVisible()) cx.notify(); });
  }

  close() {
    closeOverlay(props().overlay);
  }

  go(address) {
    this.close();
    run("agent.focus", { terminal: address });
  }

  // The mark stays on its agent; when that one is gone it goes to the row that took its place.
  settle(list) {
    let at = list.findIndex((r) => r.address === this.selected);
    if (at < 0 && list.length) {
      at = Math.max(0, Math.min(this.at ?? 0, list.length - 1));
      if (this.at !== null) {
        this.moved = Date.now();
        this.scroll.scroll_to_item(at);
      }
    }
    this.selected = list[at]?.address ?? null;
    this.at = at;
    return at;
  }

  key(e, cx) {
    const k = e.key;
    if (k !== "escape" && k !== "up" && k !== "down" && k !== "enter") return;
    cx.stop_propagation();
    if (k === "escape") return this.close();
    const list = rows();
    const at = this.settle(list);
    if (k === "enter") {
      // Right after the mark moved, Enter was meant for the agent that is gone.
      if (at >= 0 && Math.abs(Date.now() - this.moved) >= 500) this.go(this.selected);
      else cx.notify();
      return;
    }
    if (!list.length) return;
    const next = k === "down" ? (at + 1) % list.length : (at <= 0 ? list.length : at) - 1;
    this.selected = list[next].address;
    this.at = next;
    this.moved = 0;
    this.scroll.scroll_to_item(next);
    cx.notify();
  }

  row(t, r, now) {
    return v_flex()
      .id(`inbox-${r.address}`)
      .mx(4)
      .px(10)
      .h(44)
      .flex_none()
      .justify_center()
      .rounded(7)
      .cursor_pointer()
      .when(r.address === this.selected, (el) => el.bg(t.hover))
      .hover((s) => s.bg(t.hover))
      .on_click(() => this.go(r.address))
      .child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).truncate().text_color(t.foreground).child(r.name))
        .child(div().flex_none().text_size(11).text_color(t.blocked).child(r.reason))
        .when(r.since !== null, (el) => el.child(div().flex_none().text_size(11).text_color(t.dim).child(duration(now - r.since)))))
      .child(div().min_w(0).truncate().text_size(11).text_color(t.dim).child(r.where));
  }

  render() {
    const t = theme();
    const list = rows();
    this.settle(list);
    const now = Date.now();
    const offline = machines().filter((m) => m.layout !== "ready");
    return v_flex()
      .id("inbox")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full()
      .min_h(0)
      .p(12)
      .gap(8)
      .bg(t.popover)
      .text_size(13)
      .child(h_flex().px(4).items_center()
        .child(div().flex_1().min_w(0).text_size(15).font_semibold().text_color(t.foreground).child("Needs you"))
        .child(div().id("inbox-esc").px(6).py(2).rounded(5).text_size(11).text_color(t.dim).cursor_pointer().hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .when(list.length === 0, (el) => el.child(div().px(14).py(10).text_color(t.muted).child("Nobody is waiting for you")))
      .when(list.length > 0, (el) => el.child(
        v_flex().id("inbox-list").max_h(360).min_h(0).overflow_y_scroll().track_scroll(this.scroll)
          .children(list.map((r) => this.row(t, r, now)))))
      .children(offline.map((m) => div().px(14).text_size(11.5).text_color(t.dim).child(`${visible(m.name ?? "This computer")}: ${m.layout === "loading" ? "connecting…" : "not available now, some agents may be missing"}`)));
  }
}
