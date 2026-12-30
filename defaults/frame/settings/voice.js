// Settings > Voice: the shortcut and the speech models. Settings > 0x Modes: the voice typing switch and the
// model in use.

import { View, div, svg } from "gpui-kit";
import { v_flex, h_flex, Popup } from "gpui-base";
import { run, settings, theme, voice, voiceShortcutProblem, window, windowVisible } from "h0x";

const mb = (bytes) => Math.round((bytes ?? 0) / 1e6);

const progress = (m) => {
  const done = Math.min(m.done, m.total); // a .part can outgrow its model
  const percent = m.total ? Math.floor((100 * done) / m.total) : 0;
  return `Downloading: ${percent}% \u00b7 ${mb(done)} of ${mb(m.total)} MB`;
};

// Changes settings.json's `voice`, keeping its other keys.
const saveVoice = (page, edit, cx) => page.change((p) => {
  p.voice = { ...(p.voice ?? {}) };
  edit(p.voice);
}, cx);

const MODES = [
  ["toggle", "Toggle: press to start, press again to stop."],
  ["hold", "Hold to talk: talk while you hold it, let go to stop."],
  ["auto", "Automatic: hold and let go, or tap to start and tap to stop."],
];

const tabButton = (page, t, id, label, onClick, kind) =>
  page.button(t, id, label, onClick, null, kind).tab_index(0).focus((s) => s.border_color(t.accent));

// 0x Modes' part. `page` is the Settings view: `picking` is "voice" while the drop-down is open, `voiceWanted`
// is the model picked there that was not downloaded. Its download is asked with `choose`: the app then uses it
// once it has arrived.
export function voiceModes(page, t) {
  const set = settings().voice;
  const on = set.enabled === true;
  const gear = svg("mods/workspace-chrome/settings.svg").size(16).text_color(t.foreground);
  const controls = h_flex().gap(12).items_center()
    .child(tabButton(page, t, "st-voice-open", gear, (_e, cx) => page.openSection("voice", cx)).w(28).px(0).justify_center().tooltip("Voice typing settings"))
    .child(page.toggle(t, "st-voice", on, (_e, cx) => saveVoice(page, (v) => (v.enabled = !on), cx)).tab_index(0).focus((s) => s.opacity(0.8)));
  return v_flex()
    .w_full()
    .child(page.row(t, "Voice typing", "Talk instead of typing; the audio stays on this computer.", controls))
    .when(on, (el) => el.child(speechModel(page, t, set.model)));
}

function speechModel(page, t, chosen) {
  const { models } = voice();
  const find = (id) => models.find((m) => m.id === id);
  const none = !models.some((m) => m.state === "ready");
  const wanted = find(page.voiceWanted);
  const pending = wanted?.state === "ready" ? undefined : wanted; // arrived: the chosen one says so
  const picked = pending ?? find(chosen);
  // The model the row is about: the one picked here, else the recommended one while there is none to use.
  const m = pending ?? (none ? models.find((x) => x.recommended) : picked);
  const line = (text, color) => div().when(Boolean(color), (el) => el.text_color(color)).child(text);
  const about = v_flex().gap(3);
  const controls = h_flex().gap(8).items_center().child(modelDropDown(page, t, models, chosen, picked?.name ?? "Choose a model"));
  if (none) about.child(line("No speech model is downloaded."));
  const fetch = (_e, cx) => {
    page.voiceWanted = m.id;
    run("voice.download", { model: m.id, choose: true });
    cx.notify();
  };
  if (!m) {
    if (!none) about.child(line("Choose the model that turns your speech into words."));
  } else if (m.state === "downloading") {
    about.child(line(`${m.name}. ${progress(m)}`, t.foreground));
    controls.child(tabButton(page, t, `st-voice-cancel-${m.id}`, "Cancel", () => run("voice.cancel-download", { model: m.id })));
  } else if (m.state === "failed") {
    about.child(line(`${m.name}: ${m.reason}`, t.blocked));
    controls.child(tabButton(page, t, `st-voice-retry-${m.id}`, "Try again", fetch));
  } else if (m.state === "none") {
    about.child(line(none && !pending
      ? `${m.name} is recommended (${mb(m.size)} MB).`
      : `${m.name} is not downloaded (${mb(m.size)} MB).`, t.foreground));
    controls.child(tabButton(page, t, `st-voice-download-${m.id}`, "Download", fetch));
  } else {
    about.child(line("The model that turns your speech into words."));
  }
  return page.row(t, "Speech model", about, controls).id("st-voice-row");
}

// Opens and closes as the font drop-down does (see fontButton in main.js).
function modelDropDown(page, t, models, chosen, label) {
  const open = page.picking === "voice";
  const close = (cx) => {
    page.picking = null;
    page.handle.focus();
    cx.notify();
  };
  const trigger = h_flex()
    .id("st-voice-pick")
    .w(200)
    .px(12)
    .py(6)
    .gap(8)
    .items_center()
    .rounded(7)
    .border_1()
    .border_color(open ? t.accent : t.border)
    .bg(t.raised)
    .cursor_pointer()
    .hover((s) => s.bg(t.hover))
    .tab_index(0)
    .focus((s) => s.border_color(t.accent))
    .on_click((_e, cx) => {
      page.picking = open ? null : "voice"; // the focus stays: Tab goes on into the list
      cx.notify();
    })
    // No tooltip over the open list.
    .child(div().flex_1().min_w(0).truncate().when(!open, (el) => el.tooltip(label)).text_size(13.5).text_color(t.foreground).child(label))
    .child(svg("frame/settings/chevrons-up-down.svg").size(14).flex_none().text_color(t.muted));
  const status = { none: "Not downloaded", downloading: "Downloading", ready: "Downloaded", failed: "Download failed" };
  const item = (m) =>
    v_flex()
      .id(`st-voice-pick-${m.id}`)
      .flex_none()
      .px(10)
      .py(5)
      .rounded(6)
      .cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .tab_index(0)
      .focus((s) => s.bg(t.hover))
      .on_click((_e, cx) => {
        if (m.state === "ready") {
          page.voiceWanted = null;
          saveVoice(page, (v) => (v.model = m.id), cx);
        } else page.voiceWanted = m.id;
        close(cx);
      })
      .child(h_flex().gap(8).items_center()
        .child(div().flex_1().min_w(0).text_size(13.5).text_color(t.foreground).child(m.name))
        .when(m.id === chosen, (el) => el.child(svg("frame/settings/check.svg").size(14).flex_none().text_color(t.accent))))
      .child(div().text_size(12).text_color(t.muted).child(`${m.languages} \u00b7 ${mb(m.size)} MB \u00b7 ${status[m.state]}`));
  return Popup.new("st-voice-popup", trigger).when(open, (el) => el.content(v_flex()
    .id("st-voice-list")
    .max_h(360)
    .overflow_y_scroll()
    .w(320)
    .p(4)
    .rounded(8)
    .border_1()
    .border_color(t.border)
    .bg(t.background)
    .on_mouse_down_out((_e, cx) => close(cx))
    .on_scroll_wheel((_e, cx) => cx.stop_propagation())
    .children(models.map(item))));
}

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

  save(edit, cx) {
    saveVoice(this.page(), edit, cx);
  }

  button(t, id, label, onClick, kind) {
    return tabButton(this.page(), t, id, label, onClick, kind);
  }

  shortcutRow(t, set, info) {
    const page = this.page();
    const editing = this.editing;
    const fallback = window()?.platform === "macos" ? "cmd-shift-m" : "ctrl-shift-m";
    const note = (text) => div().text_color(t.blocked).child(text);
    const about = v_flex().gap(3)
      .child(div().child(editing ? "Press the new keys, or Esc to cancel." : info.shortcut))
      .child(div().child("Words are typed into the terminal you started in each time you pause; press Enter to stop and send them."))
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

  modeRow(t, set) {
    const now = set.mode ?? "toggle";
    const choices = v_flex().gap(2).children(MODES.map(([value, label]) =>
      h_flex().id(`st-voice-mode-${value}`).gap(8).py(4).px(6).items_center().rounded(6).border_1().cursor_pointer()
        .tab_index(0).focus((s) => s.border_color(t.accent))
        .on_click((_e, cx) => this.save((v) => (v.mode = value), cx))
        .child(div().flex_none().text_color(now === value ? t.accent : t.muted).child(now === value ? "\u25c9" : "\u25cb"))
        .child(div().text_size(13.5).text_color(t.foreground).child(label))));
    return this.page().row(t, "Shortcut mode", choices, h_flex()).id("st-voice-mode");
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
      about.child(line(progress(m), t.foreground));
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
          : this.button(t, `st-voice-use-${m.id}`, "Use", (_e, cx) => {
            page.voiceWanted = null; // this pick wins over one still downloading for 0x Modes
            this.save((v) => (v.model = m.id), cx);
          }))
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
    return v_flex()
      .id("st-voice-page")
      .w_full()
      .when(Boolean(page.error), (el) => el.child(div().pb(12).text_size(12.5).text_color(t.blocked).child(page.error)))
      .child(page.heading(t, "Voice"))
      .child(page.row(
        t,
        `Voice typing is ${on ? "on" : "off"}.`,
        null,
        // As a command: opening a section redraws the whole page, which is not this view's to do.
        this.button(t, "st-voice-modes", "Open 0x Modes", () => run("app.settings", { section: "modes" })),
      ))
      .child(this.shortcutRow(t, set, info))
      .child(this.modeRow(t, set))
      .when(on && !info.models.some((m) => m.state === "ready"), (el) => el.child(div().pt(12).text_size(12.5).text_color(t.foreground).child("Download a model first: voice typing needs one.")))
      .when(info.models.length > 0, (el) => el.child(div().pt(12).child(page.heading(t, "Models"))))
      .children(info.models.map((m) => this.modelRow(t, m, set.model === m.id)));
  }
}
