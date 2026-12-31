// Settings > 0x Modes: the Pavii Memory row, its model form and its list of projects. `memory()` says what to
// show, `memoryAction(name, args)` does what was pressed. The API key lives only in its masked field until Save.

import { div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { memory, memoryAction, notify, openLink } from "h0x";

const PROVIDERS = [
  ["anthropic", "Anthropic"],
  ["openai", "OpenAI"],
  ["gemini", "Google Gemini"],
  ["ollama", "Ollama"],
  ["lmstudio", "LM Studio"],
];
const LOCAL = ["ollama", "lmstudio"];
const PAGE = 50; // projects drawn at first and per "Show more"

const ABOUT = "Claude Code remembers past decisions and fixes. Notes are stored on this computer.";

const count = (n) => String(n ?? 0).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
const mb = (bytes) => Math.round((bytes ?? 0) / 1e6);

export function memoryInit(page) {
  page.memory = {
    ask: null, // what awaits a yes: "remove", "delete-all" or "forget:<bank>"
    open: false, // the list of projects
    shown: PAGE, // its rows drawn
    change: false, // the model form, opened with Change model
    provider: null, // picked in the form
    error: null,
    busy: {}, // actions not yet answered
    name: InputState.new({ placeholder: "Model name" }),
    key: InputState.new({ placeholder: "API key" }),
  };
  page.memory.key.set_masked(true);
}

// Another section is shown: drop what was half done, the typed key too.
export function memoryLeave(page) {
  const m = page.memory;
  m.ask = null;
  m.change = false;
  m.provider = null;
  m.error = null;
  m.key.set_value("");
}

// Every 5 s on 0x Modes: the list was opened before the engine ran, so ask for it now.
export function memoryTick(page, cx) {
  if (!page.memory.open || page.person.pavii_memory !== true) return;
  const now = memory();
  if (now.state === "on" && !now.projects) act(page, "projects", undefined, cx);
}

// Asks the app once: a second press before the first is answered does nothing.
function act(page, name, args, cx, done) {
  const m = page.memory;
  const id = `${name} ${args?.bank ?? ""}`;
  if (m.busy[id]) return;
  m.busy[id] = true;
  m.error = null;
  cx.spawn(async (cx) => {
    try {
      await memoryAction(name, args);
      done?.();
    } catch (e) {
      // A "set-model" error is not shown: it could repeat what was sent.
      m.error = (name !== "set-model" && e?.message) || "That didn't work. Try again.";
    }
    delete m.busy[id];
    cx.notify();
  });
  cx.notify();
}

// The switch. Off drops what was half done, as leaving the page does, and closes the list.
function save(page, on, cx) {
  if (!on) {
    memoryLeave(page);
    page.memory.open = false;
  }
  page.change((p) => { if (on) p.pavii_memory = true; else delete p.pavii_memory; }, cx);
}

function words(now) {
  switch (now.state) {
    case "needs-node": return "Pavii Memory uses Node.js 20 or newer. Install it, then check again.";
    case "not-set-up": return now.size
      ? `Setup downloads about ${(now.size / 1e9).toFixed(1)} GB, once.`
      : "Setup downloads the engine and its models, once.";
    case "setting-up": {
      if (!now.step) return "Setting up.";
      const step = `Step ${now.step} of ${now.steps}${now.reason ? `: ${now.reason}` : ""}.`;
      return now.total ? `${step} ${mb(now.done)} of ${mb(now.total)} MB` : step;
    }
    case "setup-failed": return `Setup stopped: ${String(now.reason || "unknown reason").replace(/\.$/, "")}. What arrived is kept.`;
    case "needs-model": return "Choose the AI model that writes the notes: your own API key or a model on this computer.";
    case "starting": return "Getting ready. The first time takes about a minute.";
    case "on":
      if (now.saveFailed) return "On, but the last notes could not be saved. They are kept, and the next save tries again.";
      return now.dailyTokens && now.tokensToday >= now.dailyTokens
        ? "Today's limit is reached. New notes are saved tomorrow."
        : `On. ${count(now.tokensToday)} of ${count(now.dailyTokens)} tokens used today. New Claude tabs use it.`;
    case "resting": return "Ready. It starts with your next agent.";
    case "waiting-memory": return "Waiting for free memory (1.5 GB). It starts by itself.";
    case "model-problem": return "The model did not answer. Check the key, or start your local model.";
    case "failed": return "The memory engine did not start.";
    default: return ABOUT;
  }
}

// The buttons beside the switch.
function buttons(page, t, on, now) {
  const m = page.memory;
  const button = (id, label, onClick, kind) => page.button(t, id, label, onClick, null, kind);
  const action = (id, label, name, kind) => button(id, label, (_e, cx) => act(page, name, undefined, cx), kind);
  const list = () => button("st-memory-projects", "Projects", (_e, cx) => {
    const resting = now.state === "resting"; // no list to close yet: it is drawn once the engine is on
    m.open = resting || !m.open;
    m.shown = PAGE;
    if (m.open) act(page, resting ? "start" : "projects", undefined, cx);
    cx.notify();
  });
  const change = () => button("st-memory-model", "Change model", (_e, cx) => {
    // Back to the saved model's provider: a key typed for another one goes.
    if (m.provider && m.provider !== now.model?.provider) m.key.set_value("");
    m.change = true;
    m.provider = null;
    m.name.set_value(now.model?.name ?? "");
    cx.notify();
  });
  if (!on) {
    return now.setUp || now.installed ? [button("st-memory-remove", "Remove from this computer", (_e, cx) => { m.ask = "remove"; cx.notify(); }, "danger")] : [];
  }
  switch (now.state) {
    case "needs-node": return [
      button("st-memory-node", "Get Node.js", () => {
        const why = openLink("https://nodejs.org");
        if (why) notify({ title: "Can't open the link", body: why, level: "error" });
      }),
      action("st-memory-check", "Check again", "check"),
    ];
    case "not-set-up": return [
      action("st-memory-setup", "Set up", "setup", "primary"),
      button("st-memory-not-now", "Not now", (_e, cx) => save(page, false, cx)),
    ];
    case "setting-up": return [action("st-memory-cancel", "Cancel", "cancel")];
    case "setup-failed": return [action("st-memory-retry", "Try again", "setup")];
    case "on": return [list(), change()];
    case "resting": return [list()];
    case "model-problem": return [change(), action("st-memory-retry", "Try again", "start")];
    case "failed": return [change(), action("st-memory-retry", "Try again", "start")];
    default: return [];
  }
}

function confirm(page, t, id, question, yes, run) {
  const m = page.memory;
  return h_flex().id(`${id}-ask`).w_full().py(8).gap(8).items_center()
    .child(div().flex_1().min_w(0).text_size(12.5).text_color(t.foreground).child(question))
    .child(page.button(t, `${id}-no`, "Cancel", (_e, cx) => { m.ask = null; cx.notify(); }))
    .child(page.button(t, `${id}-yes`, yes, (_e, cx) => {
      if (m.ask === null) return; // the first press answered
      m.ask = null;
      run(cx);
    }, null, "danger"));
}

function form(page, t, now) {
  const m = page.memory;
  const current = now.model?.provider;
  const provider = m.provider ?? current ?? "anthropic";
  const local = LOCAL.includes(provider);
  const field = (state) => Input.new(state).w_full().h(32).px(10).rounded(7).border_1().border_color(t.input).bg(t.background).text_size(13).text_color(t.foreground);
  const choices = h_flex().gap(12).flex_wrap().children(PROVIDERS.map(([id, label]) =>
    h_flex().id(`st-memory-provider-${id}`).gap(6).py(4).items_center().rounded(6).border_1().cursor_pointer()
      .tab_index(0).focus((s) => s.border_color(t.accent))
      .on_click((_e, cx) => {
        if (id !== provider) m.key.set_value(""); // a key is for one provider only
        m.provider = id;
        cx.notify();
      })
      .child(div().text_color(provider === id ? t.accent : t.muted).child(provider === id ? "\u25c9" : "\u25cb"))
      .child(div().text_size(13).text_color(t.foreground).child(label))));
  const send = (_e, cx) => {
    if (m.busy["set-model "]) return;
    const name = m.name.value().trim();
    const key = local ? "" : m.key.value().trim();
    m.key.set_value(""); // whatever happens next, the key does not stay on screen
    // The saved key is for its own provider only.
    m.error = !name ? "Enter a model name." : !local && !key && provider !== current ? "Enter the API key for this provider." : null;
    if (m.error) return cx.notify();
    act(page, "set-model", { provider, model: name, key }, cx, () => { m.change = false; });
  };
  return v_flex().id("st-memory-form").w_full().py(8).gap(8)
    .child(choices)
    .child(field(m.name))
    .when(!local, (el) => el.child(field(m.key)))
    .when(!local && provider === current, (el) => el.child(div().text_size(12.5).text_color(t.dim).child("Leave the key empty to keep the saved one.")))
    .child(div().text_size(12.5).line_height("18px").text_color(t.foreground).child(local
      ? "Nothing leaves this computer for this step."
      : "Text from your sessions, with known secret formats hidden, goes to this model."))
    .child(h_flex().gap(8)
      .child(page.button(t, "st-memory-save", "Save", send, null, "primary"))
      .when(m.change, (el) => el.child(page.button(t, "st-memory-form-cancel", "Cancel", (_e, cx) => { memoryLeave(page); cx.notify(); }))));
}

function projects(page, t, list) {
  const m = page.memory;
  const view = v_flex().id("st-memory-list").w_full().py(8);
  if (!list) return view.child(div().text_size(12.5).text_color(t.dim).child("Loading\u2026"));
  if (list.length === 0) view.child(div().text_size(12.5).text_color(t.dim).child("No notes yet"));
  list.forEach((p, i) => {
    if (i >= m.shown && m.ask !== `forget:${p.bank}`) return; // an open question keeps its row
    const about = `${count(p.notes)} note${p.notes === 1 ? "" : "s"}${p.last ? ` \u00b7 last ${new Date(p.last).toLocaleDateString()}` : ""}`;
    const forget = page.button(t, `st-memory-forget-${i}`, "Forget", (_e, cx) => { m.ask = `forget:${p.bank}`; cx.notify(); }, null, "danger");
    view.child(page.row(t, p.name, about, forget));
    if (m.ask === `forget:${p.bank}`) {
      view.child(confirm(page, t, "st-memory-forget", `Forget the notes of ${p.name}?`, "Forget", (cx) => act(page, "forget", { bank: p.bank }, cx)));
    }
  });
  if (list.length > m.shown) view.child(h_flex().pt(6).child(page.button(t, "st-memory-more", "Show more", (_e, cx) => { m.shown += PAGE; cx.notify(); })));
  view.child(h_flex().pt(8).child(page.button(t, "st-memory-delete-all", "Delete all memory", (_e, cx) => { m.ask = "delete-all"; cx.notify(); }, null, "danger")));
  if (m.ask === "delete-all") {
    view.child(confirm(page, t, "st-memory-delete-all", "Delete all notes and logs? The engine stays.", "Delete all", (cx) => act(page, "delete-all", undefined, cx)));
  }
  return view;
}

export function memoryModes(page, t) {
  const m = page.memory;
  const on = page.person.pavii_memory === true;
  const now = memory();
  const state = on ? now.state : "off";
  const toggle = page.toggle(t, "st-memory", on, (_e, cx) => save(page, !on, cx));
  const about = v_flex().gap(3)
    .child(div().child(on ? words(now) : ABOUT))
    .when(Boolean(now.problem), (el) => el.child(div().text_color(t.blocked).child(now.problem)))
    .when(Boolean(m.error), (el) => el.child(div().text_color(t.blocked).child(m.error)));
  const controls = h_flex().gap(8).items_center().children(buttons(page, t, on, now))
    .when(Boolean(now.canStop), (el) => el.child(page.button(t, "st-memory-stop", "Stop engine", (_e, cx) => act(page, "stop", undefined, cx))))
    .child(toggle);
  return v_flex()
    .w_full()
    .child(page.row(t, "Pavii Memory", about, controls).id("st-memory-row"))
    .when(!on && m.ask === "remove", (el) => el.child(confirm(page, t, "st-memory-remove",
      "Remove the engine, models, notes and key from this computer?", "Remove", (cx) => act(page, "remove", undefined, cx))))
    .when(state === "needs-model" || (m.change && (state === "on" || state === "model-problem" || state === "failed")), (el) => el.child(form(page, t, now)))
    .when(m.open && state === "on", (el) => el.child(projects(page, t, now.projects)));
}
