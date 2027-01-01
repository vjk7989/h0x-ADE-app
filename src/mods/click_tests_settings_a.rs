//! Click tests: Settings Look, Keyboard, Profile (with its tokens and agent cost cards), Agents, Alerts, 0x Modes,
//! Mods, Updates, Info and the nav. Each control is pressed through the very on_click handler its element carries
//! (found by its element id, as a click finds it), and the test asserts what the press did: the host call and its
//! arguments, the file written, or the page that changed. A control that is not drawn fails the press.
use super::allowed_link;
use super::render_tests::{
    AGENTS_FILE, ANALYTICS_TITLE, CORE_CONFIG, Calls, Empty, Staged, account_value, advance, agent_cost_part, agents_fixture, fixture,
    gate_stats_calls, gate_stats_reply, module, props, updates, written,
};
use gpui::TestAppContext;
use gpui_shell::{Capabilities, HostError, HostModule, HostValue, ShellRuntime, plugin::DescriptionSession, policy::Policy};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

const SETTINGS_FILE: &str = "/fixture/app/settings.json";

// The page under test, extended so every element remembers its id: while `clickWant` names ids, the on_click
// handler of the next one drawn waits in `press`, which the test's timer runs as a click would (twice in a row,
// before any redraw, with `clickTwice`). Every press is listed in shared("test.clicked").
const CLICKABLE: &str = r#"
import { div } from "gpui-kit";
import { setShared } from "h0x";
REAL
export default class Clickable extends Real {
  INIT
  render(...args) {
    const proto = Object.getPrototypeOf(div());
    if (!proto.__clickable) {
      proto.__clickable = true;
      const id = proto.id, onClick = proto.on_click;
      proto.id = function (name, ...rest) { this.__clickId = name; return id.call(this, name, ...rest); };
      proto.on_click = function (handler, ...rest) {
        const v = globalThis.__clickView, name = this.__clickId;
        if (v && !v.press && v.clickWant.length > 0 && name === v.clickWant[0]) {
          v.clickWant.shift();
          v.press = (e, cx) => {
            v.clicked.push(name);
            setShared("test.clicked", v.clicked);
            handler(e, cx);
            if (v.clickTwice) handler(e, cx);
          };
        }
        return onClick.call(this, handler, ...rest);
      };
    }
    return super.render(...args);
  }
}
"#;

type HostEdit = Box<dyn FnOnce(HostModule, Rc<RefCell<Calls>>) -> HostModule>;

// Settings (or a nested view of it on its own: Profile's activity graph, or the Voice page) with its fixture, files on the
// fake disk, scripted replies and refusals, and host functions a test replaces.
struct Page {
    nested: Option<(&'static str, &'static str)>, // its imports (`Real` is the view), and its init
    values: BTreeMap<String, Value>,
    calls: Rc<RefCell<Calls>>,
    setup: String,
    host: Option<HostEdit>,
    wait_ms: u64, // before the first press
}

impl Page {
    fn settings(section: &str) -> Self {
        let mut p = props();
        p["section"] = json!(section);
        Self { nested: None, values: fixture(true, p, updates("current", "current")), calls: Rc::default(), setup: String::new(), host: None, wait_ms: 0 }
    }

    fn graph() -> Self {
        let real = "import { ActivityGraph as Real } from '../frame/settings/activity.js';";
        Self { nested: Some((real, "init(props, cx) { super.init({ shown: true }, cx); }")), ..Self::settings("profile") }
    }

    // The Voice page switched on, with `models` as `voice()` lists them.
    fn voice(models: Value) -> Self {
        let real = "import Settings from '../frame/settings/main.js';\nimport { VoicePage as Real } from '../frame/settings/voice.js';";
        let init = "init(_props, cx) { const page = Object.assign(Object.create(Settings.prototype), { handlers: {}, handle: cx.focus_handle() }); super.init({ shown: true, page: () => page }, cx); }";
        Self { nested: Some((real, init)), ..Self::settings("voice") }
            .setting("voice", json!({"enabled": true, "shortcut": "ctrl-shift-m"}))
            .value("voice", json!({"models": models, "shortcut": "Ctrl+Shift+M", "problem": null}))
    }

    // 0x Modes with voice typing on and `models` as `voice()` lists them.
    fn modes_voice(models: Value) -> Self {
        Self::settings("modes")
            .setting("voice", json!({"enabled": true, "shortcut": "ctrl-shift-m"}))
            .value("voice", json!({"models": models, "shortcut": "Ctrl+Shift+M", "problem": null}))
    }

    fn value(mut self, key: &str, value: Value) -> Self {
        self.values.insert(key.into(), value);
        self
    }

    fn setting(mut self, key: &str, value: Value) -> Self {
        self.values.get_mut("settings").unwrap()[key] = value;
        self
    }

    fn file(self, path: &str, text: &str) -> Self {
        self.calls.borrow_mut().files.insert(path.into(), text.into());
        self
    }

    fn settings_file(self, text: Option<&str>) -> Self {
        match text {
            Some(text) => self.file(SETTINGS_FILE, text),
            None => self,
        }
    }

    // Every write of `path` is refused with `message`.
    fn refuse(self, path: &str, message: &str) -> Self {
        self.calls.borrow_mut().refusals.insert(format!("writeTextFile {path}"), vec![Some(message.into())]);
        self
    }

    // Writes compare what they expect with the disk, as the host's do.
    fn cas(self) -> Self {
        self.calls.borrow_mut().cas = true;
        self
    }

    fn reply(self, command: &str, reply: Value) -> Self {
        self.calls.borrow_mut().replies.insert(command.into(), reply);
        self
    }

    fn setup(mut self, js: &str) -> Self {
        self.setup.push_str(js);
        self.setup.push(' ');
        self
    }

    fn host(mut self, edit: impl FnOnce(HostModule, Rc<RefCell<Calls>>) -> HostModule + 'static) -> Self {
        self.host = Some(Box::new(edit));
        self
    }

    fn press(self, cx: &mut TestAppContext, staged: &Staged, ids: &[&str]) -> (Vec<String>, Rc<RefCell<Calls>>) {
        self.pressing(cx, staged, ids, false)
    }

    // Each control is clicked twice before the page redraws (a double click).
    fn press_twice(self, cx: &mut TestAppContext, staged: &Staged, ids: &[&str]) -> (Vec<String>, Rc<RefCell<Calls>>) {
        self.pressing(cx, staged, ids, true)
    }

    // Presses `ids` in order, each once its element is drawn; describes the page after each press and twice more.
    // Fails unless every one was found and pressed.
    fn pressing(self, cx: &mut TestAppContext, staged: &Staged, ids: &[&str], twice: bool) -> (Vec<String>, Rc<RefCell<Calls>>) {
        static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
        let Page { nested, values, calls, setup, host, wait_ms } = self;
        // Scripted replies are on, so files put on the fake disk read back and every write is recorded.
        calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
        let (real, init) = nested.unwrap_or(("import Real from '../frame/settings/main.js';", ""));
        std::fs::create_dir_all(staged.0.join("clicks")).unwrap();
        std::fs::write(staged.0.join("clicks/main.js"), CLICKABLE.replace("REAL", real).replace("INIT", init)).unwrap();
        let mut host_module = module(values, calls.clone());
        if let Some(edit) = host {
            host_module = edit(host_module, calls.clone());
        }
        let policy = Policy::new()
            .with_storage_path(staged.0.join(format!("clicks-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host_module)
            .unwrap();
        let setup = format!(
            "globalThis.__clickView = this; this.clickWant = {}; this.clickTwice = {twice}; this.clicked = []; {setup} \
             cx.timer.every(50, (cx) => {{ const press = this.press; this.press = null; if (press) {{ press(null, cx); cx.notify(); }} }});",
            json!(ids)
        );
        let root = staged.wrapper("clicks", &setup);
        let window = cx.add_window(|_, _| Empty);
        let mut session = window
            .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
            .unwrap()
            .unwrap();
        advance(cx, wait_ms);
        let mut trees = Vec::new();
        for _ in 0..ids.len() + 2 {
            advance(cx, 150);
            trees.push(window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap());
        }
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        let clicked = calls.borrow().shared.get("test.clicked").cloned().unwrap_or_else(|| json!([]));
        assert_eq!(clicked, json!(ids), "every control is drawn and pressed, in order: {}", trees.last().unwrap());
        (trees, calls)
    }
}

// The arguments of every `name` host call, in order.
fn effects(calls: &Rc<RefCell<Calls>>, name: &str) -> Vec<Value> {
    calls.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, args)| Value::Array(args.clone())).collect()
}

// The host calls that open, close or run something, by name and arguments, in order.
fn actions(calls: &Rc<RefCell<Calls>>) -> Vec<(String, Value)> {
    let names = ["run", "closeOverlay", "openLink", "notify", "playSound", "accountSignIn", "accountSwitch", "accountSignOut", "accountRemove"];
    calls.borrow().effects.iter().filter(|(n, _)| names.contains(&n.as_str())).map(|(n, args)| (n.clone(), Value::Array(args.clone()))).collect()
}

// The last settings.json written.
fn last_written(calls: &Rc<RefCell<Calls>>) -> Value {
    written(calls, SETTINGS_FILE).pop().unwrap_or_else(|| panic!("nothing written: {:?}", calls.borrow().attempts))
}

// The elements holding line `at` of `lines`, the nearest first: each line above it that is indented less.
fn ancestors_at<'a>(lines: &[&'a str], at: usize) -> Vec<&'a str> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut depth = indent(lines[at]);
    let mut found = Vec::new();
    for line in lines[..at].iter().rev() {
        if indent(line) < depth {
            depth = indent(line);
            found.push(*line);
        }
    }
    found
}

// The elements holding the first line that contains `needle`, the nearest first.
fn ancestors<'a>(tree: &'a str, needle: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("no {needle}: {tree}"));
    ancestors_at(&lines, at)
}

// The element holding the first line that contains `needle`.
fn holder<'a>(tree: &'a str, needle: &str) -> &'a str {
    ancestors(tree, needle).first().copied().unwrap_or_else(|| panic!("{needle} has no holder: {tree}"))
}

// The text line right under the element with `id` (a button's label).
fn label_of<'a>(tree: &'a str, id: &str) -> &'a str {
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(&format!(":id[Str(\"{id}\")]"))).unwrap_or_else(|| panic!("no {id}: {tree}"));
    lines[at + 1..].iter().map(|l| l.trim()).find(|l| l.starts_with("text ")).unwrap_or_else(|| panic!("{id} has no label: {tree}"))
}

fn text(s: &str) -> String {
    format!("text {s:?}")
}

fn macos() -> Value {
    json!({"platform":"macos","titlebar":"none","buttons":true,"maximized":false,"fullscreen":false,"active":true})
}

// Look -----------------------------------------------------------------

#[gpui::test]
fn settings_look_layout_cards_switch_to_the_clicked_layout(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shipped = crate::window::shipped_layouts();
    assert!(shipped.len() >= 2, "{shipped:?}");
    for name in shipped {
        let (_, calls) = Page::settings("look").press(cx, &staged, &[&format!("st-l-{name}")]);
        assert_eq!(effects(&calls, "run"), [json!(["layout.switch", {"name": name}])], "{name}");
        assert!(calls.borrow().writes.is_empty(), "{name}: a layout is the app's to switch: {:?}", calls.borrow().writes);
    }
}

// The theme cards cut a long name with an ellipsis (long_theme_names_stay_inside_their_card); a layout of the
// person's own can be named as long, in a card as narrow.
#[gpui::test]
fn settings_look_a_long_layout_name_stays_on_one_line_inside_its_card(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "my-team-ultra-wide-four-monitor-trading-desk-layout";
    let page = Page::settings("look")
        .value("layouts", json!(["main", "terminals", "win98", long]))
        .file(&format!("/fixture/app/layouts/{long}.json"), "{}");
    let (trees, calls) = page.press(cx, &staged, &[&format!("st-l-{long}")]);
    assert_eq!(effects(&calls, "run"), [json!(["layout.switch", {"name": long}])]);
    let tree = trees.last().unwrap();
    assert!(!tree.contains('\u{fffd}'), "{tree}");
    let label = holder(tree, &text(long));
    assert!(label.contains(".truncate"), "a long layout name is cut with an ellipsis, not wrapped onto more lines: {label}");
    assert!(label.contains(":tooltip"), "a cut name shows in full on hover: {label}");
}

#[gpui::test]
fn settings_look_appearance_buttons_write_system_light_or_dark(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, before, want) in [
        ("System", Some(r#"{"appearance":"dark","zoom":1.25}"#), json!({"zoom":1.25})),
        ("Light", Some(r#"{"zoom":1.25}"#), json!({"zoom":1.25,"appearance":"light"})),
        ("Dark", None, json!({"appearance":"dark"})),
    ] {
        let (_, calls) = Page::settings("look").settings_file(before).press(cx, &staged, &[&format!("st-ap-{label}")]);
        assert_eq!(last_written(&calls), want, "{label} from {before:?}");
    }
}

#[gpui::test]
fn settings_look_theme_cards_use_the_clicked_dark_or_light_theme(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for name in ["graphite", "paper-white"] {
        let page = Page::settings("look");
        let colors = page.values["theme"].clone();
        let page = page.value("themes", json!([{"name":"graphite","colors":colors}, {"name":"paper-white","light":true,"colors":colors}]));
        let (_, calls) = page.press(cx, &staged, &[&format!("st-t-{name}")]);
        assert_eq!(effects(&calls, "run"), [json!(["app.theme", {"name": name}])], "{name}");
    }
}

#[gpui::test]
fn settings_look_font_buttons_open_their_list_and_a_second_click_closes_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (which, default) in [("font", "Default (JetBrains Mono)"), ("ui_font", "Default (Geist)")] {
        let id = format!("st-f-{which}");
        let (trees, calls) = Page::settings("look").press(cx, &staged, &[&id]);
        let open = trees.last().unwrap();
        for want in [format!("st-font-list-{which}"), format!("st-fd-{which}"), default.to_owned(), format!("st-fi-{which}-1")] {
            assert!(open.contains(&want), "{which}: {want}: {open}");
        }
        assert!(calls.borrow().writes.is_empty(), "{which}: opening writes nothing");
        let (trees, calls) = Page::settings("look").press(cx, &staged, &[&id, &id]);
        assert!(!trees.last().unwrap().contains(&format!("st-font-list-{which}")), "{which}: {}", trees.last().unwrap());
        assert!(calls.borrow().writes.is_empty(), "{which}: closing writes nothing");
    }
}

#[gpui::test]
fn settings_look_font_list_writes_the_picked_font_or_the_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (which, item, before, want) in [
        ("font", "st-fi-font-1", None, json!({"font":"Sans"})),
        ("font", "st-fd-font", Some(r#"{"font":"Sans","zoom":1.1}"#), json!({"zoom":1.1})),
        ("ui_font", "st-fi-ui_font-0", Some(r#"{"zoom":1.1}"#), json!({"zoom":1.1,"ui_font":"Monospace"})),
        ("ui_font", "st-fd-ui_font", Some(r#"{"ui_font":"Sans"}"#), json!({})),
    ] {
        let (trees, calls) = Page::settings("look").settings_file(before).press(cx, &staged, &[&format!("st-f-{which}"), item]);
        assert_eq!(last_written(&calls), want, "{item} from {before:?}");
        assert!(!trees.last().unwrap().contains(&format!("st-font-list-{which}")), "{item}: the list closes: {}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_look_a_long_font_name_stays_on_one_line_in_its_button(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Iosevka Term Extended Ultra Condensed Heavy Oblique Nerd Font Mono";
    let page = Page::settings("look").setting("font_family", json!(long)).value("fonts", json!(["Monospace", long]));
    let (trees, calls) = page.press(cx, &staged, &["st-f-font", "st-f-font"]);
    assert!(calls.borrow().writes.is_empty());
    let tree = trees.last().unwrap();
    assert!(!tree.contains('\u{fffd}'), "{tree}");
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.contains(":id[Str(\"st-f-font\")]")).unwrap_or_else(|| panic!("{tree}"));
    let name = at + 1 + lines[at + 1..].iter().position(|l| l.trim() == text(long)).unwrap_or_else(|| panic!("the button names the font: {tree}"));
    let label = ancestors_at(&lines, name)[0];
    assert!(label.contains(".font_family"), "the font name's own element: {label}");
    assert!(label.contains(".truncate"), "a long font name is cut with an ellipsis in its 220 px button, not wrapped: {label}");
}

#[gpui::test]
fn settings_look_font_size_stepper_steps_by_one_and_stops_at_8_and_32(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (size, before, button, want) in [
        (14.0, Some(r#"{"font_size":14,"zoom":1.1}"#), "minus", json!({"font_size":13,"zoom":1.1})),
        (14.0, Some(r#"{"font_size":14,"zoom":1.1}"#), "plus", json!({"font_size":15,"zoom":1.1})),
        // No size of the person's own: the step starts from the size in use.
        (14.0, None, "plus", json!({"font_size":15})),
        (8.0, Some(r#"{"font_size":8}"#), "minus", json!({"font_size":8})),
        (32.0, Some(r#"{"font_size":32}"#), "plus", json!({"font_size":32})),
    ] {
        let page = Page::settings("look").setting("font_size", json!(size)).settings_file(before);
        let (_, calls) = page.press(cx, &staged, &[&format!("st-font_size-{button}")]);
        assert_eq!(last_written(&calls), want, "{button} from {before:?}");
    }
}

#[gpui::test]
fn settings_look_zoom_buttons_run_zoom_out_in_and_reset(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, command) in [("st-zoom-minus", "app.zoom_out"), ("st-zoom-plus", "app.zoom_in"), ("st-zoom-reset", "app.zoom_reset")] {
        // The largest zoom shows whole between the buttons.
        let (trees, calls) = Page::settings("look").setting("zoom", json!(9.99)).press(cx, &staged, &[id]);
        assert_eq!(effects(&calls, "run"), [json!([command])], "{id}");
        assert!(calls.borrow().writes.is_empty(), "{id}: zoom is the app's: {:?}", calls.borrow().writes);
        assert!(trees.last().unwrap().contains(&text("999%")), "{id}: {}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_look_todo_switch_hides_then_shows_the_todo_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = Page::settings("look").press(cx, &staged, &["st-todo"]);
    {
        let c = calls.borrow();
        assert_eq!(c.shared.get("workspace.panels"), Some(&json!(["files", "changes", "sessions"])), "{:?}", c.shared);
        assert_eq!(c.shared.get("workspace.panels.added"), Some(&json!(["sessions", "todo"])), "{:?}", c.shared);
        assert!(c.writes.is_empty(), "the lists' files stay: {:?}", c.writes);
    }
    // The panel shown is Files, so nothing is hidden.
    assert!(effects(&calls, "run").is_empty(), "{:?}", calls.borrow().effects);
    let (_, calls) = Page::settings("look").press(cx, &staged, &["st-todo", "st-todo"]);
    assert_eq!(calls.borrow().shared.get("workspace.panels"), Some(&json!(["files", "changes", "sessions", "todo"])));
}

#[gpui::test]
fn settings_look_new_sessions_write_only_what_differs_from_the_default(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, before, want) in [
        ("st-sessions-beside", json!({"zoom": 1.25}), json!({"zoom": 1.25, "sessions_beside": false})),
        // Switched on again, the choices made below it are still there.
        ("st-sessions-beside", json!({"sessions_beside": false, "sessions_layout": "grid"}), json!({"sessions_layout": "grid"})),
        ("st-sl-grid", json!({"zoom": 1.25}), json!({"zoom": 1.25, "sessions_layout": "grid"})),
        ("st-sl-columns", json!({"sessions_layout": "grid"}), json!({"sessions_layout": "columns"})),
        ("st-sl-main-left", json!({"zoom": 1.25, "sessions_layout": "grid"}), json!({"zoom": 1.25})),
        ("st-sessions-close", json!({"zoom": 1.25}), json!({"zoom": 1.25, "sessions_close_when_done": false})),
        ("st-sessions-close", json!({"sessions_close_when_done": false}), json!({})),
        // A wrong value shows as the default: on.
        ("st-sessions-beside", json!({"sessions_beside": "no"}), json!({"sessions_beside": false})),
        ("st-sessions-close", json!({"sessions_layout": "rows", "sessions_close_when_done": 0}), json!({"sessions_layout": "rows", "sessions_close_when_done": false})),
    ] {
        let (_, calls) = Page::settings("look").settings_file(Some(&before.to_string())).press(cx, &staged, &[id]);
        assert_eq!(last_written(&calls), want, "{id} from {before}");
    }
    // The first switch off: the other two rows say why and can't be pressed.
    for beside in [true, false] {
        let file = json!({"sessions_beside": beside, "sessions_layout": "grid"}).to_string();
        let (trees, _) = Page::settings("look").settings_file(Some(&file)).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains("st-sessions-beside"), "{tree}");
        assert_eq!(tree.matches("Turn on the first switch to use this.").count(), if beside { 0 } else { 2 }, "{tree}");
        assert_eq!(tree.contains("st-sessions-close"), beside, "{tree}");
        for value in ["main-left", "grid", "columns"] {
            let id = format!(":id[Str(\"st-sl-{value}\")]");
            let line = tree.lines().find(|l| l.contains(&id)).unwrap_or_else(|| panic!("no {id}: {tree}"));
            assert_eq!(line.contains(".cursor_pointer"), beside, "{line}");
        }
    }
}

#[gpui::test]
fn settings_look_clipboard_switch_turns_program_copy_on_then_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (before, want) in [
        (None, json!({"clipboard_write": true})),
        (Some(r#"{"clipboard_write":true,"zoom":1.1}"#), json!({"clipboard_write": false, "zoom": 1.1})),
    ] {
        let (_, calls) = Page::settings("look").settings_file(before).press(cx, &staged, &["st-clipboard-write"]);
        assert_eq!(last_written(&calls), want, "{before:?}");
    }
}

#[gpui::test]
fn settings_look_scrollback_buttons_step_to_the_next_stop_and_hold_at_the_ends(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (before, button, lines, shown) in [
        (r#"{"scrollback_lines":10000,"zoom":1.1}"#, "minus", 5000, "5,000"),
        (r#"{"scrollback_lines":10000,"zoom":1.1}"#, "plus", 20000, "20,000"),
        (r#"{"scrollback_lines":1000,"zoom":1.1}"#, "minus", 1000, "1,000"),
        (r#"{"scrollback_lines":100000,"zoom":1.1}"#, "plus", 100000, "100,000"),
    ] {
        let (trees, calls) = Page::settings("look").settings_file(Some(before)).press(cx, &staged, &[&format!("st-scrollback-{button}")]);
        assert_eq!(last_written(&calls), json!({"scrollback_lines": lines, "zoom": 1.1}), "{button} from {before}");
        assert_eq!(label_of(trees.last().unwrap(), &format!("st-scrollback-{button}")), text(if button == "minus" { "\u{2212}" } else { "+" }));
        assert!(trees.last().unwrap().contains(&text(shown)), "{button} from {before}: shows {shown}: {}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_look_keep_awake_switch_writes_keep_awake_to_the_core_config(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let config = |calls: &Rc<RefCell<Calls>>| -> Vec<String> { calls.borrow().writes.iter().filter(|(p, _)| p == CORE_CONFIG).map(|(_, t)| t.clone()).collect() };
    let (_, calls) = Page::settings("look").press(cx, &staged, &["st-keep-awake"]);
    assert_eq!(config(&calls), ["keep_awake = true\n"]);
    let (_, calls) = Page::settings("look").file(CORE_CONFIG, "a = 1\n").press(cx, &staged, &["st-keep-awake", "st-keep-awake"]);
    assert_eq!(config(&calls), ["keep_awake = true\na = 1\n", "keep_awake = false\na = 1\n"], "on, then off again with every other line kept");
}

#[gpui::test]
fn settings_look_when_i_close_the_app_saves_the_choice_and_goes_back_to_asking(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (before, pick, want) in [
        (None, "close", json!({"on_close": "close"})),
        (Some(r#"{"on_close":"close","zoom":1.1}"#), "keep", json!({"on_close": "keep", "zoom": 1.1})),
        (Some(r#"{"on_close":"keep","zoom":1.1}"#), "ask", json!({"zoom": 1.1})),
        (Some(r#"{"on_close":"sometimes","zoom":1.1}"#), "ask", json!({"zoom": 1.1})),
    ] {
        let (_, calls) = Page::settings("look").settings_file(before).press(cx, &staged, &[&format!("st-on-close-{pick}")]);
        assert_eq!(last_written(&calls), want, "{pick} from {before:?}");
    }
    // The choice in force is the framed one; an odd value shows as asking.
    for (saved, on) in [("null", "ask"), ("\"close\"", "close"), ("\"keep\"", "keep"), ("\"Keep\"", "ask"), ("7", "ask"), ("{}", "ask")] {
        let (trees, _) = Page::settings("look").settings_file(Some(&format!(r#"{{"on_close":{saved}}}"#))).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains("text \"When I close the app\""), "{tree}");
        let framed: Vec<&str> = ["ask", "close", "keep"].into_iter().filter(|v| tree.lines().any(|l| l.contains(&format!(":id[Str(\"st-on-close-{v}\")]")) && l.contains(".border_1"))).collect();
        assert_eq!(framed, [on], "{saved}: {tree}");
    }
}

#[gpui::test]
fn settings_look_start_at_login_switch_asks_the_app_to_turn_it_on_or_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for on in [false, true] {
        let (_, calls) = Page::settings("look").setting("start_at_login", json!(on)).press(cx, &staged, &["st-start-at-login"]);
        assert_eq!(effects(&calls, "run"), [json!(["app.start_at_login", {"on": !on}])], "from {on}");
        assert!(calls.borrow().writes.is_empty(), "the app writes it: {:?}", calls.borrow().writes);
    }
}

#[gpui::test]
fn settings_keyboard_option_choices_write_option_as_alt_on_macos(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for value in ["auto", "on", "off", "left", "right"] {
        let before = if value == "right" { r#"{"option_as_alt":"left","zoom":1.1}"# } else { r#"{"option_as_alt":"right","zoom":1.1}"# };
        let page = Page::settings("keyboard").value("window", macos()).settings_file(Some(before));
        let (trees, calls) = page.press(cx, &staged, &[&format!("st-option-{value}")]);
        assert_eq!(last_written(&calls), json!({"option_as_alt": value, "zoom": 1.1}), "{value}");
        // The picked choice shows the filled dot.
        assert_eq!(label_of(trees.last().unwrap(), &format!("st-option-{value}")), text("\u{25c9}"), "{value}");
    }
}

// Agents ---------------------------------------------------------------

fn agents() -> Page {
    Page::settings("agents").value("knownAgentsList", agents_fixture())
}

const AIDER_FILE: &str = r#"{"programs":{"aider":{"name":"Aider","run":["aider","--model","gpt 5"],"order":1,"icon":"x.svg"},"other":{"name":"Other","run":["o"],"order":2}}}"#;

fn programs(calls: &Rc<RefCell<Calls>>) -> Vec<Value> {
    calls.borrow().writes.iter().map(|(p, t)| {
        assert_eq!(p, AGENTS_FILE, "only programs.json is written");
        serde_json::from_str(t).unwrap()
    }).collect()
}

#[gpui::test]
fn agents_page_edit_then_save_writes_the_new_name_and_keeps_the_rest_of_the_entry(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // What the person types into the name field once the form opens.
    let typed = "const open = this.ag.open; this.ag.open = (a, cx) => { open(a, cx); if (a) this.ag.name.set_value('Aider Pro'); };";
    let (trees, calls) = agents().file(AGENTS_FILE, AIDER_FILE).setup(typed).press(cx, &staged, &["ag-edit-aider", "ag-save"]);
    assert_eq!(programs(&calls), [json!({"programs":{
        "aider":{"name":"Aider Pro","run":["aider","--model","gpt 5"],"order":1,"icon":"x.svg"},
        "other":{"name":"Other","run":["o"],"order":2}}})]);
    let tree = trees.last().unwrap();
    assert!(!tree.contains("ag-save") && tree.contains("ag-add"), "the form closes: {tree}");
    assert!(tree.contains("Aider Pro"), "the new name shows at once: {tree}");
}

#[gpui::test]
fn agents_page_add_then_save_creates_an_agent_with_a_windows_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let command = r#""C:\Program Files\My Agent\agent.exe" --home C:\Users\me\.agent"#;
    let typed = format!(
        "const open = this.ag.open; this.ag.open = (a, cx) => {{ open(a, cx); if (!a) {{ this.ag.name.set_value('My Agent'); this.ag.command.set_value({}); }} }};",
        serde_json::to_string(command).unwrap()
    );
    let (trees, calls) = agents().setup(&typed).press(cx, &staged, &["ag-add", "ag-save"]);
    assert_eq!(programs(&calls), [json!({"programs":{"my-agent":{
        "name":"My Agent","run":[r"C:\Program Files\My Agent\agent.exe", "--home", r"C:\Users\me\.agent"],"order":1}}})]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("\"ag-my-agent\"") && !tree.contains("ag-save"), "{tree}");
}

#[gpui::test]
fn agents_page_cancel_closes_the_new_agent_form_and_writes_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = agents().press(cx, &staged, &["ag-add"]);
    assert!(trees.last().unwrap().contains("new agent") && trees.last().unwrap().contains("ag-cancel"), "{}", trees.last().unwrap());
    let (trees, calls) = agents().press(cx, &staged, &["ag-add", "ag-cancel"]);
    let tree = trees.last().unwrap();
    assert!(!tree.contains("new agent") && !tree.contains("ag-save") && tree.contains("ag-add"), "{tree}");
    assert!(calls.borrow().writes.is_empty(), "{:?}", calls.borrow().writes);
}

#[gpui::test]
fn agents_page_remove_asks_first_keep_keeps_and_remove_deletes_only_that_agent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = agents().file(AGENTS_FILE, AIDER_FILE).press(cx, &staged, &["ag-rm-aider"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("ag-yes-aider") && tree.contains("ag-no-aider") && !tree.contains("ag-edit-aider"), "{tree}");
    assert!(calls.borrow().writes.is_empty(), "asking writes nothing");
    let (trees, calls) = agents().file(AGENTS_FILE, AIDER_FILE).press(cx, &staged, &["ag-rm-aider", "ag-no-aider"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("ag-edit-aider") && !tree.contains("ag-yes-aider"), "{tree}");
    assert!(calls.borrow().writes.is_empty(), "keep writes nothing");
    let (trees, calls) = agents().file(AGENTS_FILE, AIDER_FILE).press(cx, &staged, &["ag-rm-aider", "ag-yes-aider"]);
    assert_eq!(programs(&calls), [json!({"programs":{"other":{"name":"Other","run":["o"],"order":2}}})]);
    assert!(!trees.last().unwrap().contains("\"ag-aider\""), "gone at once: {}", trees.last().unwrap());
}

#[gpui::test]
fn agents_page_a_remove_confirmed_twice_before_it_redraws_leaves_one_right_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = agents().file(AGENTS_FILE, AIDER_FILE).cas().press_twice(cx, &staged, &["ag-rm-aider", "ag-yes-aider"]);
    let want = json!({"programs":{"other":{"name":"Other","run":["o"],"order":2}}});
    let writes = programs(&calls);
    assert!(!writes.is_empty() && writes.iter().all(|w| *w == want), "{writes:?}");
    let on_disk: Value = serde_json::from_str(&calls.borrow().files[AGENTS_FILE]).unwrap();
    assert_eq!(on_disk, want);
}

#[gpui::test]
fn agents_page_a_save_the_disk_refuses_says_so_and_keeps_the_form(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = agents().file(AGENTS_FILE, AIDER_FILE).refuse(AGENTS_FILE, "disk full");
    let (trees, calls) = page.press(cx, &staged, &["ag-edit-aider", "ag-save"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("Could not save programs.json") && tree.contains("disk full"), "{tree}");
    assert!(tree.contains("ag-save") && tree.contains("edit aider"), "the form stays to try again: {tree}");
    assert!(calls.borrow().writes.is_empty());
    assert_eq!(calls.borrow().files[AGENTS_FILE], AIDER_FILE, "byte-identical");
}

#[gpui::test]
fn agents_page_long_names_and_commands_are_cut_in_their_cells_and_keep_the_links(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = "An Extremely Long Custom Agent Name 40ch";
    assert_eq!(name.chars().count(), 40);
    let run: Vec<String> = std::iter::once(r"C:\Users\someone\AppData\Local\Programs\very-long-agent\bin\agent.exe".to_owned())
        .chain((0..30).map(|i| format!("--option-{i}=value-{i}")))
        .collect();
    let mut list = agents_fixture();
    list.as_array_mut().unwrap().push(json!({"key":"long","name":name,"icon":"icons/agent.svg","tint":true,"run":run.clone(),"slot":9,"custom":true,"installed":true}));
    let (trees, _) = Page::settings("agents").value("knownAgentsList", list).press(cx, &staged, &["ag-edit-long"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("edit long"), "the edit link of the long row works: {tree}");
    let name_cell = holder(tree, &text(name));
    assert!(name_cell.contains(".truncate") && name_cell.contains(".flex_none"), "{name_cell}");
    let command_cell = holder(tree, &text(&run.join(" ")));
    assert!(command_cell.contains(".truncate") && command_cell.contains(".min_w[Number(0.0)]"), "{command_cell}");
    let links = holder(tree, ":id[Str(\"ag-rm-long\")]");
    assert!(links.contains(".flex_none") && links.contains(".w[Number(110.0)]"), "the links keep their place: {links}");
}

// Alerts ---------------------------------------------------------------

#[gpui::test]
fn settings_alerts_sound_switch_turns_sounds_off_and_on_keeping_the_chosen_files(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (before, want) in [
        (None, json!({"sounds":{"enabled":false}})),
        (Some(r#"{"sounds":{"enabled":false,"done":"/x/done.mp3"}}"#), json!({"sounds":{"enabled":true,"done":"/x/done.mp3"}})),
    ] {
        let (_, calls) = Page::settings("alerts").settings_file(before).press(cx, &staged, &["st-sounds"]);
        assert_eq!(last_written(&calls), want, "{before:?}");
    }
}

#[gpui::test]
fn settings_alerts_sound_switch_clicked_twice_before_it_redraws_turns_off_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = Page::settings("alerts").cas().press_twice(cx, &staged, &["st-sounds"]);
    let writes = written(&calls, SETTINGS_FILE);
    assert!(!writes.is_empty() && writes.iter().all(|w| *w == json!({"sounds":{"enabled":false}})), "{writes:?}");
}

#[gpui::test]
fn settings_alerts_play_buttons_play_the_blocked_and_done_sounds(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, sound) in [("st-play-blocked", "blocked"), ("st-play-done", "done")] {
        let (_, calls) = Page::settings("alerts").press(cx, &staged, &[id]);
        assert_eq!(effects(&calls, "playSound"), [json!([sound])], "{id}");
        assert!(calls.borrow().writes.is_empty(), "{id}");
    }
}

#[gpui::test]
fn settings_alerts_sound_rows_name_only_the_file_of_a_long_windows_or_posix_path(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let file = r#"{"sounds":{"done":"C:\\Users\\someone\\Music\\HyperOx alerts\\a-very-long-sound-name-for-finished-builds.mp3","blocked":"/home/someone/sounds/needs-you.mp3"}}"#;
    let (trees, calls) = Page::settings("alerts").settings_file(Some(file)).press(cx, &staged, &["st-play-done"]);
    assert_eq!(effects(&calls, "playSound"), [json!(["done"])]);
    let tree = trees.last().unwrap();
    for name in ["a-very-long-sound-name-for-finished-builds.mp3", "needs-you.mp3"] {
        assert!(tree.contains(&text(name)), "{name}: {tree}");
    }
    assert!(!tree.contains("someone"), "the folders are left out: {tree}");
    let button = holder(tree, ":id[Str(\"st-play-done\")]");
    assert!(button.contains(".flex_none"), "Play keeps its place beside a long name: {button}");
    // An empty name is HyperOx's own sound.
    let (trees, _) = Page::settings("alerts").settings_file(Some(r#"{"sounds":{"done":""}}"#)).press(cx, &staged, &["st-play-done"]);
    assert!(trees.last().unwrap().contains(&text("Hyper-0x's sound")), "{}", trees.last().unwrap());
}

// A refused write (a full disk, a read-only file) must not look like a saved change.
#[gpui::test]
fn settings_alerts_a_change_the_disk_refuses_is_said_on_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = Page::settings("alerts");
    assert!(page.values["theme"]["blocked"].is_string(), "{}", page.values["theme"]);
    let blocked = format!(".text_color[Str({})]", page.values["theme"]["blocked"]);
    let (saved, _) = page.settings_file(Some("{}")).press(cx, &staged, &["st-sounds"]);
    let (refused, calls) = Page::settings("alerts").settings_file(Some("{}")).refuse(SETTINGS_FILE, "disk full").press(cx, &staged, &["st-sounds"]);
    assert!(calls.borrow().writes.is_empty() && !calls.borrow().attempts.is_empty(), "{:?}", calls.borrow().attempts);
    assert_eq!(calls.borrow().files[SETTINGS_FILE], "{}");
    let warnings = |tree: &str| tree.lines().filter(|l| l.contains(&blocked)).count();
    assert!(
        warnings(refused.last().unwrap()) > warnings(saved.last().unwrap()),
        "the page says the change was not saved: {}",
        refused.last().unwrap()
    );
}

// 0x Modes -------------------------------------------------------------

#[gpui::test]
fn settings_0x_modes_refresh_asks_the_core_once_and_shows_the_answer(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let saved = gate_stats_reply(0, r#"{"tokens_saved":12345,"outputs":17}"#);
    let (trees, calls) = Page::settings("modes").reply("gate stats", saved.clone()).press(cx, &staged, &["st-modes-refresh"]);
    assert_eq!(gate_stats_calls(&calls), 1);
    assert!(trees.last().unwrap().contains("Tokens saved: 12,345"), "{}", trees.last().unwrap());
    // A double click asks once: the second press finds the first still running.
    let (_, calls) = Page::settings("modes").reply("gate stats", saved).press_twice(cx, &staged, &["st-modes-refresh"]);
    assert_eq!(gate_stats_calls(&calls), 1);
    // The core fails: a dash, and Refresh is back.
    let (trees, calls) = Page::settings("modes").reply("gate stats", gate_stats_reply(1, "")).press(cx, &staged, &["st-modes-refresh"]);
    assert_eq!(gate_stats_calls(&calls), 1);
    let tree = trees.last().unwrap();
    assert!(tree.contains("Tokens saved: \u{2014}") && label_of(tree, "st-modes-refresh") == text("Refresh"), "{tree}");
}

// 0x Modes: Pavii Memory ----------------------------------------------

// 0x Modes with a stand-in for the app's `memory()` and `memoryAction()`, and `pavii_memory` in the file. With
// `fails`, every action is refused: "set-model" with the key in its words, the others in words for the person.
fn memory_page(now: Value, on: bool, fails: bool) -> Page {
    let file = if on { r#"{"zoom":2,"pavii_memory":true}"# } else { r#"{"zoom":2}"# };
    Page::settings("modes").settings_file(Some(file)).host(move |host, calls| {
        host.function("memory", move |_| Ok(super::to_host(&now))).function("memoryAction", move |a| {
            let args: Vec<Value> = (0..2).filter_map(|i| a.get(i).map(super::from_host)).filter(|v| !v.is_null()).collect();
            let why = if args.first() == Some(&json!("set-model")) { "refused sk-marker" } else { "It is still in use" };
            calls.borrow_mut().effects.push(("memoryAction".into(), args));
            if fails { Err(HostError::new(why)) } else { Ok(HostValue::Null) }
        })
    })
}

fn memory_now(state: &str) -> Value {
    json!({"state": state, "size": 1_800_000_000u64, "step": 2, "steps": 4, "reason": null, "tokensToday": 12400, "dailyTokens": 150000, "model": null, "projects": null})
}

#[gpui::test]
fn settings_0x_modes_memory_with_the_default_stand_in_is_off_and_starts_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Only the action is replaced, to see that none is asked; `memory()` is the fixture's own.
    let page = || Page::settings("modes").host(|host, calls| {
        host.function("memoryAction", move |_| {
            calls.borrow_mut().effects.push(("memoryAction".into(), Vec::new()));
            Ok(HostValue::Null)
        })
    });
    let (trees, calls) = page().press(cx, &staged, &[]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("\"st-memory-row\"") && tree.contains("Notes are stored on this computer.") && !tree.contains("\"st-memory-remove\""), "{tree}");
    assert!(calls.borrow().writes.is_empty() && effects(&calls, "memoryAction").is_empty());
    // The switch is off: pressing it turns memory on, and that alone starts nothing.
    let (_, calls) = page().press(cx, &staged, &["st-memory"]);
    assert_eq!(last_written(&calls), json!({"pavii_memory": true}));
    assert!(effects(&calls, "memoryAction").is_empty());
}

#[gpui::test]
fn settings_0x_modes_memory_each_state_shows_its_text_and_buttons(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let states: [(&str, &str, &[&str]); 11] = [
        ("needs-node", "uses Node.js 20 or newer", &["node", "check"]),
        ("not-set-up", "Setup downloads about 1.8 GB, once.", &["setup", "not-now"]),
        ("setting-up", "Step 2 of 4.", &["cancel"]),
        ("setup-failed", "Setup stopped: unknown reason. What arrived is kept.", &["retry"]),
        ("needs-model", "Choose the AI model that writes the notes", &["save"]),
        ("starting", "Getting ready.", &[]),
        ("on", "On. 12,400 of 150,000 tokens used today. New Claude tabs use it.", &["projects", "model"]),
        ("resting", "Ready. It starts with your next agent.", &["projects"]),
        ("waiting-memory", "Waiting for free memory (1.5 GB).", &[]),
        ("model-problem", "The model did not answer.", &["model", "retry"]),
        ("failed", "The memory engine did not start.", &["model", "retry"]),
    ];
    for (state, shown, buttons) in states {
        let (trees, calls) = memory_page(memory_now(state), true, false).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(shown), "{state}: {tree}");
        for id in ["node", "check", "setup", "not-now", "cancel", "retry", "save", "projects", "model", "remove", "stop"] {
            assert_eq!(tree.contains(&format!("\"st-memory-{id}\"")), buttons.contains(&id), "{state} {id}: {tree}");
        }
        assert!(effects(&calls, "memoryAction").is_empty(), "{state}: showing starts nothing");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_switch_and_not_now_change_only_their_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (on, id, want) in [(false, "st-memory", json!({"zoom": 2, "pavii_memory": true})), (true, "st-memory", json!({"zoom": 2})), (true, "st-memory-not-now", json!({"zoom": 2}))] {
        let (_, calls) = memory_page(memory_now("not-set-up"), on, false).press(cx, &staged, &[id]);
        assert_eq!(last_written(&calls), want, "{id}");
        assert!(effects(&calls, "memoryAction").is_empty(), "{id}");
    }
    let (_, calls) = memory_page(memory_now("not-set-up"), true, false).press_twice(cx, &staged, &["st-memory-setup"]);
    assert_eq!(effects(&calls, "memoryAction"), [json!(["setup"])]);
}

#[gpui::test]
fn settings_0x_modes_memory_key_is_sent_once_and_emptied_even_when_saving_fails(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let typed = "this.memory.name.set_value('a-model'); this.memory.key.set_value(' sk-marker ');";
    let sent = [json!(["set-model", {"provider": "anthropic", "model": "a-model", "key": "sk-marker"}])];
    for fails in [false, true] {
        let page = || memory_page(memory_now("needs-model"), true, fails).setup(typed);
        let (_, calls) = page().press_twice(cx, &staged, &["st-memory-save"]);
        assert_eq!(effects(&calls, "memoryAction"), sent, "fails: {fails}");
        // The second Save finds the field empty.
        let (trees, calls) = page().press(cx, &staged, &["st-memory-save", "st-memory-save"]);
        assert_eq!(effects(&calls, "memoryAction"), sent, "fails: {fails}");
        let tree = trees.last().unwrap();
        assert!(tree.contains("Enter the API key for this provider.") && !tree.contains("sk-marker"), "{tree}");
        assert!(calls.borrow().writes.is_empty(), "the key is not in settings");
    }
    let (trees, _) = memory_page(memory_now("needs-model"), true, true).setup(typed).press(cx, &staged, &["st-memory-save"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("Try again.") && !tree.contains("sk-marker"), "a refusal is said without its text: {tree}");
}

#[gpui::test]
fn settings_0x_modes_memory_deletes_and_forget_ask_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut now = memory_now("on");
    now["projects"] = json!([{"bank": "b1", "name": "one", "notes": 3, "last": "2026-12-29T10:00:00Z"}]);
    for (ask, action) in [("forget-0", json!(["forget", {"bank": "b1"}])), ("delete-all", json!(["delete-all"]))] {
        let yes = if ask == "forget-0" { "st-memory-forget-yes" } else { "st-memory-delete-all-yes" };
        let ids = ["st-memory-projects", &format!("st-memory-{ask}")];
        let (_, calls) = memory_page(now.clone(), true, false).press(cx, &staged, &ids);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["projects"])], "{ask}: asking deletes nothing");
        let (_, calls) = memory_page(now.clone(), true, false).press(cx, &staged, &[ids[0], ids[1], yes]);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["projects"]), action], "{ask}");
    }
    let mut off = memory_now("off");
    off["setUp"] = json!(true);
    let (_, calls) = memory_page(off.clone(), false, false).press(cx, &staged, &["st-memory-remove"]);
    assert!(effects(&calls, "memoryAction").is_empty());
    let (_, calls) = memory_page(off, false, false).press(cx, &staged, &["st-memory-remove", "st-memory-remove-yes"]);
    assert_eq!(effects(&calls, "memoryAction"), [json!(["remove"])]);
    now["projects"] = json!([]);
    let (trees, _) = memory_page(now, true, false).press(cx, &staged, &["st-memory-projects"]);
    assert!(trees.last().unwrap().contains("No notes yet"), "{}", trees.last().unwrap());
}

// `memory()` answers `first`, and `then` once `after` controls were pressed.
fn memory_moving(first: Value, then: Value, after: usize) -> Page {
    let mut page = memory_page(Value::Null, true, false);
    let edit = page.host.take().unwrap();
    page.host(move |host, calls| {
        edit(host, calls.clone()).function("memory", move |_| {
            let pressed = calls.borrow().shared.get("test.clicked").and_then(Value::as_array).map_or(0, Vec::len);
            Ok(super::to_host(if pressed < after { &first } else { &then }))
        })
    })
}

// The engine is on, with these projects as (bank, name).
fn memory_projects(projects: &[(&str, &str)]) -> Value {
    let mut now = memory_now("on");
    now["projects"] = projects.iter().map(|(bank, name)| json!({"bank": bank, "name": name, "notes": 3, "last": null})).collect();
    now
}

const MEMORY_LIST: &str = "this.memory.open = true;";

#[gpui::test]
fn settings_0x_modes_memory_an_unknown_or_missing_state_has_no_buttons_and_can_be_turned_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut none = memory_now("");
    none.as_object_mut().unwrap().remove("state");
    for now in [memory_now("from-a-newer-app"), memory_now("ON"), memory_now(""), none] {
        let (trees, _) = memory_page(now.clone(), true, false).setup(MEMORY_LIST).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains("Notes are stored on this computer."), "{now}: {tree}");
        assert!(!tree.replace("\"st-memory-row\"", "").contains("\"st-memory-"), "{now}: only the switch: {tree}");
        let (_, calls) = memory_page(now.clone(), true, false).press(cx, &staged, &["st-memory"]);
        assert_eq!(last_written(&calls), json!({"zoom": 2}), "{now}");
        assert!(effects(&calls, "memoryAction").is_empty(), "{now}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_missing_or_null_fields_never_show_as_nan_or_undefined(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut broken = Vec::new();
    for state in ["needs-node", "not-set-up", "setting-up", "setup-failed", "needs-model", "starting", "on", "resting", "waiting-memory", "model-problem", "failed"] {
        let nulls = json!({"state": state, "size": null, "reason": null, "step": null, "steps": null, "done": null, "total": null, "tokensToday": null, "dailyTokens": null, "model": null, "projects": null, "setUp": null});
        for now in [json!({"state": state}), nulls] {
            // The list and the model form are open where the state has them.
            let (trees, _) = memory_page(now.clone(), true, false).setup(MEMORY_LIST).setup("this.memory.change = true;").press(cx, &staged, &[]);
            broken.extend(trees.last().unwrap().lines().filter(|l| l.contains("NaN") || l.contains("undefined")).map(|l| format!("{now}: {}", l.trim())));
        }
    }
    assert!(broken.is_empty(), "{broken:#?}");
}

#[gpui::test]
fn settings_0x_modes_memory_limit_is_reached_at_the_exact_number_and_not_one_below(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let reached = "Today's limit is reached. New notes are saved tomorrow.";
    for (used, want) in [
        (0, "On. 0 of 150,000 tokens used today. New Claude tabs use it."),
        (999, "On. 999 of 150,000 tokens used today. New Claude tabs use it."),
        (1000, "On. 1,000 of 150,000 tokens used today. New Claude tabs use it."),
        (149_999, "On. 149,999 of 150,000 tokens used today. New Claude tabs use it."),
        (150_000, reached),
        (150_001, reached),
    ] {
        let mut now = memory_now("on");
        now["tokensToday"] = json!(used);
        let (trees, _) = memory_page(now, true, false).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&text(want)), "{used}: {tree}");
        assert!(tree.contains("\"st-memory-projects\"") && tree.contains("\"st-memory-model\""), "{used}: {tree}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_setup_shows_its_step_the_bytes_and_the_reason_it_stopped(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, reason, done, total, want) in [
        ("setting-up", "installing the engine", json!(null), json!(null), "Step 2 of 4: installing the engine."),
        ("setting-up", "installing the engine", json!(0), json!(0), "Step 2 of 4: installing the engine."),
        ("setting-up", "downloading the models", json!(0), json!(600_000_000), "Step 2 of 4: downloading the models. 0 of 600 MB"),
        ("setting-up", "downloading the models", json!(600_000_000), json!(600_000_000), "Step 2 of 4: downloading the models. 600 of 600 MB"),
        ("setup-failed", "", json!(null), json!(null), "Setup stopped: unknown reason. What arrived is kept."),
        ("setup-failed", "The disk is full.", json!(null), json!(null), "Setup stopped: The disk is full. What arrived is kept."),
        ("setup-failed", r"C:\Users\Ünï 用户\pavii-memory: Access is denied", json!(null), json!(null), r"Setup stopped: C:\Users\Ünï 用户\pavii-memory: Access is denied. What arrived is kept."),
    ] {
        let mut now = memory_now(state);
        (now["reason"], now["done"], now["total"]) = (json!(reason), done, total);
        let (trees, _) = memory_page(now, true, false).press(cx, &staged, &[]);
        assert!(trees.last().unwrap().contains(&text(want)), "{want}: {}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_0x_modes_memory_each_button_asks_once_for_its_own_action_even_when_double_clicked(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, id, action) in [
        ("needs-node", "check", "check"),
        ("setting-up", "cancel", "cancel"),
        ("setup-failed", "retry", "setup"),
        ("model-problem", "retry", "start"),
        ("failed", "retry", "start"),
        ("on", "projects", "projects"),
        ("resting", "projects", "start"),
    ] {
        let (_, calls) = memory_page(memory_now(state), true, false).press_twice(cx, &staged, &[&format!("st-memory-{id}")]);
        assert_eq!(effects(&calls, "memoryAction"), [json!([action])], "{state} {id}");
        assert!(calls.borrow().writes.is_empty(), "{state} {id}");
    }
    let (_, calls) = memory_page(memory_now("needs-node"), true, false).press(cx, &staged, &["st-memory-node"]);
    assert_eq!(effects(&calls, "openLink"), [json!(["https://nodejs.org"])]);
    assert!(effects(&calls, "memoryAction").is_empty());
}

#[gpui::test]
fn settings_0x_modes_memory_cancel_deletes_nothing_and_a_double_click_deletes_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut off = memory_now("off");
    off["setUp"] = json!(true);
    for (now, on, ask, question, action) in [
        (memory_projects(&[("b1", "one")]), true, "forget-0", "forget", json!(["forget", {"bank": "b1"}])),
        (memory_projects(&[("b1", "one")]), true, "delete-all", "delete-all", json!(["delete-all"])),
        (memory_projects(&[]), true, "delete-all", "delete-all", json!(["delete-all"])),
        (off, false, "remove", "remove", json!(["remove"])),
    ] {
        let [ask, no, yes] = [format!("st-memory-{ask}"), format!("st-memory-{question}-no"), format!("st-memory-{question}-yes")];
        let page = |fails| memory_page(now.clone(), on, fails).setup(MEMORY_LIST);
        let (trees, calls) = page(false).press(cx, &staged, &[&ask, &no]);
        let tree = trees.last().unwrap();
        assert!(effects(&calls, "memoryAction").is_empty(), "{ask}: Cancel");
        assert!(tree.contains(&format!("\"{ask}\"")) && !tree.contains(&yes), "{ask}: the question is gone: {tree}");
        // The second click of a double click does not answer the question.
        let (trees, calls) = page(false).press_twice(cx, &staged, &[&ask]);
        assert!(effects(&calls, "memoryAction").is_empty() && trees.last().unwrap().contains(&yes), "{ask}: {}", trees.last().unwrap());
        let (trees, calls) = page(true).press_twice(cx, &staged, &[&ask, &yes]);
        let tree = trees.last().unwrap();
        assert_eq!(effects(&calls, "memoryAction"), [action], "{ask}: once, also when refused");
        assert!(tree.contains("It is still in use") && !tree.contains("That didn't work.") && !tree.contains(&yes), "{ask}: {tree}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_shows_a_problem_a_failed_save_and_what_is_left_to_remove(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for on in [false, true] {
        let mut now = memory_now(if on { "on" } else { "off" });
        (now["problem"], now["canStop"]) = (json!("It still runs."), json!(true));
        let (_, calls) = memory_page(now.clone(), on, false).press_twice(cx, &staged, &["st-memory-stop"]);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["stop"])], "on: {on}");
        let (trees, _) = memory_page(now.clone(), on, true).press(cx, &staged, &["st-memory-stop"]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&text("It still runs.")) && tree.contains("It is still in use"), "on: {on}: {tree}");
        now["canStop"] = json!(false);
        let (trees, _) = memory_page(now, on, false).press(cx, &staged, &[]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&text("It still runs.")) && !tree.contains("\"st-memory-stop\""), "on: {on}: {tree}");
    }

    // Also with today's limit reached, and never while off.
    let mut now = memory_now("on");
    (now["saveFailed"], now["tokensToday"]) = (json!(true), json!(150_000));
    for on in [true, false] {
        let (trees, _) = memory_page(now.clone(), on, false).press(cx, &staged, &[]);
        assert_eq!(trees.last().unwrap().contains("the last notes could not be saved"), on, "{}", trees.last().unwrap());
    }

    for (set_up, installed) in [(true, true), (false, true), (false, false)] {
        let mut now = memory_now("off");
        (now["setUp"], now["installed"]) = (json!(set_up), json!(installed));
        let (trees, _) = memory_page(now, false, false).press(cx, &staged, &[]);
        assert_eq!(trees.last().unwrap().contains("\"st-memory-remove\""), installed, "set up: {set_up}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_forget_hits_the_asked_one_of_two_projects_with_the_same_name(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = || memory_page(memory_projects(&[("b1", "api"), ("b2", "api")]), true, false).setup(MEMORY_LIST);
    for (asked, bank) in [(vec!["st-memory-forget-0"], "b1"), (vec!["st-memory-forget-1"], "b2"), (vec!["st-memory-forget-0", "st-memory-forget-1"], "b2"), (vec!["st-memory-delete-all", "st-memory-forget-0"], "b1")] {
        let (trees, _) = page().press(cx, &staged, &asked);
        let tree = trees.last().unwrap();
        assert_eq!((tree.matches("Forget the notes of api?").count(), tree.matches("Delete all notes and logs?").count()), (1, 0), "{asked:?}: one question: {tree}");
        let (_, calls) = page().press(cx, &staged, &[asked.as_slice(), &["st-memory-forget-yes"]].concat());
        assert_eq!(effects(&calls, "memoryAction"), [json!(["forget", {"bank": bank}])], "{asked:?}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_a_forget_question_follows_its_project_when_the_list_changes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let first = memory_projects(&[("b1", "one"), ("b2", "two")]);
    // New order: the row asked about is another one now.
    let moved = memory_projects(&[("b2", "two"), ("b3", "three"), ("b1", "one")]);
    let (trees, calls) = memory_moving(first.clone(), moved, 1).setup(MEMORY_LIST).press(cx, &staged, &["st-memory-forget-0", "st-memory-forget-yes"]);
    assert!(trees.iter().any(|t| t.contains("text \"three\"") && t.contains("Forget the notes of one?")), "{}", trees.last().unwrap());
    assert!(trees.iter().all(|t| !t.contains("Forget the notes of two?")));
    assert_eq!(effects(&calls, "memoryAction"), [json!(["forget", {"bank": "b1"}])]);
    // Gone, replaced by one of the same name, or the list is not there: no question is left.
    let mut unloaded = memory_now("on");
    unloaded["projects"] = Value::Null;
    for then in [memory_projects(&[("b2", "two")]), memory_projects(&[("b9", "one")]), memory_projects(&[]), unloaded] {
        let (trees, calls) = memory_moving(first.clone(), then.clone(), 1).setup(MEMORY_LIST).press(cx, &staged, &["st-memory-forget-0"]);
        let tree = trees.last().unwrap();
        assert!(tree.contains("\"st-memory-list\"") && !tree.contains("Forget the notes of") && !tree.contains("st-memory-forget-yes"), "{then}: {tree}");
        assert!(effects(&calls, "memoryAction").is_empty(), "{then}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_change_model_keeps_the_saved_key_only_for_its_own_provider(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut now = memory_now("on");
    now["model"] = json!({"provider": "anthropic", "name": "a-model"});
    let sent = |provider: &str, key: &str| vec![json!(["set-model", {"provider": provider, "model": "a-model", "key": key}])];
    for (typed, providers, want) in [
        ("", vec![], sent("anthropic", "")),
        ("sk-marker", vec![], sent("anthropic", "sk-marker")),
        ("", vec!["openai", "anthropic"], sent("anthropic", "")),
        ("sk-marker", vec!["openai"], vec![]),
        ("sk-marker", vec!["openai", "anthropic"], sent("anthropic", "")),
        ("sk-marker", vec!["anthropic"], sent("anthropic", "sk-marker")),
        ("", vec!["openai"], vec![]),
        ("   ", vec!["gemini"], vec![]),
        ("sk-marker", vec!["ollama"], sent("ollama", "")),
        ("sk-marker", vec!["lmstudio"], sent("lmstudio", "")),
    ] {
        let picks: Vec<String> = providers.iter().map(|p| format!("st-memory-provider-{p}")).collect();
        let mut ids = vec!["st-memory-model"];
        ids.extend(picks.iter().map(String::as_str));
        ids.push("st-memory-save");
        let typing = format!("this.memory.key.set_value('{typed}');");
        let (trees, calls) = memory_page(now.clone(), true, false).setup(&typing).press(cx, &staged, &ids);
        let tree = trees.last().unwrap();
        assert_eq!(effects(&calls, "memoryAction"), want, "{typed:?} {providers:?}");
        // Saved: the form closes. Not sent: it stays and says why.
        assert_eq!(tree.contains("\"st-memory-form\""), want.is_empty(), "{typed:?} {providers:?}: {tree}");
        assert_eq!(tree.contains("Enter the API key for this provider."), want.is_empty(), "{typed:?} {providers:?}: {tree}");
        assert!(trees.iter().all(|t| !t.contains("sk-marker")), "{providers:?}: the key is never in the page tree");
        assert!(calls.borrow().writes.is_empty(), "{providers:?}: nor in settings.json");
    }
    // Also where the engine did not start, which the model may be the reason for.
    for state in ["on", "failed"] {
        now["state"] = json!(state);
        for fails in [false, true] {
            let page = memory_page(now.clone(), true, fails).setup("this.memory.key.set_value('sk-marker');");
            let (trees, calls) = page.press(cx, &staged, &["st-memory-model", "st-memory-save"]);
            assert_eq!(effects(&calls, "memoryAction"), sent("anthropic", "sk-marker"), "{state}");
            let tree = trees.last().unwrap();
            assert_eq!(tree.contains("\"st-memory-form\""), fails, "{state}: a refused change stays open: {tree}");
            assert_eq!(tree.contains("That didn't work. Try again."), fails, "{state}: {tree}");
            assert!(trees.iter().all(|t| !t.contains("sk-marker")), "{state}: nor in a refusal");
        }
    }
}

#[gpui::test]
fn settings_0x_modes_memory_a_key_typed_before_picking_a_local_model_is_gone_after_save(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = || memory_page(memory_now("needs-model"), true, false).setup("this.memory.name.set_value('a-model'); this.memory.key.set_value('sk-marker');");
    for provider in ["ollama", "lmstudio"] {
        let pick = format!("st-memory-provider-{provider}");
        let (trees, _) = page().press(cx, &staged, &[&pick]);
        let tree = trees.last().unwrap();
        assert!(tree.contains("Nothing leaves this computer for this step.") && !tree.contains("Text from your sessions"), "{provider}: {tree}");
        let (trees, calls) = page().press(cx, &staged, &[&pick, "st-memory-save", "st-memory-provider-openai", "st-memory-save"]);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["set-model", {"provider": provider, "model": "a-model", "key": ""}])], "the old key goes to nobody");
        let tree = trees.last().unwrap();
        assert!(tree.contains("Enter the API key for this provider.") && tree.contains("Text from your sessions, with known secret formats hidden, goes to this model."), "{tree}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_an_empty_model_name_sends_nothing_and_still_empties_the_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for name in [json!(null), json!({"provider": "anthropic", "name": "  "})] {
        let (mut first, mut then) = (memory_now("on"), memory_now("on"));
        first["model"] = name.clone();
        then["model"] = json!({"provider": "anthropic", "name": "a-model"});
        // The name is there the second time; what is sent then shows what is left in the key field.
        let page = memory_moving(first, then, 2).setup("this.memory.key.set_value('sk-marker');");
        let (trees, calls) = page.press(cx, &staged, &["st-memory-model", "st-memory-save", "st-memory-model", "st-memory-save"]);
        assert!(trees.iter().any(|t| t.contains("Enter a model name.")), "{name}: {}", trees.last().unwrap());
        assert_eq!(effects(&calls, "memoryAction"), [json!(["set-model", {"provider": "anthropic", "model": "a-model", "key": ""}])], "{name}");
    }
}

// What the page draws of an input is its handle, so the mask itself is checked where it is set.
#[test]
fn settings_0x_modes_memory_key_field_is_masked_and_never_unmasked() {
    let js = include_str!("../../defaults/frame/settings/memory.js");
    assert_eq!(js.matches("set_masked(").count(), 1);
    assert!(js.contains("page.memory.key.set_masked(true);"));
}

#[gpui::test]
fn settings_0x_modes_memory_leaving_the_page_or_cancel_drops_the_typed_key_and_the_question(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut now = memory_projects(&[("b1", "one")]);
    now["model"] = json!({"provider": "anthropic", "name": "a-model"});
    let page = |now: &Value, on| memory_page(now.clone(), on, false).value("window", macos()).setup(MEMORY_LIST).setup("this.memory.key.set_value('sk-marker');");
    let away = ["st-s-info", "st-s-modes"];
    for leave in [&away[..], &["st-memory-form-cancel"]] {
        let ids = [&["st-memory-model"][..], leave].concat();
        let (trees, _) = page(&now, true).press(cx, &staged, &ids);
        assert!(!trees.last().unwrap().contains("\"st-memory-form\""), "{leave:?}: {}", trees.last().unwrap());
        let (_, calls) = page(&now, true).press(cx, &staged, &[ids.as_slice(), &["st-memory-model", "st-memory-save"]].concat());
        assert_eq!(effects(&calls, "memoryAction"), [json!(["set-model", {"provider": "anthropic", "model": "a-model", "key": ""}])], "{leave:?}");
    }
    let mut off = memory_now("off");
    off["setUp"] = json!(true);
    for (now, on, ask) in [(&now, true, "st-memory-forget-0"), (&now, true, "st-memory-delete-all"), (&off, false, "st-memory-remove")] {
        let (trees, calls) = page(now, on).press(cx, &staged, &[ask, away[0], away[1]]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&format!("\"{ask}\"")) && !tree.contains("-yes\""), "{ask}: {tree}");
        assert!(effects(&calls, "memoryAction").is_empty(), "{ask}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_switching_off_takes_the_form_the_list_and_the_question_away(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for ask in ["st-memory-forget-0", "st-memory-delete-all"] {
        let page = memory_page(memory_projects(&[("b1", "one")]), true, false).setup(MEMORY_LIST);
        let (trees, calls) = page.press(cx, &staged, &["st-memory-model", ask, "st-memory"]);
        assert!(trees.iter().any(|t| t.contains("\"st-memory-form\"") && t.contains("\"st-memory-list\"") && t.contains("-yes\"")), "all three were open");
        let tree = trees.last().unwrap();
        assert!(tree.contains("Notes are stored on this computer.") && !tree.replace("\"st-memory-row\"", "").contains("\"st-memory-"), "{ask}: {tree}");
        assert_eq!(last_written(&calls), json!({"zoom": 2}), "{ask}");
        assert!(effects(&calls, "memoryAction").is_empty(), "{ask}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_switch_keeps_every_other_key_and_an_odd_value_counts_as_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let file = |value: Value| json!({"zoom": 1.25, "token_saver": false, "mods": {"m": {"allow": true}}, "my own \u{dc}n\u{ef}": [1, {"a": null}], "pavii_memory": value});
    let mut without = file(json!(null));
    without.as_object_mut().unwrap().remove("pavii_memory");
    for value in [json!("true"), json!(1), json!(null), json!([true]), json!(false)] {
        let page = || memory_page(memory_now("on"), false, false).settings_file(Some(&file(value.clone()).to_string()));
        let (trees, _) = page().press(cx, &staged, &[]);
        assert!(!trees.last().unwrap().contains("tokens used today"), "{value} is off: {}", trees.last().unwrap());
        let (_, calls) = page().press_twice(cx, &staged, &["st-memory"]);
        assert_eq!(last_written(&calls), file(json!(true)), "{value}: a double click turns it on");
    }
    let (_, calls) = memory_page(memory_now("on"), true, false).settings_file(Some(&file(json!(true)).to_string())).press_twice(cx, &staged, &["st-memory"]);
    assert_eq!(last_written(&calls), without);
}

#[gpui::test]
fn settings_0x_modes_memory_list_shows_counts_and_long_or_odd_names_whole(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "a-really-long-project-name-".repeat(40);
    let names = [long.as_str(), r"C:\Users\Ünï 用户\my repo", "\u{202e}\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{1f600}", "\"quotes\" <b>&amp; ${x}"];
    let mut now = memory_now("on");
    now["projects"] = names.iter().zip([0, 1, 2, 12345]).enumerate().map(|(i, (name, notes))| json!({"bank": format!("b{i}"), "name": name, "notes": notes, "last": null})).collect();
    now["projects"][2]["last"] = json!("2026-12-29T12:00:00Z");
    for (i, name) in names.iter().enumerate() {
        let (trees, _) = memory_page(now.clone(), true, false).setup(MEMORY_LIST).press(cx, &staged, &[&format!("st-memory-forget-{i}")]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&text(name)) && tree.contains(&text(&format!("Forget the notes of {name}?"))), "{name}: {tree}");
        for notes in [text("0 notes"), text("1 note"), text("12,345 notes"), "text \"2 notes \u{b7} last ".to_owned()] {
            assert!(tree.contains(&notes), "{notes}: {tree}");
        }
        assert!(!tree.contains("Invalid Date"), "{tree}");
        let button = holder(tree, &format!(":id[Str(\"st-memory-forget-{i}\")]"));
        assert!(button.contains(".flex_none"), "the name does not squeeze the button out: {button}");
        let column = ancestors(tree, &text(name))[1];
        assert!(column.contains(".min_w[Number(0.0)]") && column.contains(".flex_1"), "the name gives way: {column}");
    }
}

// A page that takes longer than the render limit (50 ms of script) fails to describe: all of Settings would be an error.
#[gpui::test]
fn settings_0x_modes_memory_hundreds_of_projects_stay_inside_the_render_limit(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let many: Vec<(String, String)> = (0..500).map(|i| (format!("b{i}"), format!("project-{i}"))).collect();
    let many: Vec<(&str, &str)> = many.iter().map(|(bank, name)| (bank.as_str(), name.as_str())).collect();
    let page = memory_page(memory_projects(&many), true, false).setup(MEMORY_LIST);
    let (trees, calls) = page.press(cx, &staged, &["st-memory-delete-all", "st-memory-forget-0", "st-memory-forget-yes"]);
    assert_eq!(effects(&calls, "memoryAction"), [json!(["forget", {"bank": "b0"}])]);
    assert!(trees.last().unwrap().contains("text \"project-0\""));
}

#[gpui::test]
fn settings_0x_modes_memory_an_open_list_is_asked_for_again_only_while_on_and_not_loaded(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, on, open, loaded, want) in [
        ("on", true, true, false, vec![json!(["projects"])]),
        ("on", true, true, true, vec![]),
        ("on", true, false, false, vec![]),
        ("on", false, true, false, vec![]),
        ("resting", true, true, false, vec![]),
        ("starting", true, true, false, vec![]),
    ] {
        let mut now = memory_now(state);
        if loaded {
            now["projects"] = json!([]);
        }
        let mut page = memory_page(now, on, false).setup(&format!("this.memory.open = {open};"));
        page.wait_ms = 5200; // one turn of the page's 5 s timer
        let (_, calls) = page.press(cx, &staged, &[]);
        assert_eq!(effects(&calls, "memoryAction"), want, "{state} on={on} open={open} loaded={loaded}");
    }
}

#[gpui::test]
fn settings_0x_modes_memory_change_model_again_drops_a_key_typed_for_another_provider(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut now = memory_now("on");
    now["model"] = json!({"provider": "anthropic", "name": "a-model"});
    // The form is open on OpenAI with a key typed, and Change model is pressed again.
    let page = memory_page(now, true, false).setup("this.memory.change = true; this.memory.provider = 'openai'; this.memory.key.set_value('sk-marker');");
    let (_, calls) = page.press(cx, &staged, &["st-memory-model", "st-memory-save"]);
    assert_eq!(effects(&calls, "memoryAction"), [json!(["set-model", {"provider": "anthropic", "model": "a-model", "key": ""}])]);
}

#[gpui::test]
fn settings_0x_modes_memory_off_and_on_again_brings_nothing_half_done_back(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut now = memory_projects(&[("b1", "one")]);
    now["model"] = json!({"provider": "anthropic", "name": "a-model"});
    let page = || memory_page(now.clone(), true, false).setup(MEMORY_LIST).setup("this.memory.key.set_value('sk-marker');");
    let ids = ["st-memory-model", "st-memory-forget-0", "st-memory", "st-memory"];
    let (trees, _) = page().press(cx, &staged, &ids);
    let tree = trees.last().unwrap();
    assert!(tree.contains("tokens used today") && !tree.contains("\"st-memory-form\"") && !tree.contains("\"st-memory-list\"") && !tree.contains("-yes\""), "{tree}");
    let (_, calls) = page().press(cx, &staged, &[ids.as_slice(), &["st-memory-model", "st-memory-save"]].concat());
    assert_eq!(effects(&calls, "memoryAction"), [json!(["set-model", {"provider": "anthropic", "model": "a-model", "key": ""}])]);
}

#[gpui::test]
fn settings_0x_modes_memory_projects_while_resting_starts_and_the_list_waits_for_on(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Also when the list was left open: the press never closes it, and nothing says Loading.
    for setup in ["", MEMORY_LIST] {
        let (trees, calls) = memory_page(memory_now("resting"), true, false).setup(setup).press(cx, &staged, &["st-memory-projects"]);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["start"])], "{setup}");
        assert!(trees.iter().all(|t| !t.contains("\"st-memory-list\"")), "{}", trees.last().unwrap());
        let page = memory_moving(memory_now("resting"), memory_projects(&[("b1", "one")]), 1).setup(setup);
        let (trees, calls) = page.press(cx, &staged, &["st-memory-projects"]);
        assert_eq!(effects(&calls, "memoryAction"), [json!(["start"])], "{setup}");
        assert!(trees.last().unwrap().contains("text \"one\""), "{}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_0x_modes_memory_show_more_adds_fifty_and_an_asked_row_stays(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let many: Vec<(String, String)> = (0..120).map(|i| (format!("b{i}"), format!("project-{i}"))).collect();
    let mut many: Vec<(&str, &str)> = many.iter().map(|(bank, name)| (bank.as_str(), name.as_str())).collect();
    let first = memory_projects(&many);
    let more = "st-memory-more";
    for (ids, last) in [(vec![], 49), (vec![more], 99), (vec![more, more], 119)] {
        let (trees, _) = memory_page(first.clone(), true, false).setup(MEMORY_LIST).press(cx, &staged, &ids);
        let tree = trees.last().unwrap();
        assert!(tree.contains(&text(&format!("project-{last}"))) && !tree.contains(&text(&format!("project-{}", last + 1))), "{last}: {tree}");
        assert_eq!(tree.contains("\"st-memory-more\""), last < 119, "{tree}");
        assert!(tree.contains("\"st-memory-delete-all\""), "{tree}");
    }
    // The list turns round while the question is open: the asked project is now past the first fifty.
    many.reverse();
    let page = memory_moving(first, memory_projects(&many), 1).setup(MEMORY_LIST);
    let (trees, calls) = page.press(cx, &staged, &["st-memory-forget-0", "st-memory-forget-yes"]);
    assert!(trees.iter().any(|t| t.contains(&text("project-119")) && t.contains(&text("project-0")) && t.contains("Forget the notes of project-0?")));
    assert_eq!(effects(&calls, "memoryAction"), [json!(["forget", {"bank": "b0"}])]);
}

// Mods -----------------------------------------------------------------

#[gpui::test]
fn settings_mods_allow_and_dont_allow_flip_only_that_mod(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let before = r#"{"mods":{"cool-mod":{"allow":false,"hash":"abc"},"other":{"allow":true}}}"#;
    let (trees, calls) = Page::settings("mods").settings_file(Some(before)).press(cx, &staged, &["st-mod-cool-mod"]);
    assert_eq!(last_written(&calls), json!({"mods":{"cool-mod":{"allow":true,"hash":"abc"},"other":{"allow":true}}}));
    assert_eq!(label_of(trees.last().unwrap(), "st-mod-cool-mod"), text("Don't allow"));
    let (trees, calls) = Page::settings("mods").settings_file(Some(before)).press(cx, &staged, &["st-mod-other"]);
    assert_eq!(last_written(&calls), json!({"mods":{"cool-mod":{"allow":false,"hash":"abc"},"other":{"allow":false}}}));
    assert_eq!(label_of(trees.last().unwrap(), "st-mod-other"), text("Allow"));
}

#[gpui::test]
fn settings_mods_a_long_mod_name_keeps_its_button_in_the_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let id = "a-mod-with-a-really-long-name-".repeat(5);
    let before = json!({"mods": {id.clone(): {"allow": false}}}).to_string();
    let (trees, calls) = Page::settings("mods").settings_file(Some(&before)).press(cx, &staged, &[&format!("st-mod-{id}")]);
    assert_eq!(last_written(&calls), json!({"mods": {id.clone(): {"allow": true}}}));
    let tree = trees.last().unwrap();
    assert_eq!(label_of(tree, &format!("st-mod-{id}")), text("Don't allow"));
    let button = holder(tree, &format!(":id[Str(\"st-mod-{id}\")]"));
    assert!(button.contains(".flex_none"), "the button is never squeezed out by the name: {button}");
    let column = ancestors(tree, &text(&id))[1];
    assert!(column.contains(".min_w[Number(0.0)]") && column.contains(".flex_1"), "the name gives way, not the button: {column}");
}

// Updates --------------------------------------------------------------

#[gpui::test]
fn settings_updates_automatic_check_switch_turns_hourly_checks_off_and_on(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (before, want) in [(None, json!({"check_updates": false})), (Some(r#"{"check_updates":false}"#), json!({"check_updates": true}))] {
        let (_, calls) = Page::settings("updates").settings_file(before).press(cx, &staged, &["st-check-updates"]);
        assert_eq!(last_written(&calls), want, "{before:?}");
    }
}

#[gpui::test]
fn settings_updates_check_now_on_either_row_asks_the_app_to_check(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (core, id) in [("current", "st-check-app"), ("current", "st-check-core"), ("managed", "st-check-core")] {
        let (trees, calls) = Page::settings("updates").value("updates", updates("current", core)).press(cx, &staged, &[id]);
        assert_eq!(effects(&calls, "run"), [json!(["app.check_updates"])], "{core} {id}");
        assert!(trees.iter().any(|t| t.contains("\u{2713} Up to date")), "{core} {id}: {}", trees.last().unwrap());
    }
}

#[gpui::test]
fn settings_updates_restart_retry_and_update_core_run_their_commands(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (app, core, id, command) in [
        ("ready", "current", "st-app-update", "app.update"),
        ("current", "error", "st-core-retry", "app.update_core"),
        ("current", "ready", "st-core-update", "app.update_core"),
    ] {
        let (_, calls) = Page::settings("updates").value("updates", updates(app, core)).press(cx, &staged, &[id]);
        assert_eq!(effects(&calls, "run"), [json!([command])], "{id}");
    }
}

#[gpui::test]
fn settings_updates_whats_new_closes_settings_then_opens_the_notes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = Page::settings("updates").press(cx, &staged, &["st-whats-new"]);
    assert_eq!(actions(&calls), [("closeOverlay".to_owned(), json!(["o1"])), ("run".to_owned(), json!(["app.whats_new"]))]);
}

#[gpui::test]
fn settings_updates_a_long_version_keeps_restart_and_whats_new_on_their_row(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "10.200.3000-nightly.20261221+sha.0123456789abcdef0123456789abcdef";
    let mut u = updates("ready", "current");
    u["app"]["ready"] = json!(long);
    let (trees, calls) = Page::settings("updates").value("updates", u).press(cx, &staged, &["st-app-update"]);
    assert_eq!(effects(&calls, "run"), [json!(["app.update"])]);
    let tree = trees.last().unwrap();
    assert!(tree.contains(&format!("{long} is ready.")), "the version shows whole: {tree}");
    assert_eq!(label_of(tree, "st-app-update"), text("Restart to update"));
    let buttons = holder(tree, ":id[Str(\"st-app-update\")]");
    assert!(buttons.contains(".flex_none"), "{buttons}");
    assert_eq!(buttons, holder(tree, ":id[Str(\"st-whats-new\")]"), "both buttons sit in the one group that never shrinks");
}

// Profile --------------------------------------------------------------

fn profile(account: Value) -> Page {
    Page::settings("profile").value("account", account)
}

fn two_accounts() -> Value {
    account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", "sam")], Some("u1"))
}

#[gpui::test]
fn settings_profile_sign_in_button_starts_the_browser_sign_in(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = profile(account_value(&[], None)).press(cx, &staged, &["st-prof-signin"]);
    assert_eq!(actions(&calls), [("accountSignIn".to_owned(), json!([]))]);
    assert!(trees.last().unwrap().contains("st-prof-signin"), "done: the button is back: {}", trees.last().unwrap());
}

#[gpui::test]
fn settings_profile_a_failed_or_cancelled_sign_in_is_said_and_the_button_comes_back(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (why, note) in [
        ("rejected: the browser closed", json!({"title":"Account","body":"rejected: the browser closed","level":"error"})),
        ("cancelled", json!({"title":"Sign-in cancelled","level":"info"})),
    ] {
        let page = profile(account_value(&[], None)).host(move |host, calls| {
            host.async_function("accountSignIn", move |_| {
                calls.borrow_mut().effects.push(("accountSignIn".into(), Vec::new()));
                Ok(async move { Ok(HostValue::Str(why.into())) })
            })
        });
        let (trees, calls) = page.press(cx, &staged, &["st-prof-signin"]);
        assert_eq!(effects(&calls, "notify"), [json!([note])], "{why}");
        let tree = trees.last().unwrap();
        assert!(tree.contains("st-prof-signin") && !tree.contains("Finish signing in"), "{why}: {tree}");
    }
}

// A sign-in that waits until it is cancelled, as the real one does.
fn waiting_sign_in(host: HostModule, calls: Rc<RefCell<Calls>>) -> HostModule {
    let pending: Rc<RefCell<Option<async_channel::Sender<()>>>> = Rc::default();
    let (starting, begun) = (pending.clone(), calls.clone());
    host.async_function("accountSignIn", move |_| {
        begun.borrow_mut().effects.push(("accountSignIn".into(), Vec::new()));
        let (tx, rx) = async_channel::bounded(1);
        *starting.borrow_mut() = Some(tx);
        Ok(async move {
            let _ = rx.recv().await;
            Ok(HostValue::Str("cancelled".into()))
        })
    })
    .function("accountCancelSignIn", move |_| {
        calls.borrow_mut().effects.push(("accountCancelSignIn".into(), Vec::new()));
        pending.borrow_mut().take();
        Ok(HostValue::Null)
    })
}

#[gpui::test]
fn settings_profile_open_again_and_copy_link_ask_for_the_waiting_link_and_start_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for waiting in [true, false] {
        let page = profile(account_value(&[], None)).host(move |host, calls| {
            let asked = calls.clone();
            waiting_sign_in(host, calls).function("accountSignInLink", move |a| {
                asked.borrow_mut().effects.push(("accountSignInLink".into(), vec![json!(matches!(a.get(0), Some(HostValue::Bool(true))))]));
                Ok(HostValue::Bool(waiting))
            })
        });
        let (trees, calls) = page.press(cx, &staged, &["st-prof-signin", "st-prof-open-again", "st-prof-copy-link"]);
        assert_eq!(effects(&calls, "accountSignInLink"), [json!([true]), json!([false])]);
        assert_eq!(actions(&calls), [("accountSignIn".to_owned(), json!([]))], "one attempt");
        assert!(trees[1].contains("If the page did not open, use this link."), "{}", trees[1]);
        assert_eq!(label_of(&trees[2], "st-prof-copy-link"), text("Copy link"), "opening again copies nothing");
        // Nothing waiting any more: it does not say Copied.
        let want = if waiting { "Copied" } else { "Copy link" };
        assert_eq!(label_of(trees.last().unwrap(), "st-prof-copy-link"), text(want));
    }
}

#[gpui::test]
fn settings_profile_a_new_attempt_says_copy_link_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = profile(account_value(&[], None)).host(|host, calls| waiting_sign_in(host, calls).function("accountSignInLink", |_| Ok(HostValue::Bool(true))));
    let (trees, calls) = page.press(cx, &staged, &["st-prof-signin", "st-prof-copy-link", "st-prof-cancel", "st-prof-signin"]);
    assert!(trees.iter().any(|t| t.contains("Copied")), "the first attempt's link was copied");
    assert_eq!(effects(&calls, "accountSignIn").len(), 2);
    assert_eq!(label_of(trees.last().unwrap(), "st-prof-copy-link"), text("Copy link"), "the second attempt has another link");
}

// The page's Copy link through the real host function, with a real sign-in waiting (its "browser" is this test).
#[gpui::test]
fn settings_profile_copy_link_puts_the_waiting_link_on_the_clipboard_and_never_in_the_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let _one = crate::auth::tests::SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let staged = Staged::new();
    let (tx, opened) = std::sync::mpsc::channel();
    let attempt = std::thread::spawn(move || crate::auth::sign_in(|url| tx.send(url.to_owned()).unwrap()));
    let url = opened.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
    let page = profile(account_value(&[], None)).host(|host, calls| {
        let real = super::module(super::Instance { name: "frame-settings".into(), props: Value::Null }, 90_001);
        waiting_sign_in(host, calls).function("accountSignInLink", move |a| real.call("accountSignInLink", a))
    });
    let (trees, _) = page.press(cx, &staged, &["st-prof-signin", "st-prof-copy-link"]);
    crate::auth::cancel_sign_in();
    assert_eq!(attempt.join().unwrap(), Err("cancelled".to_string()));
    assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some(url.clone()), "exactly this attempt's link");
    assert_eq!(label_of(trees.last().unwrap(), "st-prof-copy-link"), text("Copied"));
    let state = url.rsplit_once("state=").unwrap().1;
    assert!(trees.iter().all(|t| !t.contains(state) && !t.contains("client=hyperox-desktop")), "the page never holds the link");
}

#[gpui::test]
fn settings_profile_switch_account_opens_the_menu_and_a_second_click_closes_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = profile(two_accounts()).press(cx, &staged, &["st-acct-switch"]);
    assert!(trees.last().unwrap().contains("st-acct-menu"), "{}", trees.last().unwrap());
    let (trees, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-switch", "st-acct-switch"]);
    assert!(!trees.last().unwrap().contains("st-acct-menu"), "{}", trees.last().unwrap());
    assert!(actions(&calls).is_empty(), "{:?}", actions(&calls));
}

#[gpui::test]
fn settings_profile_picking_another_account_switches_and_the_current_one_does_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-switch", "st-acct-pick-u2"]);
    assert_eq!(actions(&calls), [("accountSwitch".to_owned(), json!(["u2"]))]);
    assert!(!trees.last().unwrap().contains("st-acct-menu"), "the menu closes: {}", trees.last().unwrap());
    let (trees, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-switch", "st-acct-pick-u1"]);
    assert!(actions(&calls).is_empty(), "{:?}", actions(&calls));
    assert!(trees.last().unwrap().contains("st-acct-menu"), "{}", trees.last().unwrap());
    // Signed out with a saved account: picking it switches to it.
    let (_, calls) = profile(account_value(&[("u1", "password", "ann")], None)).press(cx, &staged, &["st-acct-switch", "st-acct-pick-u1"]);
    assert_eq!(actions(&calls), [("accountSwitch".to_owned(), json!(["u1"]))]);
}

#[gpui::test]
fn settings_profile_add_account_starts_a_browser_sign_in(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-switch", "st-acct-add"]);
    assert_eq!(actions(&calls), [("accountSignIn".to_owned(), json!([]))]);
}

#[gpui::test]
fn settings_profile_a_switch_the_app_refuses_is_said_and_frees_the_controls(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = profile(two_accounts()).host(|host, calls| {
        host.function("accountSwitch", move |a| {
            calls.borrow_mut().effects.push(("accountSwitch".into(), vec![json!(a.string(0)?)]));
            Ok(HostValue::Str("network: offline".into()))
        })
    });
    let (trees, calls) = page.press(cx, &staged, &["st-acct-switch", "st-acct-pick-u2"]);
    assert_eq!(
        actions(&calls),
        [
            ("accountSwitch".to_owned(), json!(["u2"])),
            ("notify".to_owned(), json!([{"title":"Account","body":"network: offline","level":"error"}]))
        ]
    );
    let tree = trees.last().unwrap();
    assert!(tree.contains("st-acct-switch") && tree.contains("st-acct-signout") && !tree.contains("Waiting\u{2026}"), "{tree}");
}

#[gpui::test]
fn settings_profile_sign_out_signs_out_the_current_account(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-signout"]);
    assert_eq!(actions(&calls), [("accountSignOut".to_owned(), json!(["u1"]))]);
}

#[gpui::test]
fn settings_profile_remove_asks_then_cancel_keeps_and_remove_removes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-remove"]);
    assert!(trees.last().unwrap().contains("st-acct-confirm"), "{}", trees.last().unwrap());
    assert!(actions(&calls).is_empty(), "asking removes nothing");
    let (trees, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-remove", "st-acct-remove-no"]);
    assert!(!trees.last().unwrap().contains("st-acct-confirm") && trees.last().unwrap().contains("st-acct-remove"), "{}", trees.last().unwrap());
    assert!(actions(&calls).is_empty(), "cancel removes nothing");
    let (_, calls) = profile(two_accounts()).press(cx, &staged, &["st-acct-remove", "st-acct-remove-yes"]);
    assert_eq!(actions(&calls), [("accountRemove".to_owned(), json!(["u1"]))]);
}

#[gpui::test]
fn settings_profile_tokens_refresh_reads_again_once_even_when_clicked_twice(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // One read when the card opens, one for the press.
    let (trees, calls) = Page::graph().press(cx, &staged, &["st-prof-tokens-refresh"]);
    assert_eq!(gate_stats_calls(&calls), 2);
    assert_eq!(label_of(trees.last().unwrap(), "st-prof-tokens-refresh"), text("Refresh"));
    let (_, calls) = Page::graph().press_twice(cx, &staged, &["st-prof-tokens-refresh"]);
    assert_eq!(gate_stats_calls(&calls), 2, "the second press finds the first still reading");
}

#[gpui::test]
fn settings_profile_agent_cost_switch_click_turns_tracking_on_then_off(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = Page::graph().press(cx, &staged, &["st-prof-agentcost-off"]);
    assert_eq!(calls.borrow().writes, [(CORE_CONFIG.to_owned(), "telemetry = true\n".to_owned())]);
    assert!(trees.last().unwrap().contains("st-prof-agentcost-on"), "{}", trees.last().unwrap());
    let (trees, calls) = Page::graph().press(cx, &staged, &["st-prof-agentcost-off", "st-prof-agentcost-on"]);
    assert_eq!(
        calls.borrow().writes,
        [(CORE_CONFIG.to_owned(), "telemetry = true\n".to_owned()), (CORE_CONFIG.to_owned(), String::new())]
    );
    assert!(trees.last().unwrap().contains("st-prof-agentcost-off"), "{}", trees.last().unwrap());
}

// Info -----------------------------------------------------------------

#[gpui::test]
fn settings_info_links_open_their_pages_and_say_nothing_when_they_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let docs = "https://www.pavii.tech/products/dev-tools/docs/";
    for (id, url) in [
        ("st-info-learn", "https://pavii.tech"),
        ("st-info-install", docs),
        ("st-info-docs", docs),
        ("st-info-pavii", "https://pavii.tech"),
        ("st-info-buckleson", "https://buckleson.com"),
    ] {
        let (_, calls) = Page::settings("info").press(cx, &staged, &[id]);
        assert_eq!(actions(&calls), [("openLink".to_owned(), json!([url]))], "{id}");
        assert!(allowed_link(url), "{id}: the app opens {url}");
    }
}

#[gpui::test]
fn settings_info_send_feedback_closes_settings_then_opens_the_feedback_form(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = Page::settings("info").press(cx, &staged, &["st-info-feedback"]);
    assert_eq!(actions(&calls), [("closeOverlay".to_owned(), json!(["o1"])), ("run".to_owned(), json!(["app.feedback"]))]);
}

#[gpui::test]
fn settings_info_a_link_the_app_cannot_open_is_said_in_an_error_note(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = Page::settings("info").host(|host, calls| {
        host.function("openLink", move |a| {
            calls.borrow_mut().effects.push(("openLink".into(), vec![json!(a.string(0)?)]));
            Ok(HostValue::Str("no browser to open it with".into()))
        })
    });
    let (_, calls) = page.press(cx, &staged, &["st-info-docs"]);
    assert_eq!(
        actions(&calls),
        [
            ("openLink".to_owned(), json!(["https://www.pavii.tech/products/dev-tools/docs/"])),
            ("notify".to_owned(), json!([{"title":"Can't open the link","body":"no browser to open it with","level":"error"}]))
        ]
    );
}

// The notices line is plain text: nothing the app may open exists for it, so it must not look or act like a link.
#[gpui::test]
fn settings_info_open_source_notices_is_plain_text_not_a_dead_link(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = Page::settings("info").press(cx, &staged, &[]);
    let holder = holder(trees.last().unwrap(), &text("open-source notices"));
    assert!(!holder.contains("accent") && !holder.contains(":id[") && !holder.contains("cursor_pointer"), "it looks or acts like a link: {holder}");
    assert!(actions(&calls).is_empty(), "{:?}", actions(&calls));
}

#[gpui::test]
fn settings_info_the_i_button_opens_the_data_note_and_a_second_click_closes_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = Page::settings("info").press(cx, &staged, &["st-analytics-info"]);
    assert!(trees.last().unwrap().contains(ANALYTICS_TITLE) && trees.last().unwrap().contains("st-analytics-more"), "{}", trees.last().unwrap());
    let (trees, calls) = Page::settings("info").press(cx, &staged, &["st-analytics-info", "st-analytics-info"]);
    assert!(!trees.last().unwrap().contains(ANALYTICS_TITLE), "{}", trees.last().unwrap());
    assert!(calls.borrow().writes.is_empty() && actions(&calls).is_empty(), "reading about it changes nothing");
}

// Voice ----------------------------------------------------------------

fn voice_model(id: &str, state: &str) -> Value {
    json!({"id": id, "name": id, "size": 29_000_000, "languages": "English", "licence": "MIT", "attribution": null,
        "recommended": false, "state": state, "done": 1_000_000, "total": 29_000_000, "reason": "No space left."})
}

#[gpui::test]
fn settings_voice_switch_writes_enabled_and_keeps_everything_else_in_the_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let file = json!({"theme": "graphite", "not_known": {"a": [1, null]}, "voice": {"enabled": false, "shortcut": "alt-f8", "model": "whisper-base", "later": {"b": 2}}});
    for (on, want) in [(false, true), (true, false)] {
        for twice in [false, true] {
            let page = Page::modes_voice(json!([])).setting("voice", json!({"enabled": on, "shortcut": "alt-f8", "model": "whisper-base"})).settings_file(Some(&file.to_string())).cas();
            let (_, calls) = page.pressing(cx, &staged, &["st-voice"], twice);
            let mut expected = file.clone();
            expected["voice"]["enabled"] = json!(want);
            assert_eq!(last_written(&calls), expected, "on: {on}, twice: {twice}");
            assert!(actions(&calls).is_empty(), "{:?}", actions(&calls));
        }
    }
    // No file yet, and a file without a `voice`.
    for (text, expected) in [(None, json!({"voice": {"enabled": false}})), (Some("{\"zoom\":2,\"voice\":null}"), json!({"zoom": 2, "voice": {"enabled": false}}))] {
        let (_, calls) = Page::modes_voice(json!([])).settings_file(text).press(cx, &staged, &["st-voice"]);
        assert_eq!(last_written(&calls), expected);
    }
}

#[gpui::test]
fn settings_voice_says_on_its_page_why_a_change_was_not_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, _) = Page::modes_voice(json!([])).refuse(SETTINGS_FILE, "the disk is full").press(cx, &staged, &["st-voice"]);
    assert!(trees.last().unwrap().contains("settings.json couldn't be saved: ") && trees.last().unwrap().contains("the disk is full"), "{}", trees.last().unwrap());
    let (trees, calls) = Page::modes_voice(json!([])).settings_file(Some("{ not json")).press(cx, &staged, &["st-voice"]);
    assert!(trees.last().unwrap().contains("settings.json can't be read"), "{}", trees.last().unwrap());
    assert!(calls.borrow().writes.is_empty());
}

#[gpui::test]
fn settings_voice_reset_removes_only_the_shortcut(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = Page::voice(json!([])).setting("voice", json!({"enabled": true, "shortcut": "alt-f8"}));
    let file = r#"{"zoom":2,"voice":{"enabled":true,"shortcut":"alt-f8","model":"whisper-base","later":1}}"#;
    let (trees, calls) = page.settings_file(Some(file)).press(cx, &staged, &["st-voice-edit", "st-voice-reset"]);
    assert_eq!(last_written(&calls), json!({"zoom": 2, "voice": {"enabled": true, "model": "whisper-base", "later": 1}}));
    assert!(trees.last().unwrap().contains("\"st-voice-edit\""), "editing ended: {}", trees.last().unwrap());
}

#[gpui::test]
fn settings_voice_edit_pressed_twice_waits_for_keys_once_and_cancel_ends_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = Page::voice(json!([])).press_twice(cx, &staged, &["st-voice-edit"]);
    assert!(trees.last().unwrap().contains("Press the new keys, or Esc to cancel."), "{}", trees.last().unwrap());
    assert!(!trees.last().unwrap().contains("\"st-voice-edit\""), "{}", trees.last().unwrap());
    assert!(calls.borrow().writes.is_empty());
    let (trees, calls) = Page::voice(json!([])).press(cx, &staged, &["st-voice-edit", "st-voice-cancel-edit", "st-voice-edit", "st-voice-cancel-edit"]);
    assert!(trees.last().unwrap().contains("\"st-voice-edit\"") && !trees.last().unwrap().contains("Press the new keys"), "{}", trees.last().unwrap());
    assert!(calls.borrow().writes.is_empty() && actions(&calls).is_empty());
}

#[gpui::test]
fn settings_voice_model_buttons_run_their_command_with_their_own_model(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, button, command) in [("none", "download", "voice.download"), ("failed", "retry", "voice.download"), ("downloading", "cancel", "voice.cancel-download")] {
        let models = json!([voice_model("one", state), voice_model("two.v3-x", state)]);
        let (_, calls) = Page::voice(models).press(cx, &staged, &[&format!("st-voice-{button}-two.v3-x"), &format!("st-voice-{button}-one")]);
        assert_eq!(actions(&calls), [("run".to_owned(), json!([command, {"model": "two.v3-x"}])), ("run".to_owned(), json!([command, {"model": "one"}]))], "{state}");
        assert!(calls.borrow().writes.is_empty(), "{state}");
    }
    // Voice typing off: a download that runs on can still be stopped.
    let off = Page::voice(json!([voice_model("one", "downloading")])).setting("voice", json!({"enabled": false, "shortcut": "ctrl-shift-m"}));
    let (_, calls) = off.press(cx, &staged, &["st-voice-cancel-one"]);
    assert_eq!(actions(&calls), [("run".to_owned(), json!(["voice.cancel-download", {"model": "one"}]))]);
}

#[gpui::test]
fn settings_voice_use_saves_that_model_and_keeps_the_other_voice_values(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = Page::voice(json!([voice_model("one", "ready"), voice_model("two", "ready")]))
        .setting("voice", json!({"enabled": true, "shortcut": "alt-f8", "model": "one"}))
        .settings_file(Some(r#"{"zoom":2,"voice":{"enabled":true,"shortcut":"alt-f8","model":"one","later":1}}"#));
    let (_, calls) = page.press(cx, &staged, &["st-voice-use-two"]);
    assert_eq!(last_written(&calls), json!({"zoom": 2, "voice": {"enabled": true, "shortcut": "alt-f8", "model": "two", "later": 1}}));
    assert!(actions(&calls).is_empty());
}

#[gpui::test]
fn settings_voice_delete_asks_first_and_only_yes_deletes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let page = || Page::voice(json!([voice_model("one", "ready"), voice_model("two", "ready")]));
    let (trees, calls) = page().press(cx, &staged, &["st-voice-delete-one"]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("Delete this model?") && !tree.contains("\"st-voice-use-one\"") && tree.contains("\"st-voice-use-two\""), "{tree}");
    assert!(actions(&calls).is_empty(), "asking deletes nothing");
    // A double click on Delete does not answer the question.
    let (_, calls) = page().press_twice(cx, &staged, &["st-voice-delete-one"]);
    assert!(actions(&calls).is_empty());

    let (trees, calls) = page().press(cx, &staged, &["st-voice-delete-one", "st-voice-delete-no-one"]);
    assert!(actions(&calls).is_empty() && trees.last().unwrap().contains("\"st-voice-use-one\"") && !trees.last().unwrap().contains("Delete this model?"), "{}", trees.last().unwrap());

    let (trees, calls) = page().press(cx, &staged, &["st-voice-delete-one", "st-voice-delete-yes-one"]);
    assert_eq!(actions(&calls), [("run".to_owned(), json!(["voice.delete-model", {"model": "one"}]))]);
    assert!(!trees.last().unwrap().contains("Delete this model?"), "{}", trees.last().unwrap());

    // Asked for one, then the other: one question, and Yes deletes the one it is about.
    let (trees, calls) = page().press(cx, &staged, &["st-voice-delete-one", "st-voice-delete-two", "st-voice-delete-yes-two"]);
    let asked = trees.iter().find(|t| t.contains("\"st-voice-delete-yes-two\"")).unwrap();
    assert_eq!(asked.matches("Delete this model?").count(), 1, "{asked}");
    assert!(asked.contains("\"st-voice-delete-one\""), "{asked}");
    assert_eq!(actions(&calls), [("run".to_owned(), json!(["voice.delete-model", {"model": "two"}]))]);
}

// The page of `one`, whose state turns to `then` once the first control was pressed.
fn voice_moving(then: &'static str) -> Page {
    Page::voice(json!([])).host(move |host, calls| {
        host.function("voice", move |_| {
            let state = if calls.borrow().shared.contains_key("test.clicked") { then } else { "ready" };
            Ok(super::to_host(&json!({"models": [voice_model("one", state)], "shortcut": "Ctrl+Shift+M", "problem": null})))
        })
    })
}

#[gpui::test]
fn settings_voice_drops_the_delete_question_of_a_model_that_is_gone(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (then, button) in [("none", "download"), ("downloading", "cancel"), ("failed", "retry")] {
        let (trees, calls) = voice_moving(then).press(cx, &staged, &["st-voice-delete-one", &format!("st-voice-{button}-one")]);
        let tree = trees.last().unwrap();
        assert!(!tree.contains("Delete this model?") && !tree.contains("st-voice-delete"), "{then}: {tree}");
        assert_eq!(actions(&calls).len(), 1, "{then}");
    }
}

// How often `voice()` is asked in 3 s with the page `shown` and the window `visible`.
fn voice_looks(cx: &mut TestAppContext, staged: &Staged, shown: bool, visible: bool) -> usize {
    let looks = Rc::new(std::cell::Cell::new(0));
    let count = looks.clone();
    let mut page = Page::voice(json!([])).value("windowVisible", json!(visible)).setup(&format!("this.update({{ shown: {shown} }});")).host(move |host, _| {
        host.function("voice", move |_| {
            count.set(count.get() + 1);
            Ok(super::to_host(&json!({"models": [], "shortcut": "Ctrl+Shift+M", "problem": null})))
        })
    });
    page.wait_ms = 3000;
    page.press(cx, staged, &[]);
    looks.get()
}

#[gpui::test]
fn settings_voice_looks_for_changes_only_while_its_page_and_the_window_are_on_screen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shown = voice_looks(cx, &staged, true, true);
    let left = voice_looks(cx, &staged, false, true);
    let hidden = voice_looks(cx, &staged, true, false);
    assert_eq!(left, hidden, "neither looks: only the test's own drawing asks");
    assert!((10..=12).contains(&(shown - left)), "every 300 ms while shown: {shown}, {left}");
}

// 0x Modes: voice typing ----------------------------------------------

#[gpui::test]
fn settings_0x_modes_voice_is_off_by_default_and_the_model_row_is_there_only_while_on(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = Page::settings("modes").press(cx, &staged, &[]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("text \"Voice typing\"") && tree.contains("\"st-voice\"") && !tree.contains("st-voice-row") && !tree.contains("st-voice-pick"), "{tree}");
    assert!(calls.borrow().writes.is_empty() && actions(&calls).is_empty());
    let (trees, _) = Page::modes_voice(json!([])).press(cx, &staged, &[]);
    let tree = trees.last().unwrap();
    assert!(tree.contains("st-voice-row") && tree.contains("No speech model is downloaded.") && tree.contains("Choose a model"), "{tree}");
}

#[gpui::test]
fn settings_0x_modes_and_voice_link_to_each_other(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (trees, calls) = Page::settings("modes").press(cx, &staged, &["st-voice-open"]);
    let modes = trees.first().unwrap();
    assert_eq!(modes.matches("workspace-chrome/settings.svg").count(), 1, "one gear, beside the switch: {modes}");
    assert!(!modes.contains("Shortcut and models"), "{modes}");
    assert!(trees.last().unwrap().contains("\"st-s-voice\"") && !trees.last().unwrap().contains("0X MODES"), "{}", trees.last().unwrap());
    assert!(actions(&calls).is_empty());
    let (trees, calls) = Page::voice(json!([])).press(cx, &staged, &["st-voice-modes"]);
    assert!(trees.last().unwrap().contains("Voice typing is on.") && !trees.last().unwrap().contains("\"st-voice\""), "{}", trees.last().unwrap());
    assert_eq!(actions(&calls), [("run".to_owned(), json!(["app.settings", {"section": "modes"}]))]);
    assert!(calls.borrow().writes.is_empty());
}

#[gpui::test]
fn settings_0x_modes_drop_down_lists_every_model_and_a_downloaded_one_is_chosen_at_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let models = json!([voice_model("one", "ready"), voice_model("two", "ready"), voice_model("far", "none")]);
    let page = || Page::modes_voice(models.clone())
        .setting("voice", json!({"enabled": true, "shortcut": "alt-f8", "model": "one"}))
        .settings_file(Some(r#"{"zoom":2,"voice":{"enabled":true,"shortcut":"alt-f8","model":"one","later":1}}"#));
    let (trees, calls) = page().press(cx, &staged, &["st-voice-pick"]);
    let tree = trees.last().unwrap();
    for shown in ["st-voice-pick-one", "st-voice-pick-two", "st-voice-pick-far", "English \u{b7} 29 MB \u{b7} Downloaded", "English \u{b7} 29 MB \u{b7} Not downloaded"] {
        assert!(tree.contains(shown), "{shown}: {tree}");
    }
    assert_eq!(tree.matches("settings/check.svg").count(), 1, "only the chosen one is marked: {tree}");
    assert!(calls.borrow().writes.is_empty() && actions(&calls).is_empty());
    let (trees, calls) = page().press(cx, &staged, &["st-voice-pick", "st-voice-pick-two"]);
    assert_eq!(last_written(&calls), json!({"zoom": 2, "voice": {"enabled": true, "shortcut": "alt-f8", "model": "two", "later": 1}}));
    assert!(actions(&calls).is_empty() && !trees.last().unwrap().contains("st-voice-list"), "{}", trees.last().unwrap());
    // The trigger closes the list it opened.
    let (trees, _) = page().press(cx, &staged, &["st-voice-pick", "st-voice-pick"]);
    assert!(!trees.last().unwrap().contains("st-voice-list"), "{}", trees.last().unwrap());
}

#[gpui::test]
fn settings_0x_modes_choosing_a_model_that_is_not_downloaded_only_offers_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let models = json!([voice_model("one", "ready"), voice_model("far", "none")]);
    let page = || Page::modes_voice(models.clone()).setting("voice", json!({"enabled": true, "model": "one"}));
    let (trees, calls) = page().press(cx, &staged, &["st-voice-pick", "st-voice-pick-far"]);
    assert!(trees.last().unwrap().contains("far is not downloaded (29 MB).") && trees.last().unwrap().contains("\"st-voice-download-far\""), "{}", trees.last().unwrap());
    assert!(calls.borrow().writes.is_empty() && actions(&calls).is_empty(), "nothing is downloaded or saved by itself");
    let (_, calls) = page().press(cx, &staged, &["st-voice-pick", "st-voice-pick-far", "st-voice-download-far"]);
    assert_eq!(actions(&calls), [("run".to_owned(), json!(["voice.download", {"model": "far", "choose": true}]))]);
    assert!(calls.borrow().writes.is_empty());
}

#[gpui::test]
fn settings_0x_modes_offers_the_recommended_model_when_none_is_downloaded_and_shows_each_state(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (state, shown, button, command) in [
        ("none", "best is recommended (29 MB).", "download", "voice.download"),
        ("downloading", "best. Downloading: 3% \u{b7} 1 of 29 MB", "cancel", "voice.cancel-download"),
        ("failed", "best: No space left.", "retry", "voice.download"),
    ] {
        let mut best = voice_model("best", state);
        best["recommended"] = json!(true);
        let id = format!("st-voice-{button}-best");
        let (trees, calls) = Page::modes_voice(json!([voice_model("other", "none"), best])).press(cx, &staged, &[&id]);
        let tree = &trees[0];
        assert!(tree.contains("No speech model is downloaded.") && tree.contains(shown), "{state}: {tree}");
        let args = if command == "voice.download" { json!({"model": "best", "choose": true}) } else { json!({"model": "best"}) };
        assert_eq!(actions(&calls), [("run".to_owned(), json!([command, args]))], "{state}");
        assert!(calls.borrow().writes.is_empty(), "{state}");
    }
}

// Nav ------------------------------------------------------------------

#[gpui::test]
fn settings_nav_each_item_opens_its_page_and_marks_itself(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (section, page) in [
        ("profile", "\"st-prof-activity\""),
        ("look", "\"st-zoom-reset\""),
        ("keyboard", "text \"OPTION KEY\""),
        ("agents", "text \"AGENTS\""),
        ("machines", "\"st-m-add\""),
        ("remote", "Control your terminals from your phone"),
        ("alerts", "\"st-sounds\""),
        ("voice", "\"st-s-voice\""), // its page is a nested view, not drawn here
        ("modes", "\"st-token-saver\""),
        ("security", "text \"SECURITY\""),
        ("mods", "text \"MODS YOU WERE ASKED ABOUT\""),
        ("updates", "\"st-check-updates\""),
        ("info", "\"st-info-version\""),
    ] {
        let start = if section == "info" { "look" } else { "info" };
        let start_page = Page::settings(start).value("window", macos());
        assert!(start_page.values["theme"]["selected"].is_string(), "{}", start_page.values["theme"]);
        let selected = format!(".bg[Str({})]", start_page.values["theme"]["selected"]);
        let id = format!("st-s-{section}");
        let (trees, _) = start_page.press(cx, &staged, &[&id]);
        let tree = trees.last().unwrap();
        assert!(tree.contains(page), "{section}: its page is shown: {tree}");
        let item = tree.lines().find(|l| l.contains(&format!(":id[Str(\"{id}\")]"))).unwrap();
        assert!(item.contains(&selected), "{section}: the nav marks it: {item}");
        let old = tree.lines().find(|l| l.contains(&format!(":id[Str(\"st-s-{start}\")]"))).unwrap();
        assert!(!old.contains(&selected), "{section}: {start} is no longer marked: {old}");
    }
}

#[gpui::test]
fn settings_nav_send_feedback_closes_settings_then_opens_the_feedback_form(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (_, calls) = Page::settings("look").press(cx, &staged, &["st-feedback"]);
    assert_eq!(actions(&calls), [("closeOverlay".to_owned(), json!(["o1"])), ("run".to_owned(), json!(["app.feedback"]))]);
}

#[gpui::test]
fn settings_profile_agent_cost_switch_says_why_it_did_not_turn_until_it_does(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let switch = "st-prof-agentcost-off";
    for host in ["readTextFile", "writeTextFile"] {
        let page = || {
            let page = Page::graph().file(CORE_CONFIG, "a = 1\n");
            page.calls.borrow_mut().refusals.insert(format!("{host} {CORE_CONFIG}"), vec![Some("access denied".into())]);
            page
        };
        let (trees, calls) = page().press(cx, &staged, &[switch]);
        let card = agent_cost_part(trees.last().unwrap());
        assert!(calls.borrow().writes.is_empty(), "{host}");
        assert!(card.contains("access denied") || card.contains("config.toml"), "{host}: the switch stays off without a word: {card}");
    }
    // The second press is saved: nothing is left to say.
    let page = Page::graph().file(CORE_CONFIG, "a = 1\n");
    page.calls.borrow_mut().refusals.insert(format!("writeTextFile {CORE_CONFIG}"), vec![Some("access denied".into()), None]);
    let (trees, calls) = page.press(cx, &staged, &[switch, switch]);
    assert_eq!(calls.borrow().writes.len(), 1);
    let card = agent_cost_part(trees.last().unwrap());
    assert!(card.contains("st-prof-agentcost-on") && !card.contains("access denied") && !card.contains("config.toml"), "{card}");
}
