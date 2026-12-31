// Asks before something destructive, e.g. "Close space?". Opened as a
// dialog with props { title, detail, command: { name, args } }.
// Enter confirms (runs the command), Esc cancels, Tab reaches the checkbox and
// the buttons. `buttons`: [{ label,
// command, primary? }] in place of Confirm; Enter runs the primary one.
// `remember`: a checkbox that adds `remember: true` to the chosen command.

import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { run, props, closeOverlay, theme } from "h0x";

export default class Confirm extends View {
  init(_props, cx) {
    this.handle = cx.focus_handle();
    this.handle.focus();
    this.remember = false;
    // Tab goes round these only, never to what is behind the dialog.
    this.stops = new Map([...(props()?.remember ? ["remember"] : []), "no", ...this.choices().map((b, i) => this.id(b, i))].map((id) => [id, cx.focus_handle()]));
  }

  id(b, i) {
    return b.id ?? `choice-${i}`;
  }

  choices() {
    const p = props() ?? {};
    return p.buttons ?? [{ id: "yes", label: "Confirm", command: p.command, primary: true }];
  }

  choose(b) {
    closeOverlay(props().overlay);
    run(b.command.name, { ...(b.command.args ?? {}), ...(this.remember ? { remember: true } : {}) });
  }

  render(cx) {
    const t = theme();
    const p = props() ?? {};
    const button = (id, label, bg, fg, onClick) =>
      h_flex().id(id).track_focus(this.stops.get(id)).h(32).px(14).items_center().rounded(8).border_2().border_color(bg === t.raised ? t.input : bg).bg(bg).text_color(fg).cursor_pointer().hover((s) => s.opacity(0.88)).focus((s) => s.border_color(bg === t.solid ? t.solid_foreground : t.foreground)).on_click(onClick).child(label);
    return v_flex()
      .id("confirm")
      .track_focus(this.handle)
      // The app's own Tab stays out, so the key arrives here.
      .key_context("KeyCapture")
      .on_key_down((e, cx) => {
        const primary = this.choices().find((b) => b.primary);
        const stops = [...this.stops.values()];
        const at = stops.findIndex((h) => h.is_focused());
        if (e.key === "tab") stops[at < 0 ? (e.modifiers.shift ? stops.length - 1 : 0) : (at + (e.modifiers.shift ? stops.length - 1 : 1)) % stops.length].focus();
        // A focused button or box answers Enter itself, as its click.
        else if (e.key === "enter" && at >= 0) {}
        else if (e.key === "enter" && primary) this.choose(primary);
        else if (e.key === "escape") closeOverlay(props().overlay);
        else return;
        cx.stop_propagation();
      })
      .size_full()
      .min_h(0)
      .p(18)
      .gap(12)
      .rounded(8)
      .bg(t.popover)
      .text_size(13)
      .child(h_flex().items_center().child(div().flex_1().text_size(15).font_semibold().text_color(t.foreground).child(p.title ?? "Are you sure?")).child(div().text_size(11).text_color(t.dim).child("Esc")))
      // As tall as the text; it gives way and scrolls before the buttons leave a small window.
      .child(div().id("detail").min_h(0).max_h(320).overflow_y_scroll().text_color(t.muted).child(p.detail ?? ""))
      .when(Boolean(p.remember), (el) =>
        el.child(
          h_flex().id("remember").track_focus(this.stops.get("remember")).role("check_box").aria_selected(this.remember).gap(8).items_center().rounded(4).cursor_pointer()
            .focus((s) => s.bg(t.hover))
            .on_click((_e, cx) => { this.remember = !this.remember; cx.notify(); })
            .child(div().flex_none().size(14).rounded(4).border_1().border_color(t.input).text_size(10).flex().items_center().justify_center().child(this.remember ? "✓" : ""))
            .child("Remember my choice"),
        ),
      )
      .child(
        h_flex()
          .justify_end()
          .gap(8)
          .text_size(12)
          .child(button("no", "Cancel", t.raised, t.foreground, () => closeOverlay(props().overlay)))
          .children(this.choices().map((b, i) => button(this.id(b, i), b.label, b.primary ? t.solid : t.raised, b.primary ? t.solid_foreground : t.foreground, () => this.choose(b)))),
      );
  }
}
