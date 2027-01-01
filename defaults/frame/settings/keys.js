// Settings > Keyboard: every shortcut, and changing it. The app says what is bound and what a change makes of
// settings.json's `keys` (src/keys/edit.rs); keys.json is never written.

import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { keysPage, keysCheck, keysChange } from "h0x";

export function keysInit(page) {
  page.keyFilter = "";
  page.keyInput = InputState.new({ placeholder: "Search by what it does or by key" });
  page.keyInput.on("change", (_e, cx) => { page.keyFilter = page.keyInput.value().trim().toLowerCase(); cx.notify(); });
  keysLeave(page);
}

// Drops what is half done: recording, a question, a note.
export function keysLeave(page) {
  page.recording = null; // {at, section, action, from} while a field waits for its new keys
  page.pending = null; // the same with `to` and `taken`, while "Already used by" is asked
  page.keyRefusal = null;
  page.keyNote = null;
  page.resetAsked = false;
}

const listed = (names) => names.join(" and ");

// Writes `op` through settings.json; `note` shows only once it is written, and is made of what the
// written change did: the file may have moved on since the person was asked.
function save(page, cx, op, note) {
  let done;
  keysLeave(page);
  page.change((p) => {
    done = keysChange(p.keys ?? null, op);
    if (Object.keys(done.keys).length) p.keys = done.keys;
    else delete p.keys;
  }, cx, () => { page.keyNote = note(done) || null; });
  cx.notify();
}

const lostNote = (names, keys, extra) => [names.length ? `${listed(names)} no longer has ${keys}.` : "", extra ?? ""].filter(Boolean).join(" ");

const resetNote = ({ lost }) => (lost.length ? `${listed(lost)} lost its key to this reset.` : "");

function set(page, cx, at, extra) {
  save(page, cx, { op: "set", section: at.section, action: at.action, from: at.from, to: at.to }, ({ lost }) => lostNote(lost, at.to, extra));
}

function record(page, e, cx) {
  cx.stop_propagation();
  if (e.key === "escape") {
    keysLeave(page);
    return cx.notify();
  }
  const at = { ...page.recording, to: e.keystroke };
  const found = keysCheck(at.section, at.action, at.to);
  page.keyRefusal = found.problem;
  if (found.problem) return cx.notify();
  if (!found.taken.length) return set(page, cx, at, found.note);
  page.recording = null;
  page.pending = { ...at, taken: found.taken, note: found.note };
  cx.notify();
}

// One key of a row, or the row's empty field: a press records its replacement.
function field(page, t, row, key, at, locked) {
  const recording = page.recording?.at === at;
  const el = h_flex()
    .id(at)
    .h(28)
    .px(10)
    .items_center()
    .rounded(6)
    .border_1()
    .border_color(recording ? t.accent : t.border)
    .text_size(12.5)
    .text_color(key ? t.foreground : t.muted)
    .child(recording ? "Press the new keys\u2026" : key ?? "Off");
  if (locked) return el;
  return el
    .cursor_pointer()
    .hover((s) => s.bg(t.hover))
    .tab_index(0)
    .focus((s) => s.border_color(t.accent))
    .on_click((_e, cx) => {
      keysLeave(page);
      page.recording = { at, section: row.section, action: row.action, from: key };
      page.handle.focus();
      cx.notify();
    })
    .when(recording, (el) => el
      .track_focus(page.handle)
      .key_context("KeyCapture")
      .on_action("overlay.close", (_e, cx) => { cx.stop_propagation(); keysLeave(page); cx.notify(); })
      .on_mouse_down_out((_e, cx) => { keysLeave(page); cx.notify(); })
      .on_key_down((e, cx) => record(page, e, cx)));
}

function rowView(page, t, row, locked) {
  const id = `${row.section}-${row.action}`;
  const pending = page.pending && page.pending.section === row.section && page.pending.action === row.action ? page.pending : null;
  const recording = page.recording && page.recording.section === row.section && page.recording.action === row.action;
  const about = v_flex().gap(4)
    .when(Boolean(row.where), (el) => el.child(div().child(row.where)))
    .when(recording, (el) => el.child(div().child("Press the new keys, or Esc to cancel.")))
    .when(recording && Boolean(page.keyRefusal), (el) => el.child(div().text_color(t.blocked).child(page.keyRefusal)));
  if (pending) {
    about
      .child(div().text_color(t.blocked).child(`${pending.to} is already used by ${listed(pending.taken)}.`))
      .when(Boolean(pending.note), (el) => el.child(div().child(pending.note)))
      .child(h_flex().gap(8).pt(4)
        .child(page.button(t, "st-keys-use", "Use it here instead", (_e, cx) => set(page, cx, pending, pending.note)))
        .child(page.button(t, "st-keys-cancel", "Cancel", (_e, cx) => { keysLeave(page); cx.notify(); })));
  }
  const keys = h_flex().gap(6).flex_wrap().justify_end().items_center().max_w(360);
  if (row.fixed) {
    keys.children(row.keys.map((key) => div().text_size(12.5).text_color(t.muted).child(key)));
  } else {
    if (!row.keys.length) keys.child(field(page, t, row, null, `st-key-${id}-0`, locked));
    row.keys.forEach((key, i) => {
      const at = `st-key-${id}-${i}`;
      keys.child(h_flex().gap(2).items_center()
        .child(field(page, t, row, key, at, locked))
        .when(!locked, (el) => el.child(page.button(t, `st-keyoff-${id}-${i}`, "Turn off", (_e, cx) =>
          save(page, cx, { op: "off", section: row.section, from: key }, ({ has }) =>
            (has.length ? `${key} now belongs to ${listed(has)}.` : `Programs in the terminal now get ${key}.`))))));
    });
    if (row.changed && !locked) {
      keys.child(page.button(t, `st-keyreset-${id}`, "Reset", (_e, cx) =>
        save(page, cx, { op: "reset", section: row.section, action: row.action }, resetNote)));
    }
  }
  return page.row(t, row.words, about, keys);
}

export function keysList(page, t) {
  const data = keysPage();
  const locked = Boolean(data.problem);
  if (locked) keysLeave(page);
  const f = page.keyFilter;
  const rows = data.rows.filter((r) => !f || [r.words, r.group, r.where, ...r.keys].some((text) => text.toLowerCase().includes(f)));
  const note = (text, color) => div().pb(10).text_size(12.5).text_color(color).child(text);
  const page_ = v_flex()
    .w_full()
    .child(page.heading(t, "Shortcuts"))
    .child(note("Press a shortcut to change it. Esc leaves it as it was. A shortcut turned off goes to the program in the terminal.", t.dim))
    .when(locked, (el) => el.child(note(data.problem, t.blocked)))
    .when(Boolean(page.keyNote), (el) => el.child(note(page.keyNote, t.foreground)))
    .children(data.skipped.map((s) => note(`Not used: ${s.keys} in ${s.section} (${s.why}).`, t.blocked)))
    .child(div().id("st-keys-search").child(Input.new(page.keyInput).h(34).px(10).rounded(8).border_1().border_color(t.border).text_size(12.5).text_color(t.foreground)));
  if (data.changed && !locked) {
    const ask = (id, label, onClick) => page.button(t, id, label, onClick);
    page_.child(h_flex().gap(8).pt(10).items_center()
      .when(page.resetAsked, (el) => el
        .child(div().text_size(12.5).text_color(t.foreground).child("Undo every change made here?"))
        .child(ask("st-keys-reset-yes", "Reset all", (_e, cx) => {
          save(page, cx, { op: "reset_all" }, resetNote);
        }))
        .child(ask("st-keys-reset-no", "Cancel", (_e, cx) => { keysLeave(page); cx.notify(); })))
      .when(!page.resetAsked, (el) => el.child(ask("st-keys-reset-all", "Reset all", (_e, cx) => {
        keysLeave(page);
        page.resetAsked = true;
        cx.notify();
      }))));
  }
  let group = null;
  for (const row of rows) {
    if (row.group !== group) {
      group = row.group;
      page_.child(div().pt(12).child(page.heading(t, group)));
    }
    page_.child(rowView(page, t, row, locked));
  }
  if (!rows.length) page_.child(note("No shortcut matches.", t.muted));
  return page_;
}
