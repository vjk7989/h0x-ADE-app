import { View, div, image } from "gpui-kit";
import { v_flex, h_flex, InputState, Input, TextareaState, Textarea } from "gpui-base";
import { theme, props, closeOverlay, feedbackPreview, feedbackPasteImage, feedbackPickImages, feedbackAttachImages, feedbackClearImages, sendFeedback, copyText } from "h0x";

const MAX_SHOTS = 3;

export default class Feedback extends View {
  init(_props, cx) {
    this.message = TextareaState.new({ value: props()?.message ?? "", placeholder: "What happened? What did you expect?", rows: 4 });
    this.email = InputState.new({ placeholder: "Email (optional)" });
    this.message.on("change", (_e, cx) => { this.error = null; cx.notify(); });
    this.email.on("change", (_e, cx) => { this.error = null; cx.notify(); });
    // A paste with no text: a screenshot, if the clipboard holds one.
    this.message.on("paste_other", (_e, cx) => {
      if (this.shots.length >= MAX_SHOTS) this.error = "Up to 3 screenshots.";
      else this.add([feedbackPasteImage()].filter(Boolean));
      cx.notify();
    });
    feedbackClearImages();
    this.shots = [];
    this.sending = false;
    this.sent = false;
    this.report = null;
    this.copied = false;
    this.log = true;
    this.error = null;
    this.handle = cx.focus_handle();
    this.message.focus();
  }

  close() { closeOverlay(props()?.overlay); }

  /** Takes `{ path }`s up to the limit; the first `{ error }` is shown. */
  add(results) {
    this.error = null;
    for (const r of results) {
      if (r.error) this.error = r.error;
      else if (this.shots.length >= MAX_SHOTS) this.error = "Up to 3 screenshots.";
      else this.shots.push(r.path);
    }
  }

  pick(cx) {
    cx.spawn(async (cx) => {
      try { this.add(await feedbackPickImages()); }
      catch (e) { this.error = String(e.message ?? e); }
      cx.notify();
    });
  }

  shots_row(t) {
    const thumb = (path, i) => div().id(`shot-${i}`).relative().h(72).rounded(6).overflow_hidden().border_1().border_color(t.border)
      .child(image(path).h(72))
      .child(div().id(`shot-x-${i}`).absolute().top(4).right(4).size(20).rounded(10).bg(t.raised).text_color(t.foreground)
        .flex().items_center().justify_center().text_size(12).cursor_pointer()
        .on_click((_e, cx) => { this.shots.splice(i, 1); this.error = null; cx.notify(); }).child("×"));
    return h_flex().w_full().gap(8).items_center()
      .children(this.shots.map(thumb))
      .when(this.shots.length < MAX_SHOTS, (el) => el.child(this.button(t, "feedback-add", "Add screenshot", (_e, cx) => this.pick(cx))));
  }

  button(t, id, label, action, primary = false, disabled = false) {
    return div().id(id).px(14).py(7).rounded(7).border_1().border_color(t.border)
      .bg(primary && !disabled ? t.accent : t.raised)
      .text_color(primary && !disabled ? t.accent_foreground : t.muted)
      .cursor_pointer().on_click((e, cx) => { if (!disabled) action(e, cx); }).child(label);
  }

  send(body, cx) {
    if (this.sending || this.sent) return;
    this.sending = true;
    this.error = null;
    cx.notify();
    cx.spawn(async (cx) => {
      try {
        const done = await sendFeedback(body, this.shots);
        if (typeof done === "string") this.error = done;
        else { this.sent = true; this.report = done; }
      }
      catch (e) { this.error = String(e.message ?? e); }
      this.sending = false;
      cx.notify();
    });
  }

  render(cx) {
    const t = theme();
    const preview = feedbackPreview(this.message.value(), this.email.value(), this.shots.length, this.log);
    const { body, direct } = preview;
    const disabled = this.sending || !this.message.value().trim();
    const label = (text) => div().text_size(13).text_color(t.muted).child(text);
    const field = (el) => el.w_full().p(10).rounded(7).border_1().border_color(t.border).bg(t.background).text_color(t.foreground).text_size(14);
    let lines = [];
    if (direct) {
      const { message, log, ...rest } = body;
      lines = [...(preview.id ? [`id (your account or install ID): ${preview.id}`] : []), "message:", ...(message ?? "").split("\n"), ...JSON.stringify(rest, null, 2).split("\n"), ...(log ? ["log:", ...log.split("\n")] : [])];
    } else lines = JSON.stringify(body, null, 2).split("\n");
    const tick = () => h_flex().id("feedback-log").role("check_box").aria_selected(this.log).flex_none().gap(8).items_center().cursor_pointer().text_size(13).text_color(t.foreground)
      .on_click((_e, cx) => { this.log = !this.log; cx.notify(); })
      .child(div().flex_none().size(14).rounded(4).border_1().border_color(t.input).text_size(10).flex().items_center().justify_center().child(this.log ? "✓" : ""))
      .child("Add the last log lines");
    const done = () => this.report
      ? v_flex().py(20).gap(12).items_start()
        .child(div().text_size(16).text_color(t.foreground).child(this.report.sent ? "Sent. Thank you." : "Saved. It goes out when you are online."))
        .child(div().text_size(14).text_color(t.muted).child(`Your report number: ${this.report.number}`))
        .child(this.button(t, "feedback-copy", this.copied ? "Copied" : "Copy", (_e, cx) => { this.error = copyText(this.report.number); this.copied = !this.error; cx.notify(); }))
      : div().py(20).text_size(16).text_color(t.foreground).child("Your browser opened a new GitHub issue with this draft. Drag any screenshots into it, then submit it there. Thanks for helping us improve Hyper-0x ADE.");
    return v_flex().id("feedback").track_focus(this.handle).size_full().min_h(0).bg(t.popover)
      .on_drop((e, cx) => {
        if (this.sending || this.sent) return;
        if (this.shots.length >= MAX_SHOTS) this.error = "Up to 3 screenshots.";
        else this.add(feedbackAttachImages(e.paths));
        cx.notify();
      })
      .on_key_down((e, cx) => { if (e.key === "escape") { this.close(); cx.stop_propagation(); } })
      // The title drags the window; everything below keeps its presses (selecting text).
      .child(div().flex_none().px(24).py(18).cursor_grab().text_size(19).font_semibold().text_color(t.foreground).child("Report a bug"))
      .child(v_flex().id("feedback-body").on_mouse_down("left", (_e, cx) => cx.stop_propagation()).flex_1().flex_shrink(1).min_h(0).overflow_y_scrollbar().px(24).gap(10)
        .when(props()?.from === "agent", (el) => el.child(div().p(10).rounded(7).bg(t.raised).text_color(t.accent).text_size(14).child("Drafted by an agent: read it before sending")))
        .when(this.sent, (el) => el.child(done()))
        .when(!this.sent, (el) => el
          .child(label("Your message (up to 4000 characters). Paste or drop screenshots, up to 3."))
          .child(field(Textarea.new(this.message)).h(130))
          .child(this.shots_row(t))
          .when(direct, (el) => el.child(label("Look at your screenshots first. They may be made smaller.")))
          .child(label(direct ? "Email" : "Email (optional; it will be public in the issue)"))
          .child(field(Input.new(this.email)).h(40))
          .when(direct, (el) => el.child(label("Optional. Only we see it.")))
          .when(Boolean(preview.hasLog), (el) => el.child(tick()))
          .when(Boolean(preview.note), (el) => el.child(label(preview.note)))
          .child(label(direct ? "What is sent: exactly this, and your screenshots." : "What goes into the issue: exactly this, as text. Screenshots stay here for you to drag in. No logs or install ID."))
          .child(v_flex().w_full().p(10).rounded(7).border_1().border_color(t.border).bg(t.background)
            .children(lines.map((line) => div().text_size(11).line_height("15px").text_color(t.dim).child(line))))))
      .when(Boolean(this.error), (el) => el.child(div().flex_none().px(24).pt(10).text_size(13).text_color(t.accent).child(this.error)))
      .child(h_flex().flex_none().px(24).py(16).gap(10).justify_end().on_mouse_down("left", (_e, cx) => cx.stop_propagation())
        .child(this.button(t, "feedback-cancel", this.sent ? "Done" : "Cancel", () => this.close()))
        .when(!this.sent, (el) => el.child(this.button(t, "feedback-send", direct ? (this.sending ? "Sending…" : "Send report") : this.sending ? "Opening…" : "Open issue", (_e, cx) => this.send(body, cx), true, disabled))));
  }
}
