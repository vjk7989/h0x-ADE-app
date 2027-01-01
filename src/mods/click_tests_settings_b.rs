//! Click tests: Settings Remote, Machines, Security and the win98 mod.
//!
//! Every control is pressed through the handler its element registered (`on_click`, or a left `on_mouse_down`),
//! found by the element's id in the latest draw. A control that is not drawn, or has no handler, fails its test.
use super::render_tests::{
    CORE_CONFIG, Calls, ENTERPRISE, Empty, Staged, TG_LINK, account_value, advance, bot_terminal, bridge_ls, core_error, core_ok, fixture, id_line, login_set_reply,
    login_status, module, props, remote_replies, safe_calls, safe_status, signed_in, skills_report, starts, telegram_replies, updates,
};
use gpui::TestAppContext;
use gpui_shell::{Capabilities, ShellRuntime, plugin::DescriptionSession, policy::Policy};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

// `entry` with every element's click and left-press handlers recorded by element id, freshly on each draw.
// `__press(id, cx, event)` runs them as a click would; `__clicks` holds what the last draw registered.
const CLICK_ENTRY: &str = "import Real from '../ENTRY/main.js';
import { div } from 'gpui-kit';
import { setShared } from 'h0x';
const proto = Object.getPrototypeOf(div());
const id = proto.id, click = proto.on_click, down = proto.on_mouse_down;
const handlers = {};
globalThis.__clicks = handlers;
globalThis.__renders = 0;
globalThis.__shared = setShared;
const keep = (el, f) => { if (!el.__clickF) el.__clickF = []; el.__clickF.push(f); if (el.__clickId !== undefined) handlers[el.__clickId] = el.__clickF; };
proto.id = function (name) { this.__clickId = name; if (this.__clickF) handlers[name] = this.__clickF; return id.call(this, name); };
proto.on_click = function (f) { keep(this, f); return click.call(this, f); };
proto.on_mouse_down = function (button, f) { if (button === 'left') keep(this, f); return down.call(this, button, f); };
const noop = () => {};
globalThis.__press = (name, cx, event) => {
  const list = handlers[name];
  if (!list) return false;
  const e = Object.assign({ button: 'left', click_count: 1, position: { x: 10, y: 10 }, local_position: { x: 5, y: 5 }, bounds: { x: 5, y: 5, width: 40, height: 20 }, modifiers: {} }, event ?? {});
  const c = new Proxy(cx, { get: (o, k) => { const v = o[k]; if (v === undefined && (k === 'stop_propagation' || k === 'prevent_default')) return noop; return typeof v === 'function' ? v.bind(o) : v; } });
  for (const f of [...list]) f(e, c);
  return true;
};
export default class Clicks extends Real {
  render(...args) { for (const k of Object.keys(handlers)) delete handlers[k]; globalThis.__renders++; return super.render(...args); }
}
";

// Writes the recording copy of `entry` (e.g. "frame/settings") and returns its entry name.
fn click_entry(staged: &Staged, entry: &str) -> String {
    let name = format!("click-{}", entry.replace('/', "-"));
    let dir = staged.0.join(&name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.js"), CLICK_ENTRY.replace("ENTRY", entry)).unwrap();
    name
}

// One JS step per entry, each run after a fresh draw:
//   "id"         one click of the control drawn with that id
//   "id!!"       two clicks in the same frame (a double press before it redraws)
//   "id@2"       a double-click (click_count 2)
//   "none:id"    asserts the control has no click handler now (disabled or gone)
//   "js:code"    runs code with `this` (the view) and `cx`, as typing or a timer would
fn steps_js(steps: &[&str]) -> String {
    let body: Vec<String> = steps
        .iter()
        .map(|s| {
            if let Some(code) = s.strip_prefix("js:") {
                format!("(cx) => {{ {code}; return true; }}")
            } else if let Some(id) = s.strip_prefix("none:") {
                format!("(cx) => !globalThis.__clicks[{}]", json!(id))
            } else if let Some(id) = s.strip_suffix("!!") {
                format!("(cx) => globalThis.__press({0}, cx) && globalThis.__press({0}, cx)", json!(id))
            } else if let Some(id) = s.strip_suffix("@2") {
                format!("(cx) => globalThis.__press({}, cx, {{ click_count: 2 }})", json!(id))
            } else {
                format!("(cx) => globalThis.__press({}, cx)", json!(s))
            }
        })
        .collect();
    format!(
        "const steps = [{}]; const names = {}; let at = 0, seen = 0, tries = 0; \
        const go = (_e, cx) => {{ \
          if (at >= steps.length) return; this.press = go; \
          if (globalThis.__renders === seen) return; seen = globalThis.__renders; \
          let ok = false; \
          try {{ ok = steps[at](cx); }} catch (e) {{ globalThis.__shared('click.error', `${{names[at]}}: ${{e?.message ?? e}}\\n${{e?.stack ?? ''}}`); at = steps.length; return; }} \
          if (ok) {{ at++; tries = 0; globalThis.__shared('click.done', at); }} \
          else if (++tries >= 4) {{ globalThis.__shared('click.missing', names[at]); at = steps.length; }} \
        }}; this.press = go;",
        body.join(", "),
        json!(steps)
    )
}

// `entry` on `values`, pressing `steps` in order; fails unless every step found and pressed its control.
// Runs like `describe_pressing_replying`, but with the clipboard granted as production grants it to mods.
// Returns the description after each round (one draw a round) and the host calls.
#[allow(clippy::too_many_arguments)]
fn clicking(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    files: &[(&str, &str)],
    replies: &[(&str, Value)],
    steps: &[&str],
    after: usize,
) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let entry = click_entry(staged, entry);
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().files.extend(files.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    calls.borrow_mut().replies.extend(replies.iter().map(|(k, v)| (k.to_string(), v.clone())));
    // Any scripted reply records the disk; no core or exec call starts with this one.
    calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
    static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
    let policy = Policy::new()
        .with_storage_path(staged.0.join(format!("clicking-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
        .with_capabilities(Capabilities::new().storage(true).clipboard_read(true).clipboard_write(true).read_roots([staged.0.clone()]))
        .with_host_module(module(values, calls.clone()))
        .unwrap();
    let setup = format!(
        "{} cx.timer.every(50, (cx) => {{ const press = this.press; this.press = null; if (press) {{ press(null, cx); cx.notify(); }} }});",
        steps_js(steps)
    );
    let root = staged.wrapper(&entry, &setup);
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
        .unwrap()
        .unwrap();
    let mut trees = Vec::new();
    for _ in 0..steps.len() + 3 + after {
        advance(cx, 150);
        trees.push(window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap());
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    {
        let c = calls.borrow();
        assert_eq!(c.shared.get("click.error"), None, "{steps:?}: a press threw");
        assert_eq!(c.shared.get("click.missing"), None, "{steps:?}: a control could not be found or pressed\n{}", trees.last().unwrap());
        assert_eq!(c.shared.get("click.done"), Some(&json!(steps.len())), "{steps:?}: not every step ran\n{}", trees.last().unwrap());
    }
    (trees, calls)
}

fn section_values(section: &str, account: Value) -> BTreeMap<String, Value> {
    let mut p = props();
    p["section"] = json!(section);
    let mut values = fixture(true, p, updates("current", "current"));
    values.insert("account".into(), account);
    values
}

fn signed_out() -> Value {
    account_value(&[], None)
}

fn cores(calls: &Rc<RefCell<Calls>>) -> Vec<Vec<String>> {
    calls.borrow().cores.clone()
}

fn count(calls: &Rc<RefCell<Calls>>, args: &[&str]) -> usize {
    calls.borrow().cores.iter().filter(|a| a.iter().map(String::as_str).eq(args.iter().copied())).count()
}

fn effects(calls: &Rc<RefCell<Calls>>, name: &str) -> Vec<Vec<Value>> {
    calls.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, a)| a.clone()).collect()
}

fn failed(stderr: &str) -> Value {
    json!({"code":1, "stdout":"", "stderr":stderr})
}


// Machines ------------------------------------------------------------------------------------------------------

// A machine on an older core (Update offered) and one waiting for a login, with `extra` replies.
fn machines(list: Value, extra: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    let mut replies = vec![("machine ls", core_ok(json!({ "machines": list })))];
    replies.extend_from_slice(extra);
    replies
}

fn two_machines() -> Value {
    json!([
        {"name":"old", "target":"me@old.lan", "state":"online", "version":"0.1.4"},
        {"name":"box", "target":"me@box.lan", "state":"needs_login", "version":"0.1.5"}
    ])
}

#[gpui::test]
fn machines_add_a_machine_opens_the_machine_add_mod(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for list in [json!([]), two_machines()] {
        let (_, calls) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list.clone(), &[]), &["st-m-add"], 0);
        assert_eq!(effects(&calls, "run"), [vec![json!("mod.open"), json!({"name":"machine-add"})]], "{list}");
        assert!(cores(&calls).iter().all(|a| a.first().map(String::as_str) != Some("machine") || a.get(1).map(String::as_str) == Some("ls")), "{list}: adding runs nothing itself: {:?}", cores(&calls));
    }
}

#[gpui::test]
fn machines_update_runs_machine_update_and_reports_the_new_version(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let ok = machines(two_machines(), &[("machine update old", core_ok(json!({"version":"0.1.5"})))]);
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &ok, &["st-m-update-old"], 0);
    assert!(trees[0].contains("\"st-m-update-old\"") && !trees[0].contains("\"st-m-update-box\""), "only the older core offers Update: {}", trees[0]);
    assert_eq!(count(&calls, &["machine", "update", "old"]), 1, "{:?}", cores(&calls));
    let last = trees.last().unwrap();
    assert!(last.contains("Updated old to h0x-core 0.1.5; its terminals kept running."), "{last}");
    assert!(count(&calls, &["machine", "ls", "--json"]) >= 2, "the list is read again after: {:?}", cores(&calls));
    // Pressed twice before it redraws: one update.
    let (_, calls) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &ok, &["st-m-update-old!!"], 0);
    assert_eq!(count(&calls, &["machine", "update", "old"]), 1, "{:?}", cores(&calls));
    // The core refuses: its message shows on the row and the button comes back.
    let refused = machines(two_machines(), &[("machine update old", failed("{\"error\":{\"message\":\"old is offline\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &refused, &["st-m-update-old"], 0);
    let last = trees.last().unwrap();
    assert!(last.contains("old is offline") && last.contains("\"st-m-update-old\""), "{last}");
    // An old core without the command: the failure is shown, never a crash or a silent nothing.
    let old = machines(two_machines(), &[("machine update old", json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'update'"}))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &old, &["st-m-update-old"], 0);
    let last = trees.last().unwrap();
    assert!(last.contains("Update h0x-core to manage machines.") && !last.contains("unrecognized subcommand"), "{last}");
}

// A refusal reads as a sentence: no "Error: " prefix from the exception, and an old core says to update.
#[gpui::test]
fn machines_a_failed_update_shows_the_message_without_an_error_prefix(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let refused = machines(two_machines(), &[("machine update old", failed("{\"error\":{\"message\":\"old is offline\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &refused, &["st-m-update-old"], 0);
    let last = trees.last().unwrap();
    assert!(last.contains("\"old is offline\"") && !last.contains("Error: old is offline"), "{last}");
}

#[gpui::test]
fn machines_an_old_core_without_machine_rm_says_to_update_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let old = machines(two_machines(), &[("machine rm old", json!({"code":2, "stdout":"", "stderr":"error: unrecognized subcommand 'rm'"}))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &old, &["st-m-rm-old", "st-m-confirm-old"], 0);
    let last = trees.last().unwrap();
    assert!(last.contains("Update h0x-core to manage machines.") && !last.contains("unrecognized subcommand"), "{last}");
}

#[gpui::test]
fn machines_rename_opens_the_editor_cancel_closes_it_and_save_renames(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = machines(two_machines(), &[("machine rename box", core_ok(json!({})))]);
    let values = || section_values("machines", signed_in());
    // Rename then Cancel: the editor goes and nothing runs.
    let (trees, calls) = clicking(cx, &staged, "frame/settings", values(), &[], &replies, &["st-m-rename-box", "st-m-cancel-box"], 0);
    assert!(trees.iter().any(|t| t.contains("\"st-m-save-box\"") && t.contains("New name (addresses using the old name stop working)")), "Rename opens the editor: {trees:?}");
    let last = trees.last().unwrap();
    assert!(!last.contains("\"st-m-save-box\"") && !last.contains("\"st-m-cancel-box\"") && last.contains("\"st-m-rename-box\""), "{last}");
    assert_eq!(count(&calls, &["machine", "rename", "box", "box"]), 0, "{:?}", cores(&calls));
    assert!(cores(&calls).iter().all(|a| a.get(1).map(String::as_str) != Some("rename")), "{:?}", cores(&calls));
    // Save with the name unchanged renames nothing.
    let (_, calls) = clicking(cx, &staged, "frame/settings", values(), &[], &replies, &["st-m-rename-box", "st-m-save-box"], 0);
    assert!(cores(&calls).iter().all(|a| a.get(1).map(String::as_str) != Some("rename")), "{:?}", cores(&calls));
    // A typed name (the input's change handler stores it) is sent as one argument, trimmed.
    let typed = "js:this.renameInput.set_value('  my box  '); this.machineEdit.name = this.renameInput.value()";
    let (trees, calls) = clicking(cx, &staged, "frame/settings", values(), &[], &replies, &["st-m-rename-box", typed, "st-m-save-box"], 0);
    assert_eq!(count(&calls, &["machine", "rename", "box", "my box"]), 1, "{:?}", cores(&calls));
    assert!(trees.last().unwrap().contains("Renamed box to my box."), "{}", trees.last().unwrap());
    // The core refuses the new name.
    let refused = machines(two_machines(), &[("machine rename box", failed("{\"error\":{\"message\":\"a machine named my box exists\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", values(), &[], &refused, &["st-m-rename-box", typed, "st-m-save-box"], 0);
    assert!(trees.last().unwrap().contains("a machine named my box exists"), "{}", trees.last().unwrap());
}

#[gpui::test]
fn machines_remove_asks_first_and_confirm_removes_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = machines(two_machines(), &[("machine rm old", core_ok(json!({})))]);
    let values = || section_values("machines", signed_in());
    let (trees, calls) = clicking(cx, &staged, "frame/settings", values(), &[], &replies, &["st-m-rm-old", "st-m-cancel-old"], 0);
    assert!(trees.iter().any(|t| t.contains("Remove old? Its terminals keep running there.") && t.contains("\"st-m-confirm-old\"")), "{trees:?}");
    assert!(!trees.last().unwrap().contains("\"st-m-confirm-old\""), "{}", trees.last().unwrap());
    assert_eq!(count(&calls, &["machine", "rm", "old"]), 0, "Cancel removes nothing: {:?}", cores(&calls));
    // Confirm pressed twice before it redraws: one removal, and the notice.
    let (trees, calls) = clicking(cx, &staged, "frame/settings", values(), &[], &replies, &["st-m-rm-old", "st-m-confirm-old!!"], 0);
    assert_eq!(count(&calls, &["machine", "rm", "old"]), 1, "{:?}", cores(&calls));
    assert!(trees.last().unwrap().contains("Removed old; its terminals keep running there."), "{}", trees.last().unwrap());
    // A refusal shows on the row.
    let refused = machines(two_machines(), &[("machine rm old", failed("{\"error\":{\"message\":\"old has live terminals\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", values(), &[], &refused, &["st-m-rm-old", "st-m-confirm-old"], 0);
    assert!(trees.last().unwrap().contains("old has live terminals"), "{}", trees.last().unwrap());
}

#[gpui::test]
fn machines_login_copy_puts_the_login_command_on_the_clipboard(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(two_machines(), &[]), &["st-m-login-copy-box"], 0);
    assert!(trees[0].contains("h0x-core machine login box") && id_line(&trees[0], "st-m-login-copy-box").contains(":on_click(fn)"), "{}", trees[0]);
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some("h0x-core machine login box".to_string()));
    assert!(trees.last().unwrap().contains("text \"Copied\""), "the button says so: {}", trees.last().unwrap());
    assert!(!trees.iter().any(|t| t.contains("\"st-m-login-copy-old\"")), "only a machine that needs a login offers it");
}

#[gpui::test]
fn machines_longest_name_keeps_every_button_and_the_whole_name(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = format!("build-{}-\u{e9}\u{4e16}", "x".repeat(56));
    let list = json!([{"name":long, "target":format!("me@{long}.example.com"), "state":"needs_login", "version":"0.1.4"}]);
    let rm = format!("st-m-rm-{long}");
    let confirm = format!("st-m-confirm-{long}");
    let replies = machines(list, &[("machine rm build-", core_ok(json!({})))]);
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &replies, &[&rm, &confirm], 0);
    let first = &trees[0];
    for id in ["st-m-update-", "st-m-rename-", "st-m-rm-", "st-m-login-copy-"] {
        assert!(first.contains(&format!("\"{id}{long}\"")), "{id}: {first}");
    }
    assert!(first.contains(&format!("text {long:?}")), "the whole name, never cut: {first}");
    assert!(first.contains(&format!("text \"h0x-core machine login {long}\"")), "{first}");
    assert_eq!(cores(&calls).iter().filter(|a| a.get(1).map(String::as_str) == Some("rm")).cloned().collect::<Vec<_>>(), [vec!["machine".to_string(), "rm".into(), long.clone()]]);
}

// The texts of a page, in order.
fn page_texts(tree: &str) -> Vec<String> {
    tree.lines().filter_map(|l| l.trim_start().strip_prefix("text ")).map(str::to_owned).collect()
}

// A machine's texts: its name and what follows, up to the next of `list`, or the Add button for the last.
fn machine_texts(tree: &str, list: &Value, name: &str) -> Vec<String> {
    let texts = page_texts(tree);
    let quoted = |s: &str| format!("{s:?}");
    let ends: Vec<String> = list.as_array().unwrap().iter().map(|m| quoted(m["name"].as_str().unwrap())).chain([quoted("Add a machine")]).collect();
    let at = texts.iter().position(|t| *t == quoted(name)).unwrap_or_else(|| panic!("no {name}: {tree}"));
    let len = texts[at + 1..].iter().position(|t| ends.contains(t)).unwrap_or_else(|| panic!("no end after {name}: {tree}"));
    texts[at..=at + len].to_vec()
}

// As h0x-core words `other_key` and `encryption_missing`, message and hint joined.
fn other_key(name: &str, add: &str) -> String {
    format!("{name} has another key than before, so it was not connected; if h0x-core was reinstalled there: `h0x-core machine rm {name}`, then `{add}`; otherwise someone may be in between")
}

fn encryption_missing(name: &str) -> String {
    format!("{name} runs an older h0x-core without the encryption used before; update h0x-core there: `h0x-core machine update {name}`; if it is not older, someone may be in between")
}

#[gpui::test]
fn machines_say_how_a_connection_is_encrypted_only_while_connected(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (mlkem, sntrup, classic) = ("mlkem768x25519-sha256", "sntrup761x25519-sha512@openssh.com", "curve25519-sha256");
    let hint = "Updating h0x-core there adds a quantum-safe key exchange.";
    // name, state, encryption, ssh_kex, the line
    let cases = [
        ("a1", "connected", json!("quantum-safe"), json!(mlkem), Some(format!("Quantum-safe key exchange · ssh: {mlkem}, quantum-safe"))),
        ("a2", "connected", json!("quantum-safe"), json!(sntrup), Some(format!("Quantum-safe key exchange · ssh: {sntrup}, quantum-safe"))),
        ("a3", "connected", json!("quantum-safe"), json!(classic), Some(format!("Quantum-safe key exchange · ssh: {classic}, standard"))),
        // Only the start of the name counts.
        ("a4", "connected", json!("quantum-safe"), json!("x-mlkem768"), Some("Quantum-safe key exchange · ssh: x-mlkem768, standard".into())),
        ("a5", "connected", json!("quantum-safe"), Value::Null, Some("Quantum-safe key exchange · ssh: not known".into())),
        ("b1", "connected", json!("ssh"), json!(sntrup), Some(format!("SSH only · ssh: {sntrup}, quantum-safe. {hint}"))),
        ("b2", "connected", json!("ssh"), json!(classic), Some(format!("SSH only · ssh: {classic}, standard. {hint}"))),
        ("b3", "connected", json!("ssh"), Value::Null, Some(format!("SSH only · ssh: not known. {hint}"))),
        // An older core, then the states without an open line.
        ("c1", "connected", Value::Null, Value::Null, None),
        ("c2", "connected", Value::Null, json!(mlkem), None),
        ("d1", "connecting", json!("quantum-safe"), json!(mlkem), None),
        ("d2", "unreachable", json!("ssh"), json!(classic), None),
        ("d3", "needs_update", json!("quantum-safe"), json!(mlkem), None),
        ("d4", "asleep", json!("quantum-safe"), json!(mlkem), None),
    ];
    // The fields are left out, not null, where a core does not know them.
    let list = Value::Array(
        cases
            .iter()
            .map(|(name, state, encryption, kex, _)| {
                let mut m = json!({"name":name, "target":"me@box.lan", "state":state, "version":"0.1.5"});
                for (field, value) in [("encryption", encryption), ("ssh_kex", kex)] {
                    if !value.is_null() {
                        m[field] = value.clone();
                    }
                }
                m
            })
            .collect(),
    );
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list.clone(), &[]), &["js:"], 0);
    let tree = trees.last().unwrap();
    for (name, state, _, _, line) in &cases {
        let status = format!("me@box.lan · {} · h0x-core 0.1.5", state.replace('_', " "));
        let want: Vec<String> = [Some(name.to_string()), Some(status), line.clone(), Some("Rename".into()), Some("Remove".into())].into_iter().flatten().map(|s| format!("{s:?}")).collect();
        assert_eq!(machine_texts(tree, &list, name), want, "{name} {state}");
    }
}

#[gpui::test]
fn machines_refused_for_their_key_or_layer_show_the_reason_and_copy_the_first_step(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (rm, update) = ("h0x-core machine rm box", "h0x-core machine update box");
    // The neighbour whose name starts the same is refused too and has its own command.
    let near = other_key("box2", "h0x-core machine add me@box2.lan --name box2");
    for (why, command) in [
        (other_key("box", "h0x-core machine add me@box.lan --name box"), rm),
        (other_key("box", "h0x-core machine add ssh://can@rohan:2222 --name box --session dev"), rm),
        (other_key("box", r"h0x-core machine add --via 'box.cmd '\''C:\a b'\''' --name box --session dev"), rm),
        (other_key("box", "h0x-core machine add --via '`which ssh` box.lan' --name box"), rm),
        (encryption_missing("box"), update),
    ] {
        let list = json!([
            {"name":"box", "target":"me@box.lan", "state":"unreachable", "version":"0.1.5", "why":why},
            {"name":"box2", "target":"me@box2.lan", "state":"unreachable", "version":"0.1.5", "why":near}
        ]);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list.clone(), &[]), &["st-m-why-copy-box"], 0);
        let row = |button: &str| ["box", "me@box.lan · unreachable · h0x-core 0.1.5", "Rename", "Remove", &why, command, button].map(|s| format!("{s:?}")).to_vec();
        let beside = ["box2", "me@box2.lan · unreachable · h0x-core 0.1.5", "Rename", "Remove", &near, "h0x-core machine rm box2", "Copy"].map(|s| format!("{s:?}")).to_vec();
        let last = trees.last().unwrap();
        assert_eq!(machine_texts(&trees[0], &list, "box"), row("Copy"), "{why}");
        assert_eq!(machine_texts(last, &list, "box"), row("Copied"), "{why}");
        assert_eq!(machine_texts(last, &list, "box2"), beside, "only the pressed button says so: {why}");
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(command), "{why}");
        assert!(cores(&calls).iter().all(|a| a.first().map(String::as_str) != Some("machine") || a.get(1).map(String::as_str) == Some("ls")), "Copy runs nothing: {:?}", cores(&calls));
    }
}

#[gpui::test]
fn machines_unreachable_for_any_other_reason_show_it_without_copy_and_no_empty_line(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let whys = [
        Some(json!("connection refused")),
        Some(json!("a different core answers there (\"new-id\")")),
        Some(json!("me@box.lan did not set up the encryption; update h0x-core on both computers")),
        Some(json!("run `sh other.sh` first")),
        Some(json!("`h0x-core machine rm m4`")),
        // A refusal for another name, one that starts the same, and one after other words.
        Some(json!(other_key("other", "h0x-core machine add other.lan --name other"))),
        Some(json!(encryption_missing("m62"))),
        Some(json!(format!("cannot reach it: {}", other_key("m7", "h0x-core machine add other.lan --name m7")))),
        Some(json!("C:\\Users\\me\\.ssh\\config line 3: bad option")),
        Some(json!("")),
        Some(Value::Null),
        None,
    ];
    let list = Value::Array(
        whys.iter()
            .enumerate()
            .map(|(i, why)| {
                let mut m = json!({"name":format!("m{i}"), "target":"me@box.lan", "state":"unreachable", "version":"0.1.5"});
                if let Some(why) = why {
                    m["why"] = why.clone();
                }
                m
            })
            .collect(),
    );
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list.clone(), &[]), &["js:"], 0);
    let tree = trees.last().unwrap();
    for (i, why) in whys.iter().enumerate() {
        let name = format!("m{i}");
        let why = why.as_ref().and_then(Value::as_str).filter(|w| !w.is_empty());
        let mut want = vec![name.as_str(), "me@box.lan · unreachable · h0x-core 0.1.5", "Rename", "Remove"];
        want.extend(why);
        assert_eq!(machine_texts(tree, &list, &name), want.iter().map(|s| format!("{s:?}")).collect::<Vec<_>>(), "{name}");
    }
    assert!(!tree.contains("st-m-why-copy-"), "{tree}");
}

// The hello tells the other side its name here, so its own error text can start like a refusal.
#[gpui::test]
fn machines_reason_with_another_command_never_puts_it_on_the_clipboard(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (why, command) in [
        ("box has another key than before; run `sh other.sh`", "h0x-core machine rm box"),
        ("box runs an older h0x-core; run `sh other.sh`", "h0x-core machine update box"),
    ] {
        let list = json!([{"name":"box", "target":"me@box.lan", "state":"unreachable", "version":"0.1.5", "why":why}]);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list.clone(), &[]), &["st-m-why-copy-box"], 0);
        // The one Copy on the row is for the app's own command.
        let row = ["box", "me@box.lan · unreachable · h0x-core 0.1.5", "Rename", "Remove", why, command, "Copy"].map(|s| format!("{s:?}"));
        assert_eq!(machine_texts(&trees[0], &list, "box"), row, "{why}");
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some(command), "{why}");
    }
}

#[gpui::test]
fn machines_longest_name_target_and_reason_wrap_and_stay_on_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = format!("build-{}-\u{e9}\u{4e16}", "x".repeat(56));
    let up = format!("up-{long}");
    let away = format!("away-{long}");
    let target = format!("me@{}.example.com", "very-long-host".repeat(16));
    let kex = format!("mlkem768{}", "x".repeat(200));
    let add = format!("h0x-core machine add {target} --name {long}");
    let why = other_key(&long, &add);
    let other = "y".repeat(500);
    let list = json!([
        {"name":long, "target":target, "state":"unreachable", "version":"0.1.4", "why":why},
        {"name":up, "target":target, "state":"connected", "version":"0.1.4", "encryption":"ssh", "ssh_kex":kex},
        {"name":away, "target":target, "state":"unreachable", "version":"0.1.4", "why":other}
    ]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("machines", signed_in()), &[], &machines(list, &[]), &["js:"], 0);
    let tree = trees.last().unwrap();
    let lines: Vec<&str> = tree.lines().collect();
    let depth = |l: &str| l.len() - l.trim_start().len();
    // What holds a text, the nearest first, up to the scrolling page.
    let holders = |text: &str| {
        let want = format!("text {text:?}");
        let at = lines.iter().position(|l| l.trim_start() == want).unwrap_or_else(|| panic!("no {want}: {tree}"));
        let mut found: Vec<&str> = Vec::new();
        for l in lines[..at].iter().rev() {
            if depth(l) < depth(found.last().unwrap_or(&lines[at])) {
                if l.contains("\"st-body\"") {
                    return found;
                }
                found.push(l);
            }
        }
        panic!("{want} is not on the page: {tree}")
    };
    let status = |state: &str| format!("{target} · {state} · h0x-core 0.1.4");
    let layer = format!("SSH only · ssh: {kex}, quantum-safe. Updating h0x-core there adds a quantum-safe key exchange.");
    // Whether the text shares its row with buttons, so must give way to them.
    for (text, beside) in [
        (long.clone(), true),
        (status("unreachable"), true),
        (up.clone(), true),
        (status("connected"), true),
        (layer, true),
        (format!("h0x-core machine rm {long}"), true),
        (why, false),
        (other, false),
    ] {
        let held = holders(&text);
        for l in &held {
            for cut in [".truncate", ".text_ellipsis", ".overflow_hidden", ".overflow_x", ".line_clamp", ".whitespace_nowrap", ".h[Number("] {
                assert!(!l.contains(cut), "{cut} cuts {text:?}: {l}");
            }
        }
        if beside {
            assert!(held.iter().take(2).any(|l| l.contains(".flex_1") && l.contains(".min_w[Number(0.0)]")), "it gives way, not the buttons: {text:?}: {held:?}");
        } else {
            assert!(held[0].contains(".w_full"), "it wraps at the page's width: {}", held[0]);
        }
    }
    for id in [format!("st-m-why-copy-{long}"), format!("st-m-rm-{long}"), format!("st-m-rm-{up}"), format!("st-m-rm-{away}")] {
        assert!(id_line(tree, &id).contains(":on_click(fn)"), "{id}: {tree}");
    }
}

// Remote --------------------------------------------------------------------------------------------------------

fn phone(id: &str, label: &str) -> Value {
    json!({"id":id, "label":label, "transport":"telegram", "user_id":"42", "paired_at_ms":1700000000000i64})
}

fn remote(identities: Value, locked: bool, token: &str, terminals: Value, extra: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    let mut replies = remote_replies(bridge_ls(identities, locked, token), terminals);
    replies.extend_from_slice(extra);
    replies
}

#[gpui::test]
fn remote_lock_and_unlock_send_their_verb_once_and_read_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (locked, verb, label) in [(false, "lock", "Lock"), (true, "unlock", "Unlock")] {
        let replies = remote(json!([phone("i1", "My phone")]), locked, "set", json!([]), &[("bridge lock", core_ok(json!({}))), ("bridge unlock", core_ok(json!({})))]);
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-lock!!"], 0);
        assert!(id_line(&trees[0], "st-r-lock").contains(":on_click(fn)") && trees[0].contains(&format!("text {label:?}")), "{label}: {}", trees[0]);
        assert_eq!(count(&calls, &["bridge", verb]), 1, "{label}: one press while busy: {:?}", cores(&calls));
        assert_eq!(count(&calls, &["bridge", if locked { "lock" } else { "unlock" }]), 0, "{label}");
        assert!(count(&calls, &["bridge", "ls", "--json"]) >= 2, "{label}: the status is read again: {:?}", cores(&calls));
    }
    // An old core without the verb says to update.
    let old = remote(json!([]), false, "set", json!([]), &[("bridge lock", failed("error: unrecognized subcommand 'lock'"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &old, &["st-r-lock"], 0);
    assert!(trees.last().unwrap().contains("Update h0x-core to use remote control."), "{}", trees.last().unwrap());
}

#[gpui::test]
fn remote_remove_unpairs_that_device_by_id_as_one_argument(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = format!("Pixel 9 Pro of {} \u{1f4f1}", "a very long owner name ".repeat(8));
    let ids = json!([phone("i1", "My phone"), phone("id with space", &long)]);
    let replies = remote(ids, false, "set", json!([]), &[("bridge unpair", core_ok(json!({})))]);
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-unpair-id with space"], 0);
    assert_eq!(count(&calls, &["bridge", "unpair", "id with space"]), 1, "{:?}", cores(&calls));
    assert_eq!(count(&calls, &["bridge", "unpair", "i1"]), 0, "{:?}", cores(&calls));
    assert!(trees[0].contains(&format!("text {long:?}")), "the longest label whole: {}", trees[0]);
    // The core refuses: the page says why.
    let refused = remote(json!([phone("i1", "My phone")]), false, "set", json!([]), &[("bridge unpair", failed("{\"error\":{\"message\":\"no identity i1\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &refused, &["st-r-unpair-i1"], 0);
    assert!(trees.last().unwrap().contains("no identity i1"), "{}", trees.last().unwrap());
}

#[gpui::test]
fn remote_pairing_buttons_open_the_two_telegram_links_and_new_code_makes_another(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let pair = ["bridge", "pair", "--transport", "telegram", "--link", "--json"];
    let go = |cx: &mut TestAppContext, account: Value, replies: &[(&str, Value)], steps: &[&str]| clicking(cx, &staged, "frame/settings", section_values("remote", account), &[], replies, steps, 0);
    let on = telegram_replies(json!([]), "set", bot_terminal(false));
    let (trees, calls) = go(cx, signed_in(), &on, &["st-r-pair", "st-r-tg-open", "st-r-pair"]);
    assert_eq!(count(&calls, &pair), 2, "a code, then New code: {:?}", cores(&calls));
    assert_eq!(effects(&calls, "openLink"), [vec![json!(TG_LINK)]]);
    assert!(starts(&calls).is_empty(), "the running bot is left alone: {:?}", cores(&calls));
    let last = trees.last().unwrap();
    assert!(last.contains("\"st-r-tg-qr\"") && !last.contains("that link is not allowed"), "{last}");
    // A stopped bot is started first; one that does not start gives no code.
    let off = telegram_replies(json!([]), "set", json!([]));
    let (_, calls) = go(cx, signed_in(), &off, &["st-r-pair"]);
    let at = |verb: &str, n: usize| cores(&calls).iter().position(|a| a.get(n).map(String::as_str) == Some(verb));
    assert!(at("run", 0).is_some() && at("run", 0) < at("pair", 1), "{:?}", cores(&calls));
    let mut broken = off.clone();
    broken.retain(|(k, _)| *k != "read h0x-bridge-telegram");
    broken.push(("run", core_error("spawn_failed")));
    let (trees, calls) = go(cx, signed_in(), &broken, &["st-r-pair"]);
    assert_eq!(count(&calls, &pair), 0, "{:?}", cores(&calls));
    assert!(trees.last().unwrap().contains("The token is saved, but the bot didn't start: fixture spawn_failed"), "{}", trees.last().unwrap());
    // The core makes no code: the reason is on the card.
    let mut refused = on.clone();
    refused.push(("bridge pair --transport telegram --link", core_error("unavailable")));
    let (trees, _) = go(cx, signed_in(), &refused, &["st-r-pair"]);
    assert!(trees.last().unwrap().contains("fixture unavailable") && !trees.last().unwrap().contains("\"st-r-tg-qr\""), "{}", trees.last().unwrap());
    // Signed out: the button is there but does nothing.
    let (_, calls) = go(cx, account_value(&[], None), &on, &["none:st-r-pair"]);
    assert_eq!(count(&calls, &pair), 0);
    let (_, calls) = go(cx, signed_in(), &telegram_replies(json!([]), "unset", json!([])), &["st-r-botfather"]);
    assert_eq!(effects(&calls, "openLink"), [vec![json!("https://t.me/BotFather?text=%2Fnewbot")]]);
}

#[gpui::test]
fn remote_an_old_core_asks_for_an_update_and_keeps_the_typed_pair_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let update = "Update h0x-core to set up Telegram here.";
    let mut old = telegram_replies(json!([]), "set", bot_terminal(false));
    old.push(("bridge telegram token --check --json", failed("error: unexpected argument '--check' found")));
    old.push(("bridge pair --transport telegram --json", core_ok(json!({"code":"AB12CD", "expires_ms":4102444800000i64}))));
    // The core before `--link`, by its own words for it; the first press finds out, the second makes the typed code.
    for words in ["error: unexpected argument '--link' found", "{\"error\":{\"message\":\"--link needs --transport web\"}}"] {
        old.push(("bridge pair --transport telegram --link", failed(words)));
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &old, &["st-r-pair", "st-r-pair", "st-r-pair-copy"], 0);
        assert_eq!(count(&calls, &["bridge", "pair", "--transport", "telegram", "--json"]), 1, "{words}: {:?}", cores(&calls));
        let last = trees.last().unwrap();
        assert!(last.contains(update) && last.contains("text \"/pair AB12CD\"") && !last.contains(words), "{words}: {last}");
        assert_eq!(effects(&calls, "copyText"), [vec![json!("/pair AB12CD")]], "{words}");
    }
    // Without a saved token the update is all there is to do.
    old.push(("bridge ls", bridge_ls(json!([]), false, "unset")));
    let token = "js:this.tokenInput.set_value('1:abcdefghij_-CDEFGHIJ'); this.tokenAt = 0; this.saveToken(cx, true)";
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &old, &[token, "none:st-r-pair"], 0);
    let last = trees.last().unwrap();
    assert!(last.contains(update) && last.contains("Not set up") && !last.contains("unexpected argument"), "{last}");
    assert!(starts(&calls).is_empty(), "{:?}", cores(&calls));
}

#[gpui::test]
fn remote_change_token_opens_the_steps_keep_closes_them_and_how_to_use_toggles_the_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = telegram_replies(json!([phone("i1", "My phone")]), "set", bot_terminal(false));
    let steps = ["st-r-token-change", "st-r-token-keep", "st-r-help", "st-r-help"];
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &steps, 0);
    assert!(trees[0].contains("Bot token \u{2713} saved") && trees[0].contains("text \"Pair another\"") && !trees[0].contains("1. Create your bot"), "{}", trees[0]);
    let opened = trees.iter().find(|t| t.contains("2. Paste the token")).unwrap_or_else(|| panic!("Change opens the field: {trees:?}"));
    assert!(!opened.contains("\"st-r-token-change\"") && opened.contains("text \"Keep the old token\""), "{opened}");
    assert!(trees.iter().any(|t| t.contains("text \"/sessions\"") && t.contains("Hide how to use")), "How to use shows the commands: {trees:?}");
    let last = trees.last().unwrap();
    assert!(!last.contains("text \"/sessions\"") && last.contains("text \"How to use\""), "pressed again it hides them: {last}");
    assert!(last.contains("\"st-r-token-change\"") && !last.contains("2. Paste the token"), "the old token is kept: {last}");
    assert!(calls.borrow().writes.is_empty() && cores(&calls).iter().all(|a| a.get(1).map(String::as_str) != Some("telegram")), "no token is sent: {:?}", cores(&calls));
    assert!(cores(&calls).iter().all(|a| !["kill", "rm", "run"].contains(&a[0].as_str())), "the bot runs on: {:?}", cores(&calls));
}

#[gpui::test]
fn remote_stop_bot_kills_the_telegram_bridge_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let bot = json!([{"name":"h0x-bridge-telegram", "state":"live", "argv":["h0x-core", "bridge", "run"]}]);
    let replies = remote(json!([]), false, "set", bot.clone(), &[("kill h0x-bridge-telegram", core_ok(json!({})))]);
    let (_, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-bot-stop!!"], 0);
    assert_eq!(count(&calls, &["kill", "h0x-bridge-telegram"]), 1, "{:?}", cores(&calls));
    let refused = remote(json!([]), false, "set", bot, &[("kill h0x-bridge-telegram", failed("{\"error\":{\"message\":\"no such terminal\"}}"))]);
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &refused, &["st-r-bot-stop"], 0);
    assert!(trees.last().unwrap().contains("no such terminal"), "{}", trees.last().unwrap());
}

// The four ways to reach the web panel: each choice is pressed, then Start, which must carry that choice.
#[gpui::test]
fn remote_reach_choices_pick_what_start_sends(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote(json!([]), false, "set", json!([]), &[("run", core_ok(json!({})))]);
    for (choice, hint, want) in [
        ("lan", None, vec!["--lan"]),
        ("tailscale", Some("Your phone needs Tailscale on the same account."), vec!["--tailscale"]),
        ("tunnel", Some("Traffic passes through Cloudflare."), vec!["--tunnel", "--for"]),
    ] {
        let id = format!("st-r-reach-{choice}");
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &[&id, "st-r-web-start"], 0);
        if let Some(hint) = hint {
            assert!(trees.iter().any(|t| t.contains(hint)), "{choice}: {trees:?}");
        }
        let started = starts(&calls);
        assert_eq!(started.len(), 1, "{choice}: {started:?}");
        let argv = &started[0];
        assert!(argv.windows(2).any(|w| w == ["web", "--json"]), "{choice}: {argv:?}");
        for flag in &want {
            assert!(argv.iter().any(|a| a == flag), "{choice}: {flag} in {argv:?}");
        }
        for other in ["--lan", "--tailscale", "--tunnel", "--via"] {
            assert_eq!(argv.iter().any(|a| a == other), want.contains(&other), "{choice}: {other} in {argv:?}");
        }
    }
}

// Through my VPS: the machine buttons pick `--via`; the typed host goes with it; nothing picked starts nothing.
#[gpui::test]
fn remote_via_machine_buttons_pick_the_machine_start_sends(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = json!([{"name":"remote", "state":"online"}, {"name":"cloud", "state":"online"}]);
    let replies = remote(json!([]), false, "set", json!([]), &[("run", core_ok(json!({}))), ("machine ls", core_ok(json!({ "machines": list })))]);
    let host = "js:this.publicHost.set_value('vps.example.com')";
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-reach-vps", "st-r-via-cloud", host, "st-r-web-start"], 0);
    assert!(trees.iter().any(|t| t.contains("text \"\u{25c9} cloud\"") && t.contains("text \"\u{25cb} remote\"")), "the pick is marked: {trees:?}");
    let started = starts(&calls);
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(started[0].windows(2).any(|w| w == ["--via", "cloud"]) && started[0].windows(2).any(|w| w == ["--public-host", "vps.example.com"]), "{:?}", started[0]);
    // No machine picked: Start says what is missing and runs nothing.
    let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-reach-vps", host, "st-r-web-start"], 0);
    assert!(starts(&calls).is_empty(), "{:?}", cores(&calls));
    assert!(trees.last().unwrap().contains("Pick a machine and type its public host."), "{}", trees.last().unwrap());
}

// The longest machine name on a via button: the whole name shows, and the row of machine buttons can wrap or
// shrink, so a long name never pushes the other machines off the page.
#[gpui::test]
fn remote_via_buttons_with_the_longest_machine_names_stay_on_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let a = format!("a{}", "-very-long-machine-name".repeat(3));
    let b = format!("b{}", "-very-long-machine-name".repeat(3));
    let list = json!([{"name":a, "state":"online"}, {"name":b, "state":"online"}]);
    let replies = remote(json!([]), false, "set", json!([]), &[("machine ls", core_ok(json!({ "machines": list })))]);
    let via_b = format!("st-r-via-{b}");
    let (trees, _) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-reach-vps", &via_b], 0);
    let last = trees.last().unwrap();
    assert!(last.contains(&format!("text \"\u{25c9} {b}\"")) && last.contains(&format!("text \"\u{25cb} {a}\"")), "{last}");
    let lines: Vec<&str> = last.lines().collect();
    let at = lines.iter().position(|l| l.contains(&format!("\"st-r-via-{a}\""))).unwrap();
    let depth = |l: &str| l.len() - l.trim_start().len();
    let row = lines[..at].iter().rev().find(|l| depth(l) < depth(lines[at])).unwrap();
    let button = lines[at];
    assert!(
        row.contains(".flex_wrap") || (button.contains(".min_w[Number(0.0)]") && (button.contains(".truncate") || button.contains(".overflow_hidden"))),
        "two long machine names side by side overflow the page: the row neither wraps nor lets a button shrink.\nrow: {row}\nbutton: {button}"
    );
}

#[gpui::test]
fn remote_pairing_view_reach_choices_pick_what_start_and_show_qr_sends(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = remote(json!([]), false, "set", json!([]), &[("run", core_ok(json!({})))]);
    for (choice, flag) in [("lan", "--lan"), ("tailscale", "--tailscale"), ("tunnel", "--tunnel")] {
        let id = format!("st-r-pair-reach-{choice}");
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &["st-r-pair-phone", &id, "st-r-pair-start"], 0);
        assert!(trees.iter().any(|t| t.contains("\"st-r-pair-reach-lan\"")), "{choice}: the pairing view: {trees:?}");
        let started = starts(&calls);
        assert_eq!(started.len(), 1, "{choice}: {started:?}");
        assert!(started[0].iter().any(|a| a == flag), "{choice}: {:?}", started[0]);
        assert!(!started[0].iter().any(|a| a == "--via"), "{choice}: {:?}", started[0]);
    }
}

// "Through my server" in the pairing view, too: what is missing is said, and the choice never falls back to Wi-Fi.
#[gpui::test]
fn remote_through_my_server_in_the_pairing_view_says_what_is_missing_and_stays_chosen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let host = "js:this.publicHost.set_value(' vps.example.com ')";
    let run = |cx: &mut TestAppContext, machines: Value, picks: &[&str]| {
        let replies = remote(json!([]), false, "set", json!([]), &[("run", core_ok(json!({}))), ("machine ls", core_ok(json!({ "machines": machines })))]);
        let steps = [&["st-r-pair-phone", "st-r-pair-reach-vps"][..], picks, &["st-r-pair-start"]].concat();
        // Long enough for the page to read everything again.
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &steps, 24);
        let last = trees.last().unwrap().clone();
        let at = last.lines().position(|l| l.contains("\"st-r-pair-reach-vps\"")).unwrap_or_else(|| panic!("{last}"));
        assert!(last.lines().skip(at).take(3).any(|l| l.contains('\u{25c9}')), "{picks:?}: still chosen: {last}");
        (last, starts(&calls))
    };
    let cloud = json!([{"name":"cloud", "state":"online"}]);
    for (machines, picks) in [(cloud.clone(), vec![]), (cloud.clone(), vec!["st-r-via-cloud"]), (cloud.clone(), vec![host]), (json!([]), vec![host])] {
        let (last, started) = run(cx, machines.clone(), &picks);
        assert!(last.contains("Pick a machine and type its public host."), "{picks:?}: {last}");
        assert_eq!(last.contains("Add a machine first (Machines page)."), machines == json!([]), "{picks:?}: {last}");
        assert!(started.is_empty(), "{picks:?}: {started:?}");
    }
    let (last, started) = run(cx, cloud, &["st-r-via-cloud", host]);
    assert!(!last.contains("Pick a machine"), "{last}");
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(started[0].ends_with(&["web", "--json", "--via", "cloud", "--public-host", "vps.example.com"].map(String::from)), "{started:?}");
}

// Browser login: Reset and Turn off each ask first; Cancel takes the question away and changes nothing.
#[gpui::test]
fn remote_login_reset_and_turn_off_ask_first_and_cancel_changes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote(json!([]), false, "set", json!([]), &[]);
    replies.retain(|(k, _)| *k != "bridge login status");
    replies.push(("bridge login status", login_status(true, Some("vijay"), 3)));
    for (ask, question) in [
        ("st-r-login-reset", "Reset? The password, the authenticator code and the recovery codes change"),
        ("st-r-login-off", "Turn off browser login? Every browser signed in this way is signed out."),
    ] {
        let (trees, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies, &[ask, "st-r-login-ask-no"], 0);
        assert!(trees.iter().any(|t| t.contains(question) && t.contains("\"st-r-login-ask-no\"")), "{ask}: {trees:?}");
        let last = trees.last().unwrap();
        assert!(!last.contains(question) && !last.contains("\"st-r-login-ask\""), "{ask}: {last}");
        assert!(cores(&calls).iter().all(|a| a.get(2).map(String::as_str) != Some("set") && a.get(2).map(String::as_str) != Some("off")), "{ask}: {:?}", cores(&calls));
        // Signed out, both are shown but inert.
        let (_, calls) = clicking(cx, &staged, "frame/settings", section_values("remote", signed_out()), &[], &replies, &[&format!("none:{ask}")], 0);
        assert!(cores(&calls).iter().all(|a| a.get(2).map(String::as_str) != Some("set") && a.get(2).map(String::as_str) != Some("off")), "{ask}");
    }
}

#[gpui::test]
fn remote_login_secrets_copy_buttons_copy_exactly_what_is_shown(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut replies = remote(json!([]), false, "set", json!([]), &[("bridge login set", login_set_reply())]);
    replies.retain(|(k, _)| *k != "bridge login status");
    replies.push(("bridge login status", login_status(false, None, 0)));
    let user = "js:this.loginInput.set_value('vijay')";
    let (trees, calls) = clicking(
        cx, &staged, "frame/settings", section_values("remote", signed_in()), &[], &replies,
        &[user, "st-r-login-generate", "st-r-login-password-copy", "st-r-login-otpauth-copy"], 0,
    );
    assert!(trees.last().unwrap().contains("\"st-r-login-shown\""), "{}", trees.last().unwrap());
    assert_eq!(
        effects(&calls, "copyText"),
        [vec![json!("abcde-fghjk-mnpqr-stuvw")], vec![json!("otpauth://totp/HyperOx:vijay?secret=JBSWY3DPEHPK3PXP&issuer=HyperOx")]]
    );
    assert_eq!(effects(&calls, "notify").iter().filter(|n| n[0]["title"] == "Copied").count(), 2, "{:?}", effects(&calls, "notify"));
}

// Security ------------------------------------------------------------------------------------------------------

fn security(file: Option<&str>, extra: &[(&'static str, Value)]) -> (Vec<(&'static str, Value)>, Vec<(&'static str, String)>) {
    let mut replies = vec![("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[]})))];
    replies.retain(|(k, _)| !extra.iter().any(|(e, _)| e == k));
    replies.extend_from_slice(extra);
    if !replies.iter().any(|(k, _)| k.starts_with("skills")) {
        replies.push(("skills report", skills_report(json!([]), "none", json!([]), json!([]))));
    }
    (replies, file.map(|f| (CORE_CONFIG, f.to_string())).into_iter().collect())
}

fn security_click(cx: &mut TestAppContext, staged: &Staged, file: Option<&str>, extra: &[(&'static str, Value)], steps: &[&str]) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let (replies, files) = security(file, extra);
    let files: Vec<(&str, &str)> = files.iter().map(|(k, v)| (*k, v.as_str())).collect();
    clicking(cx, staged, "frame/settings", section_values("security", signed_in()), &files, &replies, steps, 0)
}

#[gpui::test]
fn security_safe_agents_and_block_switches_write_the_mode_on_each_click(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (file, id, after) in [
        (ENTERPRISE.to_string(), "st-sec-safe", format!("safe_agents = \"log\"\n{ENTERPRISE}")),
        (format!("{ENTERPRISE}safe_agents = \"log\"\n"), "st-sec-safe", ENTERPRISE.to_string()),
        (format!("{ENTERPRISE}safe_agents = \"log\"\n"), "st-sec-block", format!("{ENTERPRISE}safe_agents = \"block\"\n")),
        (format!("{ENTERPRISE}safe_agents = \"block\"\n"), "st-sec-block", format!("{ENTERPRISE}safe_agents = \"log\"\n")),
    ] {
        let (_, calls) = security_click(cx, &staged, Some(&file), &[], &[id]);
        assert_eq!(calls.borrow().writes, [(CORE_CONFIG.to_string(), after)], "{id} on {file:?}");
    }
    // Safe agents off: Block is drawn but cannot be pressed.
    let (_, calls) = security_click(cx, &staged, Some(ENTERPRISE), &[], &["none:st-sec-block"]);
    assert!(calls.borrow().writes.is_empty(), "{:?}", calls.borrow().writes);
}

#[gpui::test]
fn security_install_runs_safe_install_once_and_shows_a_failure(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let missing = [("safe status", safe_status(false, Value::Null)), ("safe install", core_ok(json!({})))];
    let (trees, calls) = security_click(cx, &staged, Some(ENTERPRISE), &missing, &["st-sec-install!!"]);
    assert_eq!(safe_calls(&calls, "install"), 1, "{:?}", cores(&calls));
    assert!(safe_calls(&calls, "status") >= 2, "the status is read again: {:?}", cores(&calls));
    assert!(trees[0].contains("text \"Install\""), "{}", trees[0]);
    let lines: Vec<&str> = trees[0].lines().collect();
    let at = lines.iter().position(|l| l.contains("\"st-sec-install\"")).unwrap();
    let indent = |l: &str| l.len() - l.trim_start().len();
    let parent = lines[..at].iter().rev().find(|&&l| indent(l) < indent(lines[at])).unwrap();
    assert!(parent.trim_start().starts_with("h_flex"), "in a row it keeps its own width: {parent}");
    let refused = [("safe status", safe_status(false, Value::Null)), ("safe install", failed("downloading uv\nno space left on device\n"))];
    let (trees, _) = security_click(cx, &staged, Some(ENTERPRISE), &refused, &["st-sec-install"]);
    let last = trees.last().unwrap();
    assert!(last.contains("no space left on device") && last.contains("\"st-sec-install\""), "{last}");
}

#[gpui::test]
fn security_refresh_reads_the_status_and_activity_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = security_click(cx, &staged, Some(ENTERPRISE), &[], &["st-sec-refresh!!"]);
    assert_eq!(safe_calls(&calls, "status"), 2, "opening reads once, the press once more (twice in a frame is one): {:?}", cores(&calls));
    assert_eq!(safe_calls(&calls, "calls"), 2, "{:?}", cores(&calls));
    // The activity can no longer be read after a refresh: the page says so.
    let unreadable = [("safe calls", failed("disk error"))];
    let (trees, _) = security_click(cx, &staged, Some(ENTERPRISE), &unreadable, &["st-sec-refresh"]);
    assert!(trees.last().unwrap().contains("Could not read the activity.") && trees.last().unwrap().contains("\"st-sec-refresh\""), "{}", trees.last().unwrap());
}

// Profile > Agent security ---------------------------------------------------------------------------------------

fn profile(mode: Option<&str>, label: Option<&str>, extra: &[(&'static str, Value)]) -> (BTreeMap<String, Value>, Vec<(&'static str, Value)>, Vec<(&'static str, String)>) {
    let mut values = section_values("profile", signed_in());
    if let Some(label) = label {
        values.get_mut("terminals").unwrap()[0]["labels"] = json!({"h0x.session": label});
    }
    let mut replies = vec![("safe status", safe_status(true, Value::Null)), ("safe calls", core_ok(json!({"calls":[], "counts":{"block":0, "flag":0, "warn":0}})))];
    replies.extend_from_slice(extra);
    replies.push(("skills report", skills_report(json!([]), "none", json!([]), json!([]))));
    (values, replies, mode.map(|m| (CORE_CONFIG, format!("safe_agents = \"{m}\"\n"))).into_iter().collect())
}

fn profile_click(cx: &mut TestAppContext, staged: &Staged, mode: Option<&str>, label: Option<&str>, extra: &[(&'static str, Value)], steps: &[&str]) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let (values, replies, files) = profile(mode, label, extra);
    let files: Vec<(&str, &str)> = files.iter().map(|(k, v)| (*k, v.as_str())).collect();
    clicking(cx, staged, "frame/settings", values, &files, &replies, steps, 0)
}

#[gpui::test]
fn profile_security_open_security_goes_to_the_security_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Safe agents off: the card points to Security.
    let (trees, _) = profile_click(cx, &staged, None, None, &[], &["st-prof-sec-settings"]);
    assert!(trees[0].contains("Safe agents is off or not installed."), "{}", trees[0]);
    let last = trees.last().unwrap();
    assert!(last.contains("\"st-sec-safe\"") && !last.contains("\"st-prof-sec\""), "{last}");
    // A review on a computer without the tool: the error points to Security too.
    let missing = [("safe review", core_error("unavailable"))];
    let (trees, calls) = profile_click(cx, &staged, Some("log"), Some("claude:abc"), &missing, &["st-prof-rv-review", "st-prof-rv-settings"]);
    assert_eq!(count(&calls, &["safe", "review", "--session=abc", "--cwd=/fixture/project", "--json"]), 1, "{:?}", cores(&calls));
    assert!(trees.iter().any(|t| t.contains("Safe agents is not installed")), "{trees:?}");
    assert!(trees.last().unwrap().contains("\"st-sec-safe\""), "{}", trees.last().unwrap());
}

#[gpui::test]
fn profile_session_buttons_are_absent_for_a_remote_terminal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (mut values, replies, files) = profile(Some("log"), Some("claude:abc"), &[]);
    values.get_mut("terminals").unwrap()[0]["address"] = json!("remote/t1");
    values.get_mut("focused").unwrap()["terminal"] = json!("remote/t1");
    let files: Vec<(&str, &str)> = files.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (trees, calls) = clicking(cx, &staged, "frame/settings", values, &files, &replies, &["none:st-prof-rv-review", "none:st-prof-rv-scrub"], 0);
    assert!(trees.last().unwrap().contains("Session review works on this computer's terminals only."), "{}", trees.last().unwrap());
    assert_eq!((safe_calls(&calls, "review"), safe_calls(&calls, "scrub")), (0, 0));
}

// The win98 mod --------------------------------------------------------------------------------------------------

// The populated fixture with the win98 `role` props merged over the shared ones (overlay "o1", pane "p1").
fn win98(role: Value) -> BTreeMap<String, Value> {
    let mut p = props();
    for (k, v) in role.as_object().unwrap() {
        p[k] = v.clone();
    }
    fixture(true, p, updates("current", "current"))
}

fn win98_click(cx: &mut TestAppContext, staged: &Staged, values: BTreeMap<String, Value>, replies: &[(&str, Value)], steps: &[&str]) -> (Vec<String>, Rc<RefCell<Calls>>) {
    clicking(cx, staged, "mods/win98", values, &[], replies, steps, 0)
}

// Every `run` as [command, args], without the layout fitting the taskbar does on its own.
fn runs(calls: &Rc<RefCell<Calls>>) -> Vec<Value> {
    effects(calls, "run").into_iter().map(Value::Array).filter(|r| !r[0].as_str().unwrap().starts_with("layout.")).collect()
}

// The props of every overlay opened.
fn opened(calls: &Rc<RefCell<Calls>>) -> Vec<Value> {
    effects(calls, "openOverlay").into_iter().map(|a| a[0]["props"].clone()).collect()
}

fn shared(calls: &Rc<RefCell<Calls>>, key: &str) -> Option<Value> {
    calls.borrow().shared.get(key).cloned()
}

fn closes(calls: &Rc<RefCell<Calls>>) -> usize {
    effects(calls, "closeOverlay").len()
}

const OPEN: &str = "js:globalThis.__shared('win98.apps', { mines: 'open', sol: 'open' })";

#[gpui::test]
fn win98_desktop_icons_open_what_they_name_and_the_desktop_clears_the_selection(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, dialog) in [("dk-computer", "mycomputer"), ("dk-bin", "bin"), ("dk-net", "network")] {
        let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"desktop"})), &[], &[id]);
        assert_eq!(opened(&calls).iter().filter(|p| p["role"] == "dialog").map(|p| p["kind"].clone()).collect::<Vec<_>>(), [json!(dialog)], "{id}");
    }
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"desktop"})), &[], &["dk-s2"]);
    assert_eq!(runs(&calls), [json!(["space.select", {"id":"s2"}])]);
    for (id, game) in [("dk-mines", "mines"), ("dk-sol", "sol")] {
        let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"desktop"})), &[], &[id]);
        assert_eq!(shared(&calls, "win98.apps"), Some(json!({ game: "open" })), "{id}");
    }
    // A press selects its icon (the dark highlight); a press on the empty desktop clears it again.
    let highlight = ".bg[Str(\"#00008060\")]";
    let (trees, _) = win98_click(cx, &staged, win98(json!({"role":"desktop"})), &[], &["dk-bin", "desktop"]);
    let counts: Vec<usize> = trees.iter().map(|t| t.matches(highlight).count()).collect();
    assert_eq!((counts[0], counts.iter().copied().max().unwrap(), *counts.last().unwrap()), (1, 2, 1), "the shown space, then the bin too, then the space only: {counts:?}");
    // The longest space name: shown whole under its icon, in a column of bounded width.
    let long = format!("{} end", "A space with a very long name ".repeat(6));
    let mut values = win98(json!({"role":"desktop"}));
    values.get_mut("spaces").unwrap()[1]["name"] = json!(long);
    let (trees, calls) = win98_click(cx, &staged, values, &[], &["dk-s2"]);
    assert_eq!(runs(&calls), [json!(["space.select", {"id":"s2"}])]);
    let lines: Vec<&str> = trees[0].lines().collect();
    let at = lines.iter().position(|l| l.contains(&format!("text {long:?}"))).unwrap_or_else(|| panic!("{}", trees[0]));
    assert!(lines[..at].iter().rev().take(2).any(|l| l.contains(".max_w[")), "the label cannot widen the column: {}", lines[at - 1]);
}

#[gpui::test]
fn win98_taskbar_quick_launch_tray_clock_tabs_and_start_each_act(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("sh -c for c in", json!({"code":0, "stdout":"claude\n", "stderr":""})), ("sh -c ps", json!({"code":0, "stdout":"01:00:00\n", "stderr":""}))];
    let steps = ["ql-dos", "ql-claude", "ql-mines", "tray-t2", "tray-speaker", "tray-clock", "tray-clock@2", "tb-tab1~btn"];
    let (trees, calls) = win98_click(cx, &staged, win98(json!({"role":"taskbar"})), &replies, &steps);
    assert_eq!(
        runs(&calls),
        [
            json!(["tab.new", {"name":"DOS Prompt"}]),
            json!(["tab.new", {"name":"Claude Code", "argv":["claude"]}]),
            json!(["agent.focus", {"terminal":"t2"}]),
            json!(["tab.settle", {"id":"tab1"}]),
        ]
    );
    assert_eq!(shared(&calls, "win98.apps"), Some(json!({"mines":"open"})));
    assert_eq!(shared(&calls, "win98.mute"), Some(json!(true)));
    assert!(trees.last().unwrap().contains("speaker-mute"), "{}", trees.last().unwrap());
    let clocks: Vec<Value> = opened(&calls).into_iter().filter(|p| p["kind"] == "datetime").collect();
    assert_eq!(clocks.len(), 1, "one click on the clock opens nothing, a double-click opens the date: {:?}", opened(&calls));
    // Start opens the Start menu above it and remembers it; pressed again it closes it.
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"taskbar"})), &replies, &["start~btn"]);
    let menus: Vec<Value> = opened(&calls).into_iter().filter(|p| p["role"] == "menu").collect();
    assert_eq!(menus.len(), 1, "{:?}", opened(&calls));
    assert_eq!(menus[0]["start"], json!(true));
    assert_eq!(shared(&calls, "win98.start"), Some(json!("fixture-overlay")));
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"taskbar"})), &replies, &["start~btn", "start~btn"]);
    assert_eq!(opened(&calls).iter().filter(|p| p["role"] == "menu").count(), 1, "{:?}", opened(&calls));
    assert_eq!(shared(&calls, "win98.start"), Some(Value::Null));
    // The speaker pressed twice is back on.
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"taskbar"})), &replies, &["tray-speaker", "tray-speaker"]);
    assert_eq!(shared(&calls, "win98.mute"), Some(json!(false)));
}

#[gpui::test]
fn win98_taskbar_without_agents_installed_offers_no_agent_launcher(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The `command -v` probe fails (no sh, a remote shell that refuses): only DOS and Mines stay.
    let replies = [("sh -c", json!({"code":127, "stdout":"", "stderr":"sh: not found"}))];
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"taskbar"})), &replies, &["none:ql-claude", "none:ql-codex", "ql-dos"]);
    assert_eq!(runs(&calls), [json!(["tab.new", {"name":"DOS Prompt"}])]);
}

#[gpui::test]
fn win98_taskbar_tray_shows_ten_agents_at_most_and_long_tab_names_truncate(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = win98(json!({"role":"taskbar"}));
    let template = values["agents"][0].clone();
    let agents: Vec<Value> = (0..11).map(|i| {
        let mut a = template.clone();
        a["address"] = json!(format!("a{i}"));
        a["seq"] = json!(i);
        a
    }).collect();
    values.insert("agents".into(), json!(agents));
    let long = format!("{}{}", "Refactor the whole build pipeline ".repeat(5), "\u{4e16}\u{754c}");
    values.get_mut("spaces").unwrap()[0]["tabs"][0]["name"] = json!(long);
    let (trees, calls) = win98_click(cx, &staged, values, &[], &["tray-a9", "none:tray-a10"]);
    assert_eq!(runs(&calls), [json!(["agent.focus", {"terminal":"a9"}])]);
    let lines: Vec<&str> = trees[0].lines().collect();
    let at = lines.iter().position(|l| l.contains(&format!("text {long:?}"))).unwrap_or_else(|| panic!("the whole name is handed to the label: {}", trees[0]));
    assert!(lines[at - 1].contains(".truncate") && lines[at - 1].contains(".min_w[Number(0.0)]"), "a long tab name is cut by the layout with an ellipsis, on one line: {}", lines[at - 1]);
}

#[gpui::test]
fn win98_menu_items_act_open_their_submenu_or_do_nothing_when_disabled(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let items = json!([
        {"label":"&Open", "act":{"run":["space.select", {"id":"s1"}]}},
        {"sep":true},
        {"label":"&Gone", "disabled":true, "act":{"run":["app.help", {}]}},
        {"label":"Ne&w", "sub":[{"label":"&Space...", "act":{"run":["space.new", {}]}}]}
    ]);
    let values = || win98(json!({"role":"menu", "items":items, "parents":[]}));
    let (_, calls) = win98_click(cx, &staged, values(), &[], &["mi-0"]);
    assert_eq!(runs(&calls), [json!(["space.select", {"id":"s1"}])]);
    assert!(effects(&calls, "closeOverlay").contains(&vec![json!("o1")]), "the menu closes: {:?}", effects(&calls, "closeOverlay"));
    let (_, calls) = win98_click(cx, &staged, values(), &[], &["none:mi-1", "mi-2", "mi-3"]);
    assert!(runs(&calls).is_empty(), "a disabled item does nothing: {:?}", runs(&calls));
    assert_eq!(closes(&calls), 0, "{:?}", effects(&calls, "closeOverlay"));
    let subs = opened(&calls);
    assert_eq!(subs.len(), 1, "{subs:?}");
    assert_eq!((subs[0]["role"].clone(), subs[0]["items"][0]["label"].clone(), subs[0]["parents"].clone()), (json!("menu"), json!("&Space..."), json!(["o1"])));
}

#[gpui::test]
fn win98_window_title_bar_focuses_on_a_click_zooms_on_a_double_click_and_its_buttons_act(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"window", "pane":"p1"})), &[], &["pw-p1-title", "pw-p1-title@2", "pw-p1-min~btn", "pw-p1-max~btn", "pw-p1-close~btn"]);
    assert_eq!(
        runs(&calls),
        [
            json!(["pane.focus", {"pane":"p1"}]),
            json!(["pane.zoom", {"pane":"p1"}]),
            json!(["tab.settle", {"id":"tab1"}]),
            json!(["pane.zoom", {"pane":"p1"}]),
            json!(["pane.close", {"pane":"p1"}]),
        ]
    );
}

#[gpui::test]
fn win98_prompt_picks_the_computer_and_ok_runs_its_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [("machine ls", core_ok(json!({"machines":[{"name":"remote", "state":"online"}, {"name":"tmp", "temporary":true}]})))];
    let prompt = || win98(json!({"role":"dialog", "kind":"prompt", "title":"New Space", "text":"Type a name for the new space:", "machines":true, "command":{"name":"space.new", "args":{}}}));
    for (radio, machine) in [("radio-m1", "remote"), ("radio-m0", "")] {
        let (_, calls) = win98_click(cx, &staged, prompt(), &replies, &["radio-m1", radio, "js:this.role.text = '  api  '", "dlg-ok~btn"]);
        assert_eq!(runs(&calls), [json!(["space.new", {"name":"api", "machine":machine}])], "{radio}");
        assert_eq!(effects(&calls, "closeOverlay"), [vec![json!("o1")]], "{radio}");
    }
    // The temporary machine is never offered.
    let (_, calls) = win98_click(cx, &staged, prompt(), &replies, &["none:radio-m2"]);
    assert!(runs(&calls).is_empty());
    // An empty name: OK does nothing and the prompt stays; Cancel closes it and runs nothing.
    let (_, calls) = win98_click(cx, &staged, prompt(), &replies, &["js:this.role.text = '   '", "dlg-ok~btn", "dlg-cancel~btn"]);
    assert!(runs(&calls).is_empty(), "{:?}", runs(&calls));
    assert_eq!(closes(&calls), 1, "only Cancel closes: {:?}", effects(&calls, "closeOverlay"));
    // No machines answer (an old core): no computer choice, the space goes to this computer.
    let old = [("machine ls", failed("error: unrecognized subcommand 'machine'"))];
    let (_, calls) = win98_click(cx, &staged, prompt(), &old, &["none:radio-m0", "js:this.role.text = 'api'", "dlg-ok~btn"]);
    assert_eq!(runs(&calls), [json!(["space.new", {"name":"api", "machine":""}])]);
}

#[gpui::test]
fn win98_shut_down_choices_each_do_their_own_thing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (radio, run, screen) in [
        ("radio-sd0", Some(json!(["tab.settle", {"id":"tab1"}])), None),
        ("radio-sd1", None, Some("shutdown")),
        ("radio-sd2", None, Some("restart")),
        ("radio-sd3", Some(json!(["layout.switch", {"name":"terminals"}])), None),
    ] {
        let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"dialog", "kind":"shutdown"})), &[], &[radio, "dlg-ok~btn"]);
        let all: Vec<Value> = effects(&calls, "run").into_iter().map(Value::Array).collect();
        assert_eq!(all, run.into_iter().collect::<Vec<_>>(), "{radio}");
        let screens: Vec<Value> = opened(&calls).into_iter().filter(|p| p["kind"] == "screen").map(|p| p["mode"].clone()).collect();
        assert_eq!(screens, screen.map(|s| json!(s)).into_iter().collect::<Vec<_>>(), "{radio}");
        assert_eq!(effects(&calls, "closeOverlay"), [vec![json!("o1")]], "{radio}");
    }
}

#[gpui::test]
fn win98_close_program_selects_a_task_ends_it_and_a_double_click_shows_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"dialog", "kind":"taskman"})), &[], &["task-t2", "dlg-end~btn"]);
    assert_eq!(runs(&calls), [json!(["terminal.kill", {"terminal":"t2"}])]);
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"dialog", "kind":"taskman"})), &[], &["task-t1@2"]);
    assert_eq!(runs(&calls), [json!(["agent.focus", {"terminal":"t1"}])]);
    assert_eq!(closes(&calls), 1);
    // Nothing running: End Task ends nothing.
    let mut values = win98(json!({"role":"dialog", "kind":"taskman"}));
    values.insert("terminals".into(), json!([]));
    let (_, calls) = win98_click(cx, &staged, values, &[], &["none:task-t1", "dlg-end~btn"]);
    assert!(runs(&calls).is_empty(), "{:?}", runs(&calls));
}

#[gpui::test]
fn win98_display_tabs_wallpaper_sound_assistant_and_font_size_each_save(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let display = || win98(json!({"role":"dialog", "kind":"display"}));
    let (trees, calls) = win98_click(cx, &staged, display(), &[], &["dtab-1", "dtab-0", "bg-Navy"]);
    assert!(trees.iter().any(|t| t.contains("\"check-snd\"")), "Effects shows the sound switch: {trees:?}");
    assert_eq!(shared(&calls, "win98.desktop"), Some(json!("#000080")));
    let set: Vec<Value> = effects(&calls, "run").into_iter().filter(|r| r[0] == "layout.set").map(|r| r[1]["layout"]["background"].clone()).collect();
    assert_eq!(set, [json!("#000080")]);
    let (_, calls) = win98_click(cx, &staged, display(), &[], &["dtab-1", "check-snd", "check-clippy"]);
    assert_eq!((shared(&calls, "win98.mute"), shared(&calls, "win98.clippy")), (Some(json!(true)), Some(json!("off"))));
    let (_, calls) = win98_click(cx, &staged, display(), &[], &["dtab-2", "radio-s2"]);
    assert_eq!(shared(&calls, "win98.scale"), Some(json!(2)));
    let (_, calls) = win98_click(cx, &staged, display(), &[], &["dtab-2", "radio-s1"]);
    assert_eq!(shared(&calls, "win98.scale"), Some(json!(1)));
    // Clouds is an image, not a colour.
    let (_, calls) = win98_click(cx, &staged, display(), &[], &["bg-Clouds"]);
    let set: Vec<Value> = effects(&calls, "run").into_iter().filter(|r| r[0] == "layout.set").map(|r| r[1]["layout"]["background"].clone()).collect();
    assert_eq!(set, [json!({"image":"mods/win98/img/clouds.png", "fit":"cover"})]);
    // No layout to change: the colour is kept and nothing is set.
    let mut values = display();
    values.insert("layout".into(), Value::Null);
    let (_, calls) = win98_click(cx, &staged, values, &[], &["bg-Black"]);
    assert_eq!(shared(&calls, "win98.desktop"), Some(json!("#000000")));
    assert!(effects(&calls, "run").is_empty(), "{:?}", effects(&calls, "run"));
}

#[gpui::test]
fn win98_my_computer_and_network_items_open_what_they_show(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let computer = || win98(json!({"role":"dialog", "kind":"mycomputer"}));
    let (_, calls) = win98_click(cx, &staged, computer(), &[], &["ex-1"]);
    assert_eq!(runs(&calls), [json!(["space.select", {"id":"s2"}])]);
    assert_eq!(closes(&calls), 1);
    let (_, calls) = win98_click(cx, &staged, computer(), &[], &["ex-2"]);
    assert_eq!(runs(&calls), [json!(["app.settings", {}])]);
    let (_, calls) = win98_click(cx, &staged, computer(), &[], &["ex-3"]);
    assert_eq!(opened(&calls).iter().map(|p| p["title"].clone()).collect::<Vec<_>>(), [json!("Printers")]);
    let replies = [("machine ls", core_ok(json!({"machines":[{"name":"remote", "state":"online"}]})))];
    let network = || win98(json!({"role":"dialog", "kind":"network"}));
    let (_, calls) = win98_click(cx, &staged, network(), &replies, &["ex-2"]);
    let prompts = opened(&calls);
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!((prompts[0]["kind"].clone(), prompts[0]["command"].clone()), (json!("prompt"), json!({"name":"space.new", "args":{"machine":"remote"}})));
    let (_, calls) = win98_click(cx, &staged, network(), &replies, &["ex-1"]);
    assert_eq!(opened(&calls)[0]["command"], json!({"name":"space.new", "args":{"machine":""}}));
    // Entire Network does nothing but select itself.
    let (_, calls) = win98_click(cx, &staged, network(), &replies, &["ex-0"]);
    assert!(opened(&calls).is_empty() && closes(&calls) == 0, "{:?}", opened(&calls));
}

#[gpui::test]
fn win98_welcome_entries_close_and_act_and_the_check_turns_it_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let welcome = || win98(json!({"role":"dialog", "kind":"welcome"}));
    for (id, dialog, run) in [
        ("wl-0", Some("run"), None),
        ("wl-1", None, Some(json!(["app.help", {}]))),
        ("wl-3", Some("taskman"), None),
        ("wl-4", Some("logoff"), None),
    ] {
        let (_, calls) = win98_click(cx, &staged, welcome(), &[], &[id]);
        assert_eq!(opened(&calls).iter().map(|p| p["kind"].clone()).collect::<Vec<_>>(), dialog.map(|d| json!(d)).into_iter().collect::<Vec<_>>(), "{id}");
        assert_eq!(runs(&calls), run.into_iter().collect::<Vec<_>>(), "{id}");
        assert_eq!(closes(&calls), 1, "{id}");
    }
    let (_, calls) = win98_click(cx, &staged, welcome(), &[], &["wl-2"]);
    assert_eq!(shared(&calls, "win98.apps"), Some(json!({"mines":"open"})));
    let (_, calls) = win98_click(cx, &staged, welcome(), &[], &["check-wl-show"]);
    assert_eq!(shared(&calls, "win98.welcome"), Some(json!("off")));
    assert_eq!(closes(&calls), 0, "the check keeps the welcome open");
}

#[gpui::test]
fn win98_assistant_tips_and_agent_balloon_buttons_act(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // An agent finished out of sight: its balloon takes you there.
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"clippy"})), &[], &["clip-0"]);
    assert_eq!(runs(&calls), [json!(["agent.focus", {"terminal":"t2"}])]);
    let (trees, _) = win98_click(cx, &staged, win98(json!({"role":"clippy"})), &[], &["clip-1"]);
    assert!(trees[0].contains("Not now") && !trees.last().unwrap().contains("Not now"), "Not now dismisses it: {}", trees.last().unwrap());
    // Nobody waiting: a click on the assistant shows a tip; Next, Close and Hide me.
    let mut quiet = win98(json!({"role":"clippy"}));
    for a in quiet.get_mut("agents").unwrap().as_array_mut().unwrap() {
        a["status"] = json!("working");
    }
    let (trees, calls) = win98_click(cx, &staged, quiet.clone(), &[], &["clippy", "clip-0", "clip-1"]);
    assert!(!trees[0].contains("Next tip"), "{}", trees[0]);
    assert!(trees.iter().any(|t| t.contains("Next tip") && t.contains("Hide me")), "{trees:?}");
    assert!(!trees.last().unwrap().contains("Next tip"), "Close takes the tip away: {}", trees.last().unwrap());
    assert!(runs(&calls).is_empty());
    let (trees, calls) = win98_click(cx, &staged, quiet, &[], &["clippy", "clip-2"]);
    assert_eq!(shared(&calls, "win98.clippy"), Some(json!("off")));
    assert!(!trees.last().unwrap().contains("\"clippy\""), "hidden: {}", trees.last().unwrap());
}

#[gpui::test]
fn win98_mines_menus_open_and_a_first_click_opens_a_safe_field(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let report = "js:globalThis.__shared('t.mines', { open: this.role.cells.flatMap((c, i) => c.open ? [i] : []), mines: this.role.cells.flatMap((c, i) => c.mine ? [i] : []), state: this.role.state })";
    // Fixed draws of 0, 0.1 ... 0.9, over and over: the first takes the first cell allowed, which would be the clicked
    // corner if it were not kept safe, and the spread leaves safe cells the first click cannot reach, so it never wins.
    let draws = "js:let draw = 0; Math.random = () => (draw++ % 10) / 10";
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"mines"})), &[], &[OPEN, draws, "mines-menu-0", "mines-menu-1", "mine-0", report]);
    let menus = opened(&calls);
    assert_eq!(menus.iter().map(|p| p["owner"].clone()).collect::<Vec<_>>(), [json!("mines-0"), json!("mines-1")]);
    assert_eq!(menus[0]["items"][0]["label"], json!("&New"));
    assert_eq!(menus[1]["items"][0]["label"], json!("&Contents"));
    let state = shared(&calls, "t.mines").unwrap();
    assert_eq!(state["state"], json!("playing"), "{state}");
    assert_eq!(state["mines"], json!([2, 12, 21, 29, 37, 45, 52, 60, 67, 74]), "the first draw falls just past the corner: {state}");
    let open = state["open"].as_array().unwrap();
    assert!([0, 1, 9, 10].iter().all(|i| open.contains(&json!(i))), "the first click is never a mine and its corner opens around it: {state}");
    // A click on a mine loses, and the face button starts over.
    let rig = "js:this.role.reset(); this.role.state = 'playing'; this.role.cells[40].mine = true";
    let (trees, calls) = win98_click(cx, &staged, win98(json!({"role":"mines"})), &[], &[OPEN, rig, "mine-40", report, "mines-face~btn"]);
    assert_eq!(shared(&calls, "t.mines").unwrap()["state"], json!("lost"));
    assert!(trees.iter().any(|t| t.contains("mines-face-dead")), "{trees:?}");
    assert!(trees.last().unwrap().contains("mines-face-smile"), "{}", trees.last().unwrap());
}

// A dealt table with known cards: an ace and a king face up, a face-down card on top, four cards in the stock.
const DEAL: &str = "js:this.role.g = { stock: [13, 14, 15, 16], waste: [], tab: [[{ c: 0, up: true }], [{ c: 5, up: false }], [{ c: 12, up: true }], [], [], [], []], home: [[], [], [], []], score: 0 }";

#[gpui::test]
fn win98_solitaire_stock_cards_spots_and_table_each_play(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let sol = || win98(json!({"role":"sol"}));
    let (trees, _) = win98_click(cx, &staged, sol(), &[], &[OPEN, DEAL, "sol-stock", "sol-tab-1-0", "sol-tab-0-0@2"]);
    let last = trees.last().unwrap();
    assert!(last.contains("\"sol-waste-0-2\"") && !last.contains("\"sol-waste-0-3\""), "Draw Three turns three: {last}");
    assert!(last.contains("sol-0-6.svg"), "the face-down top card turns up: {last}");
    assert!(last.contains("\"sol-home-0-0\"") && !last.contains("\"sol-tab-0-0\""), "a double-clicked ace goes home: {last}");
    // A picked card moves to the spot pressed: the ace home, the king to an empty column.
    let (trees, _) = win98_click(cx, &staged, sol(), &[], &[OPEN, DEAL, "js:this.role.pick = { type: 'tab', i: 0, n: 0 }", "sol-home-spot-1", "js:this.role.pick = { type: 'tab', i: 2, n: 0 }", "sol-tab-spot-3"]);
    let last = trees.last().unwrap();
    assert!(last.contains("\"sol-home-1-0\"") && last.contains("\"sol-tab-3-0\"") && !last.contains("\"sol-tab-2-0\""), "{last}");
    // The win animation stops on a press of the table.
    let (_, calls) = win98_click(cx, &staged, sol(), &[], &[OPEN, "js:this.role.command('autowin', cx)", "sol-table", "js:globalThis.__shared('t.anim', this.role.anim === null)"]);
    assert_eq!(shared(&calls, "t.anim"), Some(json!(true)));
    // An empty stock and waste: the stock does nothing.
    let empty = "js:this.role.g.stock = []; this.role.g.waste = []";
    let (trees, _) = win98_click(cx, &staged, sol(), &[], &[OPEN, DEAL, empty, "sol-stock"]);
    assert!(!trees.last().unwrap().contains("\"sol-waste-0-"), "{}", trees.last().unwrap());
    // The Game menu, with Undo greyed out before any move.
    let (_, calls) = win98_click(cx, &staged, sol(), &[], &[OPEN, "sol-menu-Game"]);
    let menus = opened(&calls);
    assert_eq!(menus.len(), 1, "{menus:?}");
    assert_eq!((menus[0]["owner"].clone(), menus[0]["items"][0]["label"].clone(), menus[0]["items"][2]["disabled"].clone()), (json!("sol"), json!("&Deal"), json!(true)));
}

#[gpui::test]
fn win98_solitaire_options_and_deck_choices_save_only_on_ok(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"sol", "dialog":"options"})), &[], &["sol-opt-Draw One", "sol-opt-None", "sol-ok~btn"]);
    assert_eq!((shared(&calls, "win98.sol.draw"), shared(&calls, "win98.sol.scoring")), (Some(json!(1)), Some(json!(false))));
    assert_eq!(closes(&calls), 1);
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"sol", "dialog":"deck"})), &[], &["sol-deck-1", "sol-ok~btn"]);
    assert_eq!(shared(&calls, "win98.sol.deck"), Some(json!(1)));
    let (_, calls) = win98_click(cx, &staged, win98(json!({"role":"sol", "dialog":"deck"})), &[], &["sol-deck-1", "sol-cancel~btn"]);
    assert_eq!(shared(&calls, "win98.sol.deck"), None, "Cancel keeps the old back");
    assert_eq!(closes(&calls), 1);
}
