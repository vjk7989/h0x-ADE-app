// Settings > Voice: the voice typing switch, its shortcut and the speech models.

import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { run, settings, theme, voice, voiceShortcutProblem, window, windowVisible } from "h0x";

const mb = (bytes) => Math.round((bytes ?? 0) / 1e6);

// A retained nested view (see ActivityGraph in activity.js), so the page stays inside the render limit.
// `page` returns the Settings view, whose rows, buttons and settings.json writes it uses; a function, so
// that `set_props` does not walk the whole page.
export class VoicePage extends View {
  init(props, cx) {
    this.page = props.page;
    this.shown = Boolean(props.shown);
    this.editing = false; // waiting for the new shortcut's keys
    this.refusal = null; // why the last keys pressed were not taken
    this.deleting = null; // model id whose removal awaits a yes
    this.handle = cx.focus_handle();
    this.seen = ""; // what was drawn
    // A nested view is not redrawn when the host's voice state or settings move: look, and redraw.
    cx.timer.every(300, (cx) => {
      if (!this.shown) return;
      if (this.editing && !window()?.active) this.stop(cx);
      if (windowVisible() && this.state() !== this.seen) cx.notify();
    });
  }

  update(props) {
    this.shown = Boolean(props?.shown);
    if (this.shown) return;
    this.editing = false;
    this.refusal = null;
    this.deleting = null;
  }

  state() {
    return JSON.stringify([voice(), settings().voice]);
  }

  // Ends editing the shortcut.
  stop(cx) {
    this.editing = false;
    this.refusal = null;
    this.page().handle.focus();
    cx.notify();
  }

  // Changes settings.json's `voice`, keeping its other keys.
  save(edit, cx) {
    this.page().change((p) => {
      p.voice = { ...(p.voice ?? {}) };
      edit(p.voice);
    }, cx);
  }

  button(t, id, label, onClick, kind) {
    return this.page().button(t, id, label, onClick, null, kind).tab_index(0).focus((s) => s.border_color(t.accent));
  }

  shortcutRow(t, set, info) {
    const page = this.page();
    const editing = this.editing;
    const fallback = window()?.platform === "macos" ? "cmd-shift-m" : "ctrl-shift-m";
    const note = (text) => div().text_color(t.blocked).child(text);
    const about = v_flex().gap(3)
      .child(div().child(editing ? "Press the new keys, or Esc to cancel." : info.shortcut))
      .when(Boolean(this.refusal), (el) => el.child(note(this.refusal)))
      .when(Boolean(info.problem), (el) => el.child(note(info.problem)));
    const controls = h_flex().gap(8)
      .when(set.shortcut !== fallback, (el) => el.child(this.button(t, "st-voice-reset", "Reset", (_e, cx) => {
        this.stop(cx);
        this.save((v) => delete v.shortcut, cx);
      })))
      .child(editing
        ? this.button(t, "st-voice-cancel-edit", "Cancel", (_e, cx) => this.stop(cx))
        : this.button(t, "st-voice-edit", "Edit", (_e, cx) => {
          this.editing = true;
          this.handle.focus();
          cx.notify();
        }));
    return page.row(t, "Shortcut", about, controls)
      .id("st-voice-shortcut")
      .track_focus(this.handle)
      .when(editing, (el) => el
        .key_context("KeyCapture")
        .on_action("overlay.close", (_e, cx) => { cx.stop_propagation(); this.stop(cx); })
        .on_mouse_down_out((_e, cx) => this.stop(cx))
        .on_key_down((e, cx) => {
          cx.stop_propagation();
          if (e.key === "escape") return this.stop(cx);
          this.refusal = voiceShortcutProblem(e.keystroke);
          if (this.refusal) return cx.notify();
          this.stop(cx);
          this.save((v) => (v.shortcut = e.keystroke), cx);
        }));
  }

  modelRow(t, m, chosen) {
    const page = this.page();
    const model = { model: m.id };
    const download = (_e, _cx) => run("voice.download", model);
    const line = (text, color) => div().when(Boolean(color), (el) => el.text_color(color)).child(text);
    const title = h_flex().gap(8).flex_wrap().items_center()
      .child(div().child(m.name))
      .when(m.recommended, (el) => el.child(page.tag(t, "Recommended", t.accent)));
    const about = v_flex().gap(3)
      .child(line(`${mb(m.size)} MB \u00b7 ${m.languages}`))
      .child(line(m.attribution ? `${m.licence} \u00b7 ${m.attribution}` : m.licence));
    const controls = h_flex().gap(8).items_center();
    if (m.state === "downloading") {
      const done = Math.min(m.done, m.total); // a .part can outgrow its model
      const percent = m.total ? Math.floor((100 * done) / m.total) : 0;
      about.child(line(`Downloading: ${percent}% \u00b7 ${mb(done)} of ${mb(m.total)} MB`, t.foreground));
      controls.child(this.button(t, `st-voice-cancel-${m.id}`, "Cancel", () => run("voice.cancel-download", model)));
    } else if (m.state === "failed") {
      about.child(line(m.reason, t.blocked));
      controls.child(this.button(t, `st-voice-retry-${m.id}`, "Try again", download));
    } else if (m.state === "ready" && this.deleting === m.id) {
      about.child(line("Delete this model? Using it again means downloading it again.", t.foreground));
      controls
        .child(this.button(t, `st-voice-delete-no-${m.id}`, "Cancel", (_e, cx) => { this.deleting = null; cx.notify(); }))
        .child(this.button(t, `st-voice-delete-yes-${m.id}`, "Delete model", (_e, cx) => {
          this.deleting = null;
          run("voice.delete-model", model);
          cx.notify();
        }, "danger"));
    } else if (m.state === "ready") {
      controls
        .child(chosen
          ? div().id(`st-voice-used-${m.id}`).child(page.tag(t, "In use", t.accent, true))
          : this.button(t, `st-voice-use-${m.id}`, "Use", (_e, cx) => this.save((v) => (v.model = m.id), cx)))
        .child(this.button(t, `st-voice-delete-${m.id}`, "Delete", (_e, cx) => { this.deleting = m.id; cx.notify(); }, "danger"));
    } else {
      controls.child(this.button(t, `st-voice-download-${m.id}`, "Download", download));
    }
    return page.row(t, title, about, controls).id(`st-voice-model-${m.id}`);
  }

  render() {
    const t = theme();
    const page = this.page();
    const set = settings().voice;
    const info = voice();
    this.seen = this.state();
    const on = set.enabled === true;
    const models = on ? info.models : info.models.filter((m) => m.state === "downloading");
    return v_flex()
      .id("st-voice-page")
      .w_full()
      .when(Boolean(page.error), (el) => el.child(div().pb(12).text_size(12.5).text_color(t.blocked).child(page.error)))
      .child(page.heading(t, "Voice"))
      .child(page.row(
        t,
        "Voice typing",
        "Hold the shortcut and talk, or tap it to start and stop. Words go into the terminal you are in; press Enter while talking to send them too. Your speech stays on this computer.",
        page.toggle(t, "st-voice", on, (_e, cx) => this.save((v) => (v.enabled = !on), cx)).tab_index(0).focus((s) => s.opacity(0.8)),
      ))
      .when(on, (el) => el.child(this.shortcutRow(t, set, info)))
      .when(on && !info.models.some((m) => m.state === "ready"), (el) => el.child(div().pt(12).text_size(12.5).text_color(t.foreground).child("Download a model first: voice typing needs one.")))
      .when(models.length > 0, (el) => el.child(div().pt(12).child(page.heading(t, "Models"))))
      .children(models.map((m) => this.modelRow(t, m, set.model === m.id)));
  }
}
