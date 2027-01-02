//! Click tests: welcome, whatsnew, feedback, consent, account, palette, dialogs, context menus, Rust setup, signin, update pill, overlay.
//!
//! Each test loads the shipped mod, finds the control by its element id in a drawn frame (the handler GPUI would
//! run: its left mouse-down, then its click) and presses it, then checks what the press did: the host calls and
//! their arguments, the overlay closing, the command run. A control that is not in the frame fails the test.
use super::render_tests::{Calls, Empty, Staged, account_value, advance, agents_fixture, describe_with_values, files_keys, files_wait, fixture, module, props, updates, written};
use super::{from_host, to_host};
use gpui::TestAppContext;
use gpui_shell::{Capabilities, HostError, HostModule, HostValue, ShellRuntime, plugin::DescriptionSession, policy::Policy};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

// Run after the mod's init. The first frame hooks the element methods, so every later frame knows each id's
// handlers; each frame after that arms the next press, which a 50 ms timer runs with a live cx (as a click would),
// and every frame ends with a `CLICKS <json> END` line: per press, its id, `note`, whether a handler stopped the
// event and what it put on the clipboard.
const CLICKING: &str = r#"
const clickIds = __IDS__;
const clickLog = [];
const clickHandlers = new Map();
let clickProto = null, clickArmed = false, clickN = 0;
const clickRemember = (name, kind, f) => { const h = clickHandlers.get(name) || {}; h[kind] = f; clickHandlers.set(name, h); };
const clickOn = (el, kind, f) => {
  if (el.__clickId !== undefined) clickRemember(el.__clickId, kind, f);
  else (el.__clickWaiting = el.__clickWaiting || []).push([kind, f]);
};
const clickRender = this.render.bind(this);
this.render = (...args) => {
  const arming = clickProto !== null && !clickArmed && clickN < clickIds.length;
  if (arming) { const n = clickN, id = clickIds[n]; __BEFORE__ }
  clickHandlers.clear();
  const tree = clickRender(...args);
  if (clickProto === null) {
    clickProto = Object.getPrototypeOf(tree);
    const P = clickProto, realId = P.id, realClick = P.on_click, realDown = P.on_mouse_down;
    P.id = function (value) {
      this.__clickId = String(value);
      for (const [kind, f] of this.__clickWaiting || []) clickRemember(this.__clickId, kind, f);
      this.__clickWaiting = undefined;
      return realId.call(this, value);
    };
    P.on_click = function (f) { clickOn(this, "click", f); return realClick.call(this, f); };
    P.on_mouse_down = function (button, f) { if (button === "left") clickOn(this, "down", f); return realDown.call(this, button, f); };
  } else if (arming) {
    const n = clickN, id = clickIds[n];
    const h = clickHandlers.get(id);
    if (!h) throw new Error(`no control to press: ${id}; the pressable ones: ${[...clickHandlers.keys()].join(", ")}`);
    const entry = { id, note: (__NOTE__), stopped: false, clipboard: [] };
    clickArmed = true;
    this.__clickPress = (_e, cx) => {
      clickArmed = false;
      clickN += 1;
      const live = new Proxy(cx, { get: (target, key) => {
        if (key === "stop_propagation") return () => { entry.stopped = true; };
        if (key === "write_to_clipboard") return (text) => { entry.clipboard.push(String(text)); };
        const value = target[key];
        return typeof value === "function" ? value.bind(target) : value;
      } });
      const event = { button: "left", click_count: 1, position: { x: 0, y: 0 }, modifiers: {} };
      for (let i = 0; i < (__DOUBLE__ ? 2 : 1); i++) {
        if (h.down) h.down(event, live);
        if (h.click) h.click(event, live);
      }
      clickLog.push(entry);
    };
  }
  return tree.child("CLICKS " + JSON.stringify(clickLog).replace(/[\u007f-\uffff]/g, (c) => "\\u" + c.charCodeAt(0).toString(16).padStart(4, "0")) + " END");
};
cx.timer.every(50, (cx) => { const press = this.__clickPress; this.__clickPress = null; if (press) { press(null, cx); cx.notify(); } });
"#;

// What to press in `entry`, in order: `setup` runs once after its init, `before` before the frame that arms each
// press and `note` (an expression) is kept with it; both see `n` (the press's index) and `id`. `double` presses
// each control twice in one frame.
#[derive(Clone, Copy)]
struct Click<'a> {
    entry: &'a str,
    ids: &'a [&'a str],
    setup: &'a str,
    before: &'a str,
    note: &'a str,
    double: bool,
}

impl<'a> Click<'a> {
    fn new(entry: &'a str, ids: &'a [&'a str]) -> Self {
        Self { entry, ids, setup: "", before: "", note: "null", double: false }
    }

    fn run(self, cx: &mut TestAppContext, staged: &Staged, values: BTreeMap<String, Value>) -> Pressed {
        self.run_with(cx, staged, values, Calls::default(), |m, _| m)
    }

    // `calls` holds the disk, the scripted replies and refusals; `host` replaces host functions of the fixture.
    fn run_with(
        self,
        cx: &mut TestAppContext,
        staged: &Staged,
        values: BTreeMap<String, Value>,
        calls: Calls,
        host: impl FnOnce(HostModule, &Rc<RefCell<Calls>>) -> HostModule,
    ) -> Pressed {
        static NEXT_STORE: AtomicU64 = AtomicU64::new(0);
        let calls = Rc::new(RefCell::new(calls));
        // Any scripted reply records the disk; no core or exec call starts with this one.
        calls.borrow_mut().replies.insert("fixture-unused".into(), Value::Null);
        let policy = Policy::new()
            .with_storage_path(staged.0.join(format!("click-{}.json", NEXT_STORE.fetch_add(1, Ordering::Relaxed))))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host(module(values, calls.clone()), &calls))
            .unwrap();
        let setup = format!(
            "{} {}",
            CLICKING
                .replace("__IDS__", &json!(self.ids).to_string())
                .replace("__BEFORE__", self.before)
                .replace("__NOTE__", self.note)
                .replace("__DOUBLE__", if self.double { "true" } else { "false" }),
            self.setup
        );
        // As `Staged::wrapper`, for mods with no init of their own too (the toast).
        let root = staged.0.clone();
        std::fs::write(
            root.join("main.js"),
            format!(
                "import Real from './{}/main.js'; export default class Scenario extends Real {{ init(props, cx) {{ if (super.init) super.init(props, cx); {setup} }} }}",
                self.entry
            ),
        )
        .unwrap();
        let window = cx.add_window(|_, _| Empty);
        let mut session = window
            .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), root, policy, window, cx))
            .unwrap()
            .unwrap_or_else(|e| panic!("{}: {e:#}", self.entry));
        let entry = self.entry;
        let mut describe = |cx: &mut TestAppContext| {
            advance(cx, 150);
            window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap_or_else(|e| panic!("{entry}: {e:#}"))
        };
        // The first frame hooks the element methods; the next arms the first press.
        describe(cx);
        let trees: Vec<String> = (0..=self.ids.len()).map(|_| describe(cx)).collect();
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        let pressed = Pressed { trees, calls };
        let log = pressed.log();
        assert_eq!(log.iter().map(|p| p["id"].clone()).collect::<Vec<_>>(), json!(self.ids).as_array().unwrap().clone(), "{entry}: pressed");
        assert!(pressed.calls.borrow().unexpected.is_empty(), "{entry}: {:?}", pressed.calls.borrow().unexpected);
        pressed
    }
}

// The descriptions before the first press (`trees[0]`) and after each press, and the host calls made.
struct Pressed {
    trees: Vec<String>,
    calls: Rc<RefCell<Calls>>,
}

impl Pressed {
    fn last(&self) -> &str {
        self.trees.last().unwrap()
    }

    // Each press: its id, its note, whether it stopped the event, what it copied.
    fn log(&self) -> Vec<Value> {
        let tree = self.last();
        let at = tree.rfind("text \"CLICKS ").unwrap_or_else(|| panic!("no click log: {tree}"));
        let quoted = tree[at + "text ".len()..].lines().next().unwrap();
        let text: String = serde_json::from_str(quoted).unwrap_or_else(|e| panic!("{quoted}: {e}"));
        let log = text.strip_prefix("CLICKS ").and_then(|t| t.strip_suffix(" END")).unwrap();
        serde_json::from_str::<Vec<Value>>(log).unwrap()
    }

    fn effects(&self, name: &str) -> Vec<Value> {
        self.calls.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, args)| Value::Array(args.clone())).collect()
    }

    // Every `run` as (command, arguments); no arguments is null.
    fn runs(&self) -> Vec<(String, Value)> {
        self.effects("run").iter().map(|a| (a[0].as_str().unwrap().to_owned(), a.get(1).cloned().unwrap_or(Value::Null))).collect()
    }

    // What each press set going, in order: (command, arguments or null) for a `run`, ("openOverlay", its options).
    fn done(&self) -> Vec<(String, Value)> {
        self.calls
            .borrow()
            .effects
            .iter()
            .filter(|(n, _)| n == "run" || n == "openOverlay")
            .map(|(n, a)| if n == "run" { (a[0].as_str().unwrap().to_owned(), a.get(1).cloned().unwrap_or(Value::Null)) } else { (n.clone(), a[0].clone()) })
            .collect()
    }

    fn names(&self) -> Vec<String> {
        self.calls.borrow().effects.iter().map(|(n, _)| n.clone()).collect()
    }

    fn closes(&self) -> usize {
        let closes = self.effects("closeOverlay");
        assert!(closes.iter().all(|c| *c == json!(["o1"])), "closes its own overlay: {closes:?}");
        closes.len()
    }
}

fn values_with(props: Value) -> BTreeMap<String, Value> {
    fixture(true, props, updates("current", "current"))
}

fn with_props(extra: Value) -> BTreeMap<String, Value> {
    let mut p = props();
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    values_with(p)
}

// The line of the element that holds text `text` (the line before it), to read its styles.
fn holder<'t>(tree: &'t str, text: &str) -> &'t str {
    let quoted = format!("text {text:?}");
    let lines: Vec<&str> = tree.lines().collect();
    let at = lines.iter().position(|l| l.trim_start() == quoted).unwrap_or_else(|| panic!("no {quoted}: {tree}"));
    lines[at - 1]
}

fn page_of(tree: &str) -> usize {
    (1..=4).find(|p| tree.contains(&format!("\"w-body-{p}\""))).unwrap_or_else(|| panic!("no page: {tree}"))
}

// A core that answers `machine ls` with what was added so far and each `machine add` with the next of `adds`
// (code 0 adds it); `exec` keeps the fixture's replies.
fn machine_core(adds: Vec<Value>) -> impl FnOnce(HostModule, &Rc<RefCell<Calls>>) -> HostModule {
    move |m, calls| {
        let calls = calls.clone();
        let adds = RefCell::new(adds);
        let added = RefCell::new(Vec::<Value>::new());
        m.async_function("core", move |a| {
            let args: Vec<String> = serde_json::from_value(a.get(0).map(from_host).unwrap_or(Value::Null)).unwrap();
            calls.borrow_mut().cores.push(args.clone());
            let reply = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["machine", "ls", "--json"] => json!({"code":0,"stdout":json!({"machines":*added.borrow()}).to_string(),"stderr":""}),
                ["machine", "add", target, "--json"] => {
                    let mut adds = adds.borrow_mut();
                    assert!(!adds.is_empty(), "one add too many: {target}");
                    let reply = adds.remove(0);
                    if reply["code"] == 0 {
                        added.borrow_mut().push(json!({"name":target,"target":target,"state":"connected"}));
                    }
                    reply
                }
                ["gate", "stats", "--json"] => json!({"code":0,"stdout":"{\"tokens_saved\":0,\"outputs\":0}","stderr":""}),
                _ => panic!("unexpected core {args:?}"),
            };
            Ok(std::future::ready(Ok(to_host(&reply))))
        })
    }
}

fn adds(calls: &Rc<RefCell<Calls>>) -> Vec<String> {
    calls.borrow().cores.iter().filter(|a| a.get(1).map(String::as_str) == Some("add")).map(|a| a[2].clone()).collect()
}

// ---------------------------------------------------------------- welcome

#[gpui::test]
fn welcome_size_steps_run_one_zoom_command_per_click_and_keep_the_window_still(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, command) in [("w-zoom-out", "app.zoom_out"), ("w-zoom-in", "app.zoom_in")] {
        for double in [false, true] {
            let p = Click { double, ..Click::new("frame/welcome", &[id]) }.run(cx, &staged, values_with(props()));
            let want = vec![(command.to_owned(), Value::Null); if double { 2 } else { 1 }];
            assert_eq!(p.runs(), want, "{id} double={double}");
            assert_eq!(p.log()[0]["stopped"], true, "{id}: the press must not start a window drag");
            assert_eq!(p.closes(), 0, "{id}: the welcome stays open");
            assert!(p.trees[0].contains("text \"100%\""), "{id}: {}", p.trees[0]);
        }
    }
}

#[gpui::test]
fn welcome_close_button_skips_the_welcome_from_every_page(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for page in 1..=4 {
        let setup = format!("this.page = {page};");
        let p = Click { setup: &setup, ..Click::new("frame/welcome", &["w-close"]) }.run(cx, &staged, values_with(props()));
        assert_eq!(page_of(&p.trees[0]), page);
        assert_eq!(p.closes(), 1, "page {page}");
        assert_eq!(p.calls.borrow().shared.get("frame.welcomed"), Some(&json!("skipped")), "page {page}");
        assert_eq!(p.log()[0]["stopped"], true, "page {page}");
        assert!(p.runs().is_empty(), "page {page}: closing starts nothing: {:?}", p.runs());
    }
}

#[gpui::test]
fn welcome_next_and_back_move_one_page_per_click_and_stop_at_the_ends(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let ids = ["w-next", "w-next", "w-next", "w-back", "w-back", "w-back"];
    let p = Click::new("frame/welcome", &ids).run(cx, &staged, values_with(props()));
    let pages: Vec<usize> = p.trees.iter().map(|t| page_of(t)).collect();
    assert_eq!(pages, [1, 2, 3, 4, 3, 2, 1]);
    assert!(!p.trees[0].contains("\"w-back\"") && p.trees[1].contains("\"w-back\""), "Back only after the first page");
    assert!(p.trees[3].contains("\"w-start\"") && !p.trees[3].contains("\"w-next\""), "{}", p.trees[3]);
    assert!(p.log().iter().all(|l| l["stopped"] == true));
    assert_eq!(p.closes(), 0);
    assert!(p.runs().is_empty(), "{:?}", p.runs());
    // Pressed twice before it redraws: two pages, never past either end.
    for (setup, id, want) in [("this.page = 2;", "w-back", 1), ("this.page = 3;", "w-next", 4), ("this.page = 1;", "w-next", 3)] {
        let p = Click { setup, double: true, ..Click::new("frame/welcome", &[id]) }.run(cx, &staged, values_with(props()));
        assert_eq!(page_of(p.last()), want, "{setup} {id} twice");
    }
}

#[gpui::test]
fn welcome_copy_buttons_copy_their_exact_line_and_then_say_copied(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let migrate = "Read `h0x-ade --skill`, then migrate my keybinds and settings from ~/.config/h0x/config.toml";
    let windows_home = "C:\\Users\\me";
    let windows_app = "C:\\Users\\me\\AppData\\Roaming\\h0x-ade";
    for (label, id, setup, home, want) in [
        ("posix", "w-copy", "this.page = 4;", None, "Read ~/app/AGENTS.md, then tell me what you can change in Hyper-0x."),
        ("windows paths", "w-copy", "this.page = 4;", Some((windows_home, windows_app)), "Read ~/AppData/Roaming/h0x-ade/AGENTS.md, then tell me what you can change in Hyper-0x."),
        ("coming from h0x", "w-migrate-copy", "this.fold = true;", None, migrate),
    ] {
        let mut values = values_with(props());
        let mut calls = Calls::default();
        if let Some((home, app)) = home {
            values.insert("home".into(), json!(home));
            values.insert("appHome".into(), json!(app));
            calls.files.insert(format!("{app}/settings.json"), "{}".into());
        }
        let p = Click { setup, ..Click::new("frame/welcome", &[id]) }.run_with(cx, &staged, values, calls, |m, _| m);
        assert_eq!(p.log()[0]["clipboard"], json!([want]), "{label}");
        assert!(p.trees[0].contains(&format!("text {want:?}")), "{label}: the line shown is the line copied: {}", p.trees[0]);
        assert!(holder(&p.trees[0], "Copy").contains(&format!("\"{id}\"")) && holder(p.last(), "Copied").contains(&format!("\"{id}\"")), "{label}: {}", p.last());
        assert_eq!(p.log()[0]["stopped"], true, "{label}");
        assert!(p.runs().is_empty() && p.closes() == 0, "{label}: {:?}", p.names());
    }
}

#[gpui::test]
fn welcome_login_copy_of_a_machine_with_the_longest_name_copies_its_login_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Machine names are at most 32 characters.
    let name = "build-box-in-the-basement-rack-07";
    let name = &name[..32];
    let mut calls = Calls::default();
    calls.replies.insert(
        "machine ls".into(),
        json!({"code":0,"stdout":json!({"machines":[{"name":name,"state":"needs_login"}]}).to_string(),"stderr":""}),
    );
    let id = format!("w-login-copy-{name}");
    let ids = [id.as_str()];
    let p = Click { setup: "this.page = 2;", ..Click::new("frame/welcome", &ids) }.run_with(cx, &staged, values_with(props()), calls, |m, _| m);
    assert_eq!(p.log()[0]["clipboard"], json!([format!("h0x-core machine login {name}")]));
    assert!(holder(&p.trees[0], name).contains(".truncate"), "a long machine name stays on one line: {}", p.trees[0]);
    assert!(holder(p.last(), "Copied").contains(&format!("\"{id}\"")), "{}", p.last());
    assert!(p.runs().is_empty() && p.closes() == 0, "{:?}", p.names());
}

#[gpui::test]
fn welcome_add_a_machine_opens_the_machine_dialog_over_the_welcome(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click { setup: "this.page = 2;", ..Click::new("frame/welcome", &["w-add-machine"]) }.run(cx, &staged, values_with(props()));
    assert_eq!(p.runs(), [("mod.open".to_owned(), json!({"name":"machine-add"}))]);
    assert_eq!(p.closes(), 0, "the welcome stays under the dialog");
    assert_eq!(p.log()[0]["stopped"], true);
    assert_eq!(page_of(p.last()), 2);
}

#[gpui::test]
fn welcome_security_card_says_it_is_off_and_opens_the_security_settings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("frame/welcome", &["w-security-open"]).run(cx, &staged, values_with(props()));
    assert!(p.trees[0].contains("w-security") && p.trees[0].contains("Off until you turn it on"), "{}", p.trees[0]);
    assert_eq!(p.runs(), [("app.settings".to_owned(), json!({"section":"security"}))]);
    assert_eq!(p.closes(), 1, "the welcome closes so Settings shows");
}

// The welcome's own functions, run by a script: `checks` calls `check(ok, what)` and the answer lists what failed.
fn welcome_checks(cx: &mut TestAppContext, checks: &str) -> String {
    let staged = Staged::new();
    let script = staged.0.join("frame/welcome/main.js");
    let text = std::fs::read_to_string(&script).unwrap();
    std::fs::write(&script, text + "\nexport { violet };\n").unwrap();
    std::fs::write(
        staged.0.join("main.js"),
        "import { View, div } from 'gpui-kit';\nimport { violet } from './frame/welcome/main.js';\n\
         const bad = [], check = (ok, what) => { if (!ok) bad.push(what); };\n"
            .to_owned()
            + checks
            + "\nexport default class extends View { render() { return div().child('FAILED ' + bad.slice(0, 20).join('; ') + ' END'); } }\n",
    )
    .unwrap();
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values_with(props()), Rc::default()))
        .unwrap();
    let window = cx.add_window(|_, _| Empty);
    let tree = window
        .update(cx, |_, window, cx| {
            let mut session = DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.clone(), policy, window, cx).unwrap();
            session.describe(window, cx).unwrap()
        })
        .unwrap();
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    tree
}

#[gpui::test]
fn welcome_violet_follows_the_lightness_of_the_window_in_every_colour_form(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let tree = welcome_checks(
        cx,
        r###"
// The violet: by the lightness of the window's face, in every form a theme can draw; never an error on one it can not.
for (const [face, want] of [
  ["#ffffff", "#7a2cff"], ["#FFFFFF", "#7a2cff"], ["#ffffff80", "#7a2cff"], ["#c0c0c0", "#7a2cff"], ["#808080", "#7a2cff"], ["#00ff00", "#7a2cff"],
  ["#7f7f7f", "#a57eff"], ["#16161A", "#a57eff"], ["#000000", "#a57eff"], ["#000000ff", "#a57eff"], ["#ff0000", "#a57eff"], ["#0000ff", "#a57eff"],
]) check(violet({ popover: face }) === want, `violet on ${face}: ${violet({ popover: face })}`);
for (const face of ["ffffff", " #ffffff ", "##ffffff", "+fffff", "", "red"]) {
  let got;
  try { got = violet({ popover: face }); } catch (e) { got = String(e); }
  check(got === "#7a2cff" || got === "#a57eff", `violet on "${face}": ${got}`);
}
"###,
    );
    assert!(tree.contains("FAILED  END"), "{tree}");
}

// The welcome in a real window: a timer keeps its state in `t.state`.
const LIVE_WELCOME: &str = r#"
import Real from './frame/welcome/main.js';
import { setShared } from 'h0x';
export default class Scenario extends Real {
  init(props, cx) {
    super.init(props, cx);
    cx.timer.every(10, () => setShared('t.state', { page: this.page }));
  }
}
"#;

// What lies behind the welcome: the app's window drag starts from a press the welcome lets through.
struct Behind(gpui::Entity<gpui_shell::ShellRoot>, Rc<RefCell<usize>>);
impl gpui::Render for Behind {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
        let presses = self.1.clone();
        gpui::div().size_full().on_mouse_down(gpui::MouseButton::Left, move |_, _, _| *presses.borrow_mut() += 1).child(self.0.clone())
    }
}

#[gpui::test]
fn welcome_clicks_keys_scrolling_and_dragging_work_in_a_real_window(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px};
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(staged.0.join("main.js"), LIVE_WELCOME).unwrap();
    let values = values_with(props());
    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("live-welcome.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(module(values, calls.clone()))
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let presses = Rc::new(RefCell::new(0));
    let behind = presses.clone();
    let window = cx.add_window(|window, cx| Behind(runtime.try_load(&staged.0, window, cx).unwrap(), behind));
    let mut visual = VisualTestContext::from_window(*window, cx);
    let visual = &mut visual;
    // The size the app opens it at.
    visual.simulate_resize(gpui::size(px(660.), px(600.)));
    visual.update(|window, _| window.activate_window());
    let draw = |visual: &mut VisualTestContext| {
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
    };
    files_wait(visual, 650);
    draw(visual);
    let state = |visual: &mut VisualTestContext| {
        files_wait(visual, 10);
        calls.borrow().shared["t.state"].clone()
    };
    assert_eq!(state(visual), json!({"page": 1}));
    let pointer = |visual: &mut VisualTestContext, y: f32| {
        for x in [100., 200.] {
            visual.simulate_mouse_move(point(px(x), px(y)), None, Modifiers::default());
        }
    };
    pointer(visual, 24.);

    // A press on the header reaches the window behind, one on the page does not.
    draw(visual);
    for (y, want) in [(24., 1), (300., 1)] {
        visual.simulate_mouse_down(point(px(200.), px(y)), MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(point(px(200.), px(y)), MouseButton::Left, Modifiers::default());
        assert_eq!(*presses.borrow(), want, "pressed at {y}");
    }

    // The page scrolls, and stays where it was when the pointer moves. The security points have a violet edge.
    let edge = |visual: &mut VisualTestContext| {
        draw(visual);
        let violets = ["#7a2cff", "#a57eff"].map(|c| crate::settings::parse_hex(c).unwrap());
        let same = |a: gpui::Hsla, b: gpui::Hsla| (a.h - b.h).abs() < 0.01 && (a.s - b.s).abs() < 0.01 && (a.l - b.l).abs() < 0.01 && a.a > 0.9;
        visual.update(|window, _| {
            let scale = window.scale_factor();
            let tops = window.painted_quads().into_iter().filter(|q| violets.iter().any(|v| same(q.border_color, *v))).map(|q| q.bounds.origin.y.0 / scale);
            tops.fold(f32::MAX, f32::min)
        })
    };
    let before = edge(visual);
    assert!(before < 600., "the security points are on the page");
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: point(px(300.), px(300.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
        ..Default::default()
    });
    let scrolled = edge(visual);
    assert!((before - scrolled - 40.).abs() < 1., "scrolled from {before} to {scrolled}");
    pointer(visual, 200.);
    files_wait(visual, 50);
    assert!((edge(visual) - scrolled).abs() < 1., "the page jumped to {}", edge(visual));

    // Next, with a repaint between the press and the release.
    let next = point(px(630.), px(573.));
    visual.simulate_mouse_move(next, None, Modifiers::default());
    draw(visual);
    visual.simulate_mouse_down(next, MouseButton::Left, Modifiers::default());
    files_wait(visual, 50);
    draw(visual);
    visual.simulate_mouse_up(next, MouseButton::Left, Modifiers::default());
    assert_eq!(state(visual)["page"], 2);
    for (keys, page) in [("left", 1), ("enter", 2), ("right", 3), ("left", 2)] {
        pointer(visual, 24.);
        files_keys(visual, keys);
        let now = state(visual);
        assert!(now["page"] == page, "{keys}: {now}");
    }

    // Escape closes.
    files_keys(visual, "escape");
    assert_eq!(calls.borrow().shared["frame.welcomed"], json!("skipped"));
    assert!(calls.borrow().effects.iter().any(|(name, args)| name == "closeOverlay" && args[0] == "o1"), "{:?}", calls.borrow().effects);
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
}

#[gpui::test]
fn settings_give_scripts_every_one_of_the_apps_settings(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        "import { View, div } from 'gpui-kit';\nimport { settings } from 'h0x';\nimport { note } from 'fixture';\nexport default class extends View { render() { note(settings()); return div(); } }\n",
    )
    .unwrap();
    let notes = Rc::new(RefCell::new(Vec::<Value>::new()));
    let noted = notes.clone();
    // The app's own `settings()`, not the fixture's.
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(super::module(super::Instance { name: "test".into(), props: Value::Null }, 1))
        .unwrap()
        .with_host_module(HostModule::new("fixture").function("note", move |a| {
            noted.borrow_mut().push(from_host(a.value(0)?));
            Ok(HostValue::Null)
        }))
        .unwrap();
    let window = cx.add_window(|_, _| Empty);
    let mut session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.clone(), policy, window, cx))
        .unwrap()
        .unwrap();
    let want = from_host(&to_host(&serde_json::to_value(&*crate::settings::get()).unwrap()));
    assert!(want.as_object().unwrap().len() > 10, "{want}");
    window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    assert_eq!(notes.borrow().last(), Some(&want), "the script asked and got them all");
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
}

#[gpui::test]
fn welcome_main_button_and_violet_are_readable_in_every_shipped_theme(cx: &mut TestAppContext) {
    fn contrast(a: &str, b: &str) -> f32 {
        let light = |color: &str| {
            let color = gpui::Rgba::from(crate::settings::parse_hex(color).unwrap_or_else(|| panic!("{color}")));
            let ch = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
            0.2126 * ch(color.r) + 0.7152 * ch(color.g) + 0.0722 * ch(color.b)
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let files = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/defaults/themes")).unwrap();
    let mut names: Vec<String> = files.map(|f| f.unwrap().file_name().to_str().unwrap().trim_end_matches(".json").to_owned()).collect();
    names.extend(crate::settings::PRESETS.iter().map(|n| n.to_string()));
    assert!(names.len() >= 15, "{names:?}");
    let mut bad = Vec::new();
    for name in names {
        crate::settings::set(crate::settings::Settings { theme: name.clone(), ..Default::default() });
        let theme = crate::settings::theme();
        let tree = describe_with_values(cx, &staged, "frame/welcome", values_with(props()), None).unwrap();
        // The button is drawn in these two colors, so their contrast is what the person sees.
        let (face, ink) = (&theme["foreground"], &theme["popover"]);
        let button = tree.lines().find(|l| l.contains(":id[Str(\"w-next\")]")).unwrap_or_else(|| panic!("{name}: no main button: {tree}"));
        assert!(button.contains(&format!(".bg[Str({face:?})]")) && button.contains(&format!(".text_color[Str({ink:?})]")), "{name}: {button}");
        if contrast(face, ink) < 4.5 {
            bad.push(format!("{name}: main button {ink} on {face}, {:.2}", contrast(face, ink)));
        }
        let violets: Vec<&str> = ["#7a2cff", "#a57eff"].into_iter().filter(|v| tree.contains(v)).collect();
        assert_eq!(violets.len(), 1, "{name}: one violet: {violets:?}");
        if contrast(violets[0], &theme["popover"]) < 3.0 {
            bad.push(format!("{name}: {} on {}", violets[0], theme["popover"]));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

// ---------------------------------------------------------------- what's new

#[gpui::test]
fn whats_new_close_and_got_it_each_close_the_window_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, stops) in [("wn-close", true), ("wn-done", false)] {
        let p = Click::new("frame/whatsnew", &[id]).run(cx, &staged, with_props(json!({"notes":[]})));
        assert_eq!(p.closes(), 1, "{id}");
        assert_eq!(p.log()[0]["stopped"], stops, "{id}");
        assert!(p.runs().is_empty(), "{id}: {:?}", p.runs());
    }
}

// ---------------------------------------------------------------- feedback

// Feedback with `sendFeedback` answering each of `sends` in turn (null: the browser opened; a string: why not)
// and the file picker answering each of `picks`.
fn feedback_host(sends: Vec<Value>, picks: Vec<Value>) -> impl FnOnce(HostModule, &Rc<RefCell<Calls>>) -> HostModule {
    move |m, calls| {
        let (sent, picked) = (calls.clone(), calls.clone());
        let sends = RefCell::new(sends);
        let picks = RefCell::new(picks);
        m.async_function("sendFeedback", move |a| {
            sent.borrow_mut().effects.push(("sendFeedback".into(), (0..2).filter_map(|i| a.get(i).map(from_host)).collect()));
            let reply = sends.borrow_mut().remove(0);
            Ok(std::future::ready(Ok(to_host(&reply))))
        })
        .async_function("feedbackPickImages", move |_| {
            picked.borrow_mut().effects.push(("feedbackPickImages".into(), Vec::new()));
            let reply = picks.borrow_mut().remove(0);
            Ok(std::future::ready(match reply {
                Value::String(why) => Err(HostError::new(why)),
                reply => Ok(to_host(&reply)),
            }))
        })
    }
}

#[gpui::test]
fn feedback_open_issue_sends_the_draft_once_and_cancel_then_reads_done_and_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("frame/feedback", &["feedback-send", "feedback-cancel"]).run_with(
        cx,
        &staged,
        values_with(props()),
        Calls::default(),
        feedback_host(vec![Value::Null], vec![]),
    );
    assert_eq!(p.effects("sendFeedback"), [json!([{"message":"A prefilled message","email":""}, []])]);
    assert!(p.trees[1].contains("Your browser opened a new GitHub issue"), "{}", p.trees[1]);
    assert!(!p.trees[1].contains("\"feedback-send\"") && holder(&p.trees[1], "Done").contains("\"feedback-cancel\""), "{}", p.trees[1]);
    assert_eq!(p.closes(), 1, "Done closes it");
    assert_eq!(p.names().iter().filter(|n| *n == "closeOverlay").count(), 1);
}

#[gpui::test]
fn feedback_open_issue_that_fails_shows_why_and_can_be_pressed_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let why = "Could not open your browser.";
    let p = Click::new("frame/feedback", &["feedback-send", "feedback-send"]).run_with(
        cx,
        &staged,
        values_with(props()),
        Calls::default(),
        feedback_host(vec![json!(why), Value::Null], vec![]),
    );
    assert_eq!(p.effects("sendFeedback").len(), 2);
    assert!(p.trees[1].contains(&format!("text {why:?}")), "{}", p.trees[1]);
    assert!(holder(&p.trees[1], "Open issue").contains("\"feedback-send\""), "not stuck on Opening…: {}", p.trees[1]);
    assert!(p.trees[2].contains("Your browser opened a new GitHub issue") && !p.trees[2].contains(why), "{}", p.trees[2]);
    assert_eq!(p.closes(), 0);
}

#[gpui::test]
fn feedback_open_issue_does_nothing_without_a_message_and_sends_once_when_pressed_twice(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for message in ["", "   \n  "] {
        let p = Click::new("frame/feedback", &["feedback-send"]).run_with(
            cx,
            &staged,
            with_props(json!({"message": message})),
            Calls::default(),
            feedback_host(vec![], vec![]),
        );
        assert!(p.effects("sendFeedback").is_empty(), "{message:?}");
        assert!(holder(p.last(), "Open issue").contains("\"feedback-send\""), "{message:?}: {}", p.last());
    }
    let p = Click { double: true, ..Click::new("frame/feedback", &["feedback-send"]) }.run_with(
        cx,
        &staged,
        values_with(props()),
        Calls::default(),
        feedback_host(vec![Value::Null], vec![]),
    );
    assert_eq!(p.effects("sendFeedback").len(), 1, "a double click opens one issue");
}

#[gpui::test]
fn report_a_bug_sends_the_previewed_text_without_an_unticked_log_and_shows_the_number(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (sent, said) in [(true, "Sent. Thank you."), (false, "Saved. It goes out when you are online.")] {
        let host = feedback_host(vec![json!({"number": "HX-7K2M", "sent": sent})], vec![]);
        let p = Click::new("frame/feedback", &["feedback-log", "feedback-send", "feedback-copy"]).run_with(
            cx,
            &staged,
            values_with(props()),
            Calls::default(),
            move |m, calls| {
                host(m, calls).function("feedbackPreview", |a| {
                    let mut body = json!({"message": a.string(0)?});
                    if a.get(3).map(from_host) == Some(Value::Bool(true)) {
                        body["log"] = "first log line\nsecond".into();
                    }
                    Ok(to_host(&json!({"body": body, "direct": true, "hasLog": true, "note": null})))
                })
            },
        );
        assert!(p.trees[0].contains("Report a bug") && holder(&p.trees[0], "Send report").contains("\"feedback-send\""), "{}", p.trees[0]);
        assert!(p.trees[0].contains("first log line") && p.trees[0].contains("They may be made smaller"), "{}", p.trees[0]);
        assert!(!p.trees[1].contains("first log line"), "{}", p.trees[1]);
        assert_eq!(p.effects("sendFeedback"), [json!([{"message": "A prefilled message"}, []])]);
        assert!(p.trees[2].contains(said) && p.trees[2].contains("HX-7K2M"), "{}", p.trees[2]);
        assert_eq!(p.effects("copyText"), [json!(["HX-7K2M"])]);
    }
}

// The window of a build that sends reports itself; the log is in the body only while it is ticked.
fn direct_host(sends: Vec<Value>, picks: Vec<Value>) -> impl FnOnce(HostModule, &Rc<RefCell<Calls>>) -> HostModule {
    move |m, calls| {
        feedback_host(sends, picks)(m, calls).function("feedbackPreview", |a| {
            let mut body = json!({"message": a.string(0)?, "email": null, "images": a.get(2).map(from_host), "system": {"cpu": "fixture cpu"}});
            if a.get(3).map(from_host) == Some(Value::Bool(true)) {
                body["log"] = "first log line\nC:\\Temp\\core log".into();
            }
            Ok(to_host(&json!({"body": body, "direct": true, "hasLog": true, "note": "A note to read."})))
        })
    }
}

#[gpui::test]
fn a_draft_from_an_agent_is_marked_and_never_sent_by_itself(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Presses that are not Send: the window is open for several frames and is then closed.
    let p = Click::new("frame/feedback", &["feedback-body", "feedback-log", "feedback-log", "feedback-cancel"]).run_with(
        cx,
        &staged,
        with_props(json!({"message": "From the agent", "from": "agent"})),
        Calls::default(),
        direct_host(vec![], vec![]),
    );
    assert!(p.trees.iter().all(|t| t.contains("Drafted by an agent: read it before sending")), "{}", p.last());
    assert!(p.last().contains("From the agent"), "{}", p.last());
    assert!(p.effects("sendFeedback").is_empty());
    assert_eq!(p.closes(), 1);
}

#[gpui::test]
fn everything_in_the_report_is_on_the_screen_before_it_is_sent(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("frame/feedback", &["feedback-add", "feedback-send"]).run_with(
        cx,
        &staged,
        with_props(json!({"message": "Two\nlines"})),
        Calls::default(),
        direct_host(vec![json!({"number": "HX-7K2M", "sent": true})], vec![json!([{"path": "/fixture/one.png"}])]),
    );
    let shown = &p.trees[1];
    for line in ["Two", "lines", "first log line", "C:\\Temp\\core log", "  \"images\": 1,", "    \"cpu\": \"fixture cpu\"", "A note to read."] {
        assert!(shown.contains(&format!("text {line:?}")), "{line}: {shown}");
    }
    let log = "first log line\nC:\\Temp\\core log";
    let body = json!({"message": "Two\nlines", "email": null, "images": 1, "system": {"cpu": "fixture cpu"}, "log": log});
    assert_eq!(p.effects("sendFeedback"), [json!([body, ["/fixture/one.png"]])]);
}

// The upload takes as long as it takes: a second press sends nothing more, and the window can be closed.
#[gpui::test]
fn a_report_on_its_way_is_not_sent_twice_and_does_not_hold_the_window(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("frame/feedback", &["feedback-send", "feedback-send", "feedback-cancel"]).run_with(
        cx,
        &staged,
        values_with(props()),
        Calls::default(),
        |m, calls| {
            let sent = calls.clone();
            direct_host(vec![], vec![])(m, calls).async_function("sendFeedback", move |_| {
                sent.borrow_mut().effects.push(("sendFeedback".into(), Vec::new()));
                Ok(std::future::pending::<Result<HostValue, HostError>>())
            })
        },
    );
    assert_eq!(p.effects("sendFeedback").len(), 1);
    for tree in &p.trees[1..] {
        assert!(holder(tree, "Sending\u{2026}").contains("\"feedback-send\"") && !tree.contains("Sent. Thank you."), "{tree}");
    }
    assert_eq!(p.closes(), 1);
}

#[gpui::test]
fn a_report_that_could_not_be_saved_or_was_refused_keeps_the_text_and_goes_at_the_next_press(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for why in ["Couldn't save the report: no space left. Your text is still here.", "The server did not take the report. Your text is still here."] {
        let sends = vec![json!(why), json!({"number": "HX-7K2M", "sent": true})];
        let p = Click::new("frame/feedback", &["feedback-add", "feedback-send", "feedback-send"]).run_with(
            cx,
            &staged,
            values_with(props()),
            Calls::default(),
            direct_host(sends, vec![json!([{"path": "/fixture/one.png"}])]),
        );
        let failed = &p.trees[2];
        assert!(failed.contains(&format!("text {why:?}")) && !failed.contains("Sent. Thank you."), "{failed}");
        assert!(failed.contains("A prefilled message") && failed.contains("/fixture/one.png"), "{failed}");
        assert!(holder(failed, "Send report").contains("\"feedback-send\""), "{failed}");
        let sent = p.effects("sendFeedback");
        assert!(sent.len() == 2 && sent[0] == sent[1], "{sent:?}");
        assert!(p.last().contains("Sent. Thank you.") && !p.last().contains(why), "{}", p.last());
    }
}

#[gpui::test]
fn a_fourth_picture_from_one_pick_is_left_out_and_said(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let three = json!([{"path": "/fixture/b.png"}, {"path": "/fixture/c.png"}, {"path": "/fixture/d.png"}]);
    let p = Click::new("frame/feedback", &["feedback-add", "feedback-add"]).run_with(
        cx,
        &staged,
        values_with(props()),
        Calls::default(),
        direct_host(vec![], vec![json!([{"path": "/fixture/a.png"}]), three]),
    );
    assert!(p.last().contains("/fixture/c.png") && !p.last().contains("/fixture/d.png"), "{}", p.last());
    assert!(p.last().contains("text \"Up to 3 screenshots.\""), "{}", p.last());
}

// The form, telling every 50 ms what has the keyboard and what it holds.
const WATCHED_FORM: &str = r#"import Real from './frame/feedback/main.js';
import { setShared } from "h0x";
export default class Scenario extends Real {
  init(props, cx) {
    super.init(props, cx);
    cx.timer.every(50, () => {
      const at = [...this.handles].filter(([, h]) => h.is_focused()).map(([id]) => id);
      if (!at.length && this.field) at.push(this.field);
      setShared("form", { at: at.join("+"), message: this.message.value(), email: this.email.value(), shots: [...this.shots], log: this.log, sent: this.sent });
    });
  }
}"#;

// The form beside something else that can have the keyboard, as a terminal has.
struct BesideForm(gpui::Entity<gpui_shell::ShellRoot>, gpui::FocusHandle);
impl gpui::Render for BesideForm {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement as _, ParentElement as _, Styled as _};
        gpui::div().size_full().child(gpui::div().track_focus(&self.1).size(gpui::px(1.))).child(self.0.clone())
    }
}

struct LiveForm {
    visual: gpui::VisualTestContext,
    calls: Rc<RefCell<Calls>>,
    other: gpui::FocusHandle,
}

impl LiveForm {
    // Pressed and released, as a button needs it to take the key for a click.
    fn key(&mut self, key: &str) -> String {
        files_keys(&mut self.visual, key);
        self.visual.update(|window, cx| window.draw(cx).clear(cx));
        self.visual.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
        self.at()
    }

    fn write(&mut self, text: &str) {
        self.visual.update(|window, cx| window.draw(cx).clear(cx));
        self.visual.simulate_input(text);
    }

    fn state(&mut self) -> Value {
        files_wait(&mut self.visual, 50);
        self.visual.update(|window, cx| window.draw(cx).clear(cx));
        files_wait(&mut self.visual, 50);
        self.calls.borrow().shared["form"].clone()
    }

    // What has the keyboard; empty when nothing in the form has it.
    fn at(&mut self) -> String {
        self.state()["at"].as_str().unwrap().to_owned()
    }

    fn walk_to(&mut self, stop: &str) {
        for _ in 0..12 {
            if self.key("tab") == stop {
                return;
            }
        }
        panic!("Tab does not reach {stop}");
    }

    fn count(&self, name: &str) -> usize {
        done_with(&self.calls, name).len()
    }

    fn close(mut self) {
        self.visual.update(|window, _| window.remove_window());
        self.visual.run_until_parked();
        assert!(self.calls.borrow().unexpected.is_empty(), "{:?}", self.calls.borrow().unexpected);
    }
}

fn live_form(cx: &mut TestAppContext, staged: &Staged, host: impl FnOnce(HostModule, &Rc<RefCell<Calls>>) -> HostModule) -> LiveForm {
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(staged.0.join("main.js"), WATCHED_FORM).unwrap();
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("live-form.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host(module(with_props(json!({"message": ""})), calls.clone()), &calls))
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| BesideForm(runtime.try_load(&staged.0, window, cx).unwrap(), cx.focus_handle()));
    let other = window.update(cx, |this, _, _| this.1.clone()).unwrap();
    cx.update(|cx| crate::keys::install(vec![], cx));
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(gpui::size(gpui::px(680.), gpui::px(650.)));
    files_wait(&mut visual, 50);
    LiveForm { visual, calls, other }
}

// A `sendFeedback` that ends when the test says so.
fn slow_send(m: HostModule, calls: &Rc<RefCell<Calls>>) -> (HostModule, async_channel::Sender<Value>) {
    let (end, ended) = async_channel::unbounded::<Value>();
    let calls = calls.clone();
    let m = m.async_function("sendFeedback", move |a| {
        calls.borrow_mut().effects.push(("sendFeedback".into(), (0..2).filter_map(|i| a.get(i).map(from_host)).collect()));
        let ended = ended.clone();
        Ok(async move { Ok(to_host(&ended.recv().await.unwrap())) })
    });
    (m, end)
}

fn sent_report() -> Value {
    json!({"number": "HX-7K2M", "sent": true})
}

#[gpui::test]
fn tab_and_shift_tab_go_round_every_stop_of_the_report_and_change_no_text(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (send, add) = ("feedback-send", "feedback-add");
    for (log, text, picture, stops) in [
        (true, "words", true, vec!["message", "shot-x-0", add, "email", "feedback-log", "feedback-cancel", send]),
        (false, "words", false, vec!["message", add, "email", "feedback-cancel", send]),
        (true, "", false, vec!["message", add, "email", "feedback-log", "feedback-cancel"]),
        (true, "  ", false, vec!["message", add, "email", "feedback-log", "feedback-cancel"]),
    ] {
        let mut form = live_form(cx, &staged, |m, calls| {
            direct_host(vec![], vec![json!([{"path": "/fixture/a.png"}])])(m, calls).function("feedbackPreview", move |a| {
                Ok(to_host(&json!({"body": {"message": a.string(0)?}, "direct": true, "hasLog": log, "note": null})))
            })
        });
        form.write(text);
        if picture {
            form.walk_to(add);
            assert_eq!(form.key("space"), add, "the picture is added and the button keeps the keyboard");
            form.walk_to("message");
        }
        assert_eq!(form.at(), "message");
        let mut round = stops.clone();
        round.rotate_left(1);
        let forward: Vec<String> = stops.iter().map(|_| form.key("tab")).collect();
        assert_eq!(forward, round, "log {log}, {text:?}");
        let back: Vec<String> = stops.iter().map(|_| form.key("shift-tab")).collect();
        assert_eq!(back, stops.iter().rev().copied().collect::<Vec<_>>(), "log {log}, {text:?}");
        let state = form.state();
        assert_eq!((&state["message"], &state["email"]), (&json!(text), &json!("")), "Tab is no indent here");
        // The fields take what is typed once Tab is in them.
        form.walk_to("email");
        form.write("a@b.c");
        assert_eq!(form.state()["email"], "a@b.c");
        form.close();
    }
}

#[gpui::test]
fn enter_sends_once_skips_send_while_it_goes_and_then_copies_and_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut end = None;
    let mut form = live_form(cx, &staged, |m, calls| {
        let (m, sender) = slow_send(direct_host(vec![], vec![])(m, calls), calls);
        end = Some(sender);
        m
    });
    form.write("words");
    assert_eq!(form.key("shift-tab"), "feedback-send");
    form.key("enter");
    form.key("enter");
    assert_eq!(form.count("sendFeedback"), 1);
    assert_eq!(done_with(&form.calls, "sendFeedback")[0][0]["message"], "words");
    let (first, back) = (form.key("tab"), form.key("shift-tab"));
    assert_eq!((first.as_str(), back.as_str()), ("message", "feedback-cancel"), "no Send while it goes");
    assert_eq!(form.key("tab"), "message");
    form.walk_to("feedback-cancel");
    form.key("enter");
    assert_eq!(form.count("closeOverlay"), 1, "Cancel works while it is sent");

    end.unwrap().try_send(sent_report()).unwrap();
    assert!(form.at() == "feedback-cancel" && form.state()["sent"] == true, "Done has the keyboard");
    assert_eq!(form.key("tab"), "feedback-copy");
    form.key("enter");
    assert_eq!(done_with(&form.calls, "copyText"), [[json!("HX-7K2M")]]);
    let round: Vec<String> = ["tab", "tab", "shift-tab", "shift-tab"].iter().map(|k| form.key(k)).collect();
    assert_eq!(round, ["feedback-cancel", "feedback-copy", "feedback-cancel", "feedback-copy"]);
    form.key("tab");
    form.key("enter");
    assert_eq!((form.count("closeOverlay"), form.count("sendFeedback")), (2, 1), "Done closes");
    form.close();
}

#[gpui::test]
fn escape_closes_the_report_from_every_stop(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut form = live_form(cx, &staged, direct_host(vec![sent_report()], vec![json!([{"path": "/fixture/a.png"}])]));
    form.write("words");
    form.walk_to("feedback-add");
    form.key("space");
    let mut closed = 0;
    let mut from_all = |form: &mut LiveForm, stops: usize| {
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..stops {
            let at = form.key("tab");
            form.key("escape");
            closed += 1;
            assert_eq!(form.count("closeOverlay"), closed, "from {at}");
            seen.insert(at);
        }
        assert_eq!(seen.len(), stops, "{seen:?}");
    };
    from_all(&mut form, 7);
    assert_eq!(form.count("sendFeedback"), 0);
    form.walk_to("feedback-send");
    form.key("enter");
    from_all(&mut form, 2);
    form.close();
}

#[gpui::test]
fn removing_a_picture_or_adding_the_third_leaves_the_keyboard_in_the_message(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let paths = ["/fixture/a.png", "C:\\My Shots\\b.png", "/fixture/c.png"];
    for gone in 0..3 {
        let picks = paths.iter().map(|p| json!([{"path": p}])).collect();
        let mut form = live_form(cx, &staged, direct_host(vec![], picks));
        form.walk_to("feedback-add");
        assert_eq!([form.key("space"), form.key("space"), form.key("space")], ["feedback-add", "feedback-add", "message"], "the button leaves at the third");
        assert_eq!(form.state()["shots"], json!(paths));
        form.walk_to(&format!("shot-x-{gone}"));
        assert_eq!(form.key("enter"), "message");
        let mut left = paths.to_vec();
        left.remove(gone);
        assert_eq!(form.state()["shots"], json!(left));
        form.write("typed on");
        assert_eq!(form.state()["message"], "typed on");
        form.close();
    }
}

// The button with the keyboard goes here too, without a press on it.
#[gpui::test]
fn a_third_picture_dropped_while_add_has_the_keyboard_leaves_escape_working(cx: &mut TestAppContext) {
    use gpui::{ExternalPaths, FileDropEvent, InputEvent, point, px};
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut form = live_form(cx, &staged, |m, calls| {
        direct_host(vec![], vec![json!([{"path": "/fixture/a.png"}, {"path": "/fixture/b.png"}])])(m, calls)
            .function("feedbackAttachImages", |_| Ok(to_host(&json!([{"path": "/fixture/c.png"}]))))
    });
    form.walk_to("feedback-add");
    assert_eq!(form.key("space"), "feedback-add");
    let position = point(px(340.), px(300.));
    form.visual.update(|window, cx| {
        window.dispatch_event(FileDropEvent::Entered { position, paths: ExternalPaths(["/fixture/c.png".into()].into_iter().collect()) }.to_platform_input(), cx);
        window.draw(cx).clear(cx);
        window.dispatch_event(FileDropEvent::Submit { position }.to_platform_input(), cx);
    });
    assert_eq!(form.state()["shots"].as_array().unwrap().len(), 3);
    form.key("escape");
    assert_eq!(form.count("closeOverlay"), 1, "the keyboard is lost with the button");
    form.close();
}

#[gpui::test]
fn a_report_that_ends_while_something_else_has_the_keyboard_does_not_take_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (from, answer) in [("feedback-send", sent_report()), ("message", sent_report()), ("message", json!("The server did not take the report."))] {
        let mut end = None;
        let mut form = live_form(cx, &staged, |m, calls| {
            let (m, sender) = slow_send(direct_host(vec![], vec![])(m, calls), calls);
            end = Some(sender);
            m
        });
        form.write("words");
        form.key("shift-tab");
        form.key("enter");
        if from == "message" {
            form.walk_to("message");
        }
        let other = form.other.clone();
        form.visual.update(|window, cx| other.focus(window, cx));
        assert_eq!(form.at(), "", "{from}: the keyboard is elsewhere");
        end.unwrap().try_send(answer.clone()).unwrap();
        assert_eq!(form.state()["sent"], answer.is_object());
        assert!(form.visual.update(|window, _| other.is_focused(window)), "{from}: taken from the terminal");
        form.close();
    }
}

// The form's Tab is its own: in any other text field of the app it still indents.
#[gpui::test]
fn tab_still_indents_in_a_text_field_outside_the_report(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let calls = Rc::new(RefCell::new(Calls::default()));
    std::fs::write(
        staged.0.join("main.js"),
        r#"import { View, div } from "gpui-kit";
import { TextareaState, Textarea } from "gpui-base";
import { setShared } from "h0x";
export default class Scenario extends View {
  init(_p, cx) { this.text = TextareaState.new({ value: "", rows: 4 }); this.text.focus(); cx.timer.every(50, () => setShared("text", this.text.value())); }
  render() { return div().size_full().child(Textarea.new(this.text)); }
}"#,
    )
    .unwrap();
    let policy = Policy::new().with_capabilities(Capabilities::new().read_roots([staged.0.clone()]));
    gpui_shell::policy::set_default(policy.with_host_module(module(values_with(props()), calls.clone())).unwrap());
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| Behind(runtime.try_load(&staged.0, window, cx).unwrap(), Rc::default()));
    cx.update(|cx| crate::keys::install(vec![], cx));
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.update(|window, _| window.activate_window());
    files_wait(&mut visual, 50);
    let mut after = |key: &str| {
        files_keys(&mut visual, key);
        visual.simulate_input("x");
        files_wait(&mut visual, 50);
        calls.borrow().shared["text"].as_str().unwrap().to_owned()
    };
    let indented = after("tab");
    assert!(indented.len() > 1 && indented.trim_start() == "x", "{indented:?}");
    assert_eq!(after("shift-tab"), "xx", "and Shift+Tab takes it back");
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
}

// The form in a live window, with its sends answered by a report number.
fn feedback_live(cx: &mut TestAppContext, staged: &Staged, calls: &Rc<RefCell<Calls>>) -> gpui::VisualTestContext {
    std::fs::write(staged.0.join("main.js"), "import Real from './frame/feedback/main.js'; export default class Scenario extends Real {}").unwrap();
    let host = direct_host(vec![json!({"number": "HX-7K2M", "sent": true})], vec![json!([]); 40]);
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("live-feedback.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host(module(with_props(json!({"message": ""})), calls.clone()), calls))
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| Behind(runtime.try_load(&staged.0, window, cx).unwrap(), Rc::default()));
    // With the app's own Tab bindings, as `confirm_keys`.
    cx.update(|cx| crate::keys::install(vec![], cx));
    let mut visual = gpui::VisualTestContext::from_window(*window, cx);
    visual.update(|window, _| window.activate_window());
    visual.simulate_resize(gpui::size(gpui::px(680.), gpui::px(650.)));
    files_wait(&mut visual, 50);
    visual
}

fn done_with(calls: &Rc<RefCell<Calls>>, name: &str) -> Vec<Vec<Value>> {
    calls.borrow().effects.iter().filter(|(n, _)| n == name).map(|(_, a)| a.clone()).collect()
}

// The window opens with the cursor in the message, and Escape leaves it from there.
#[gpui::test]
fn a_report_can_be_written_at_once_and_closed_with_escape(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let (staged, calls) = (Staged::new(), Rc::new(RefCell::new(Calls::default())));
    let mut visual = feedback_live(cx, &staged, &calls);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("words");
    files_wait(&mut visual, 50);
    files_keys(&mut visual, "escape");
    assert_eq!(done_with(&calls, "closeOverlay").len(), 1);
    assert!(done_with(&calls, "sendFeedback").is_empty(), "closing is not sending");
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
}

// Written, unticked, sent and closed by Tab and Space alone: each stop is pressed once, whatever their order.
#[gpui::test]
fn a_report_can_be_unticked_sent_and_closed_by_keyboard_alone(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let (staged, calls) = (Staged::new(), Rc::new(RefCell::new(Calls::default())));
    let mut visual = feedback_live(cx, &staged, &calls);
    visual.update(|window, cx| window.draw(cx).clear(cx));
    visual.simulate_input("words");
    // A key goes down and up, as a button needs to take it for a click.
    let key = |visual: &mut gpui::VisualTestContext, key: &str| {
        files_keys(visual, key);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
        files_wait(visual, 50);
    };
    // The stand-in host closes nothing, so a Cancel on the way is only noted.
    for _ in 0..12 {
        key(&mut visual, "tab");
        key(&mut visual, "space");
        if !done_with(&calls, "sendFeedback").is_empty() {
            break;
        }
    }
    let sent = done_with(&calls, "sendFeedback");
    let before = done_with(&calls, "closeOverlay").len();
    for _ in 0..12 {
        key(&mut visual, "tab");
        key(&mut visual, "space");
    }
    let closed = done_with(&calls, "closeOverlay").len() > before;
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
    assert_eq!(sent.len(), 1, "Tab and Space never reach Send report: {:?}", calls.borrow().effects);
    assert_eq!(sent[0][0]["message"], "words");
    assert!(sent[0][0].get("log").is_none(), "Space on the tick leaves the log out: {:?}", sent[0]);
    assert!(closed, "Done closes it");
}

#[gpui::test]
fn feedback_add_screenshot_takes_three_and_each_cross_removes_its_own(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shots = ["/fixture/one.png", "C:\\Users\\me\\Pictures\\Screen Shot 2026-12-21 at 10.15.00.png", "/fixture/three.png", "/fixture/four.png"];
    let picks = shots.iter().map(|s| json!([{"path": s}])).collect();
    let ids = ["feedback-add", "feedback-add", "feedback-add", "shot-x-1", "feedback-add"];
    let p = Click::new("frame/feedback", &ids).run_with(cx, &staged, values_with(props()), Calls::default(), feedback_host(vec![], picks));
    let images = |tree: &str| shots.iter().filter(|s| tree.contains(&format!("image {s:?}"))).count();
    assert_eq!(p.trees.iter().map(|t| images(t)).collect::<Vec<_>>(), [0, 1, 2, 3, 2, 3]);
    assert!(!p.trees[3].contains("\"feedback-add\"") && p.trees[4].contains("\"feedback-add\""), "Add screenshot hides at three");
    assert!(!p.trees[4].contains(&format!("image {:?}", shots[1])) && p.trees[4].contains(&format!("image {:?}", shots[0])), "{}", p.trees[4]);
    assert!(p.trees[5].contains(&format!("image {:?}", shots[3])), "{}", p.trees[5]);
    assert_eq!(p.effects("feedbackPickImages").len(), 4);
    assert_eq!(p.closes(), 0);
}

#[gpui::test]
fn feedback_add_screenshot_shows_the_pickers_refusal_and_adds_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, pick, why) in [
        ("an error result", json!([{"error":"That file is not a picture."}]), "That file is not a picture."),
        ("a rejected pick", json!("the file dialog is unavailable"), "the file dialog is unavailable"),
    ] {
        let p = Click::new("frame/feedback", &["feedback-add"]).run_with(cx, &staged, values_with(props()), Calls::default(), feedback_host(vec![], vec![pick]));
        assert!(p.last().contains(why), "{label}: {}", p.last());
        assert!(!p.last().contains("\"shot-0\""), "{label}");
    }
}

#[gpui::test]
fn feedback_body_keeps_its_presses_from_the_window_and_does_nothing_else(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("frame/feedback", &["feedback-body"]).run_with(cx, &staged, values_with(props()), Calls::default(), feedback_host(vec![], vec![]));
    assert_eq!(p.log()[0]["stopped"], true);
    assert_eq!(p.closes(), 0);
    assert!(p.effects("sendFeedback").is_empty());
}

// At the size the app opens it at and in two smaller windows: the title and the buttons stay, only the middle scrolls.
#[gpui::test]
fn feedback_keeps_its_title_and_buttons_in_view_at_every_window_size(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px};
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(staged.0.join("main.js"), "import Real from './frame/feedback/main.js'; export default class Scenario extends Real {}").unwrap();
    let calls = Rc::new(RefCell::new(Calls::default()));
    // Each send is refused, so the form stays and can be sent again.
    let host = feedback_host(vec![json!("Could not open your browser."); 3], vec![]);
    gpui_shell::policy::set_default(
        Policy::new()
            .with_storage_path(staged.0.join("live-feedback.json"))
            .with_capabilities(Capabilities::new().storage(true).read_roots([staged.0.clone()]))
            .with_host_module(host(module(values_with(props()), calls.clone()), &calls))
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| Behind(runtime.try_load(&staged.0, window, cx).unwrap(), Rc::default()));
    let mut visual = VisualTestContext::from_window(*window, cx);
    let visual = &mut visual;
    visual.update(|window, _| window.activate_window());
    let draw = |visual: &mut VisualTestContext| {
        files_wait(visual, 50);
        visual.update(|window, cx| window.draw(cx).clear(cx));
    };
    // The fields and buttons (all have corners of 7) as left, top, right, bottom.
    let boxes = |visual: &mut VisualTestContext| -> Vec<[f32; 4]> {
        draw(visual);
        visual.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads().into_iter().filter(|q| (q.corner_radii.top_left.0 / scale - 7.).abs() < 0.5);
            quads
                .map(|q| {
                    let (x, y) = (q.bounds.origin.x.0 / scale, q.bounds.origin.y.0 / scale);
                    [x, y, x + q.bounds.size.width.0 / scale, y + q.bounds.size.height.0 / scale]
                })
                .collect()
        })
    };
    // The box that ends at (right, bottom): a button, narrower than any field.
    let button = |boxes: &[[f32; 4]], right: f32, bottom: f32| {
        boxes
            .iter()
            .copied()
            .find(|b| (b[2] - right).abs() < 1. && (b[3] - bottom).abs() < 1. && b[2] - b[0] < 200.)
            .unwrap_or_else(|| panic!("no button ends at {right}, {bottom}: {boxes:?}"))
    };
    let press = |visual: &mut VisualTestContext, b: [f32; 4]| {
        let at = point(px((b[0] + b[2]) / 2.), px((b[1] + b[3]) / 2.));
        visual.simulate_mouse_move(at, None, Modifiers::default());
        visual.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        draw(visual);
    };
    let count = |name: &str| calls.borrow().effects.iter().filter(|(n, _)| n == name).count();
    for (i, (w, h)) in [(680., 650.), (800., 500.), (480., 320.)].into_iter().enumerate() {
        visual.simulate_resize(gpui::size(px(w), px(h)));
        draw(visual);
        // In the bottom right corner: 24 from the right, 16 from the bottom, 10 apart.
        let shown = boxes(visual);
        let send = button(&shown, w - 24., h - 16.);
        let cancel = button(&shown, send[0] - 10., h - 16.);
        assert!(cancel[0] > 0. && send[1] > 0., "{w}x{h}: {cancel:?} {send:?}");
        press(visual, send);
        assert_eq!(count("sendFeedback"), i + 1, "{w}x{h}: Open issue");
        press(visual, cancel);
        assert_eq!(count("closeOverlay"), i + 1, "{w}x{h}: Cancel");
        // The message box is the first field: the title and a label are above it.
        let field = |boxes: &[[f32; 4]]| boxes.iter().filter(|b| b[2] - b[0] > w / 2.).map(|b| b[1]).fold(f32::MAX, f32::min);
        let top = field(&boxes(visual));
        assert!(top > 60. && top < h, "{w}x{h}: the message box starts at {top}");
        if h < 400. {
            visual.simulate_event(gpui::ScrollWheelEvent {
                position: point(px(100.), px(top - 15.)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-40.))),
                ..Default::default()
            });
            let scrolled = boxes(visual);
            assert!((top - field(&scrolled) - 40.).abs() < 1., "scrolled from {top} to {}", field(&scrolled));
            assert_eq!(button(&scrolled, w - 24., h - 16.), send, "the buttons do not scroll");
        }
    }
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
}

// ---------------------------------------------------------------- consent

#[gpui::test]
fn consent_buttons_save_the_answer_for_this_code_and_then_close(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "a-mod-with-the-longest-name-anyone-would-give-it-on-a-bad-day-1";
    for (id, allow) in [("consent-yes", true), ("consent-no", false)] {
        for (mod_id, folder) in [("my-mod", "/fixture/app/mods/my-mod".to_owned()), (long, format!("C:\\Users\\me\\AppData\\Roaming\\h0x-ade\\mods\\{long}"))] {
            let mut calls = Calls::default();
            calls.files.insert("/fixture/app/settings.json".into(), "{\"zoom\": 1.25}".into());
            let values = with_props(json!({"id": mod_id, "folder": folder, "hash": "h1"}));
            let p = Click::new("frame/consent", &[id]).run_with(cx, &staged, values, calls, |m, _| m);
            assert_eq!(written(&p.calls, "/fixture/app/settings.json"), [json!({"zoom": 1.25, "mods": {mod_id: {"hash": "h1", "allow": allow}}})], "{id} {mod_id}");
            assert_eq!(p.closes(), 1, "{id} {mod_id}");
            assert!(p.trees[0].contains(&format!("text {:?}", format!("Allow the mod {mod_id} to run?"))) && p.trees[0].contains(&format!("text {folder:?}")), "{}", p.trees[0]);
            assert!(holder(&p.trees[0], "Allow").contains("\"consent-yes\"") && holder(&p.trees[0], "Don't allow").contains("\"consent-no\""), "{}", p.trees[0]);
        }
    }
}

#[gpui::test]
fn consent_answer_that_cannot_be_saved_says_so_and_keeps_the_question_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut calls = Calls::default();
    calls.files.insert("/fixture/app/settings.json".into(), "{}".into());
    calls.refusals.insert("writeTextFile /fixture/app/settings.json".into(), vec![Some("disk is full".into())]);
    let values = with_props(json!({"id": "my-mod", "folder": "/fixture/app/mods/my-mod", "hash": "h1"}));
    let p = Click::new("frame/consent", &["consent-yes"]).run_with(cx, &staged, values, calls, |m, _| m);
    assert_eq!(p.calls.borrow().attempts.len(), 3, "three tries");
    assert!(p.last().contains("Could not save your answer to settings.json: ") && p.last().contains("disk is full"), "{}", p.last());
    assert_eq!(p.closes(), 0, "the question stays");
    assert!(p.last().contains("\"consent-yes\""));
}

#[gpui::test]
fn consent_without_a_mod_or_hash_only_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, extra) in [("consent-yes", json!({"id": "my-mod"})), ("consent-no", json!({"hash": "h1"})), ("consent-yes", json!({"id": "", "hash": "h1"}))] {
        let p = Click::new("frame/consent", &[id]).run(cx, &staged, with_props(extra.clone()));
        assert!(p.calls.borrow().attempts.is_empty(), "{id} {extra}");
        assert_eq!(p.closes(), 1, "{id} {extra}");
    }
}

// ---------------------------------------------------------------- account menu

fn account_menu(name: &str) -> BTreeMap<String, Value> {
    let mut values = values_with(json!({"menu":"account","overlay":"o1"}));
    values.insert("account".into(), account_value(&[("u1", "google.com", "vijay"), ("u2", "github.com", name)], Some("u1")));
    values
}

#[gpui::test]
fn account_switch_row_switches_to_that_account_then_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Maximilian Alexander Featherstonehaugh-Worthington the Third of Kent";
    for name in ["sam", long] {
        let p = Click::new("frame/account", &["account-switch-u2"]).run(cx, &staged, account_menu(name));
        assert_eq!(p.effects("accountSwitch"), [json!(["u2"])], "{name}");
        let names = p.names();
        let (switch, close) = (names.iter().position(|n| n == "accountSwitch"), names.iter().position(|n| n == "closeOverlay"));
        assert!(switch < close && close.is_some(), "{name}: switches, then closes: {names:?}");
        assert_eq!(p.closes(), 1, "{name}");
        assert!(p.effects("notify").is_empty(), "{name}: {:?}", p.effects("notify"));
        assert!(holder(&p.trees[0], name).contains(".truncate"), "{name}: one line: {}", p.trees[0]);
        assert!(p.trees[1].contains("Waiting\u{2026}"), "{name}: {}", p.trees[1]);
    }
}

#[gpui::test]
fn account_switch_that_is_refused_tells_why_and_still_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, reply) in [("a refusal", Ok("That account needs to sign in again.")), ("an error", Err("keychain is locked"))] {
        let p = Click::new("frame/account", &["account-switch-u2"]).run_with(cx, &staged, account_menu("sam"), Calls::default(), move |m, calls| {
            let calls = calls.clone();
            m.function("accountSwitch", move |a| {
                calls.borrow_mut().effects.push(("accountSwitch".into(), vec![from_host(a.value(0)?)]));
                match reply {
                    Ok(why) => Ok(why.into()),
                    Err(why) => Err(HostError::new(why)),
                }
            })
        });
        let why = match reply {
            Ok(why) | Err(why) => why,
        };
        assert_eq!(p.effects("accountSwitch"), [json!(["u2"])], "{label}");
        let notes = p.effects("notify");
        assert_eq!(notes.len(), 1, "{label}: {notes:?}");
        assert_eq!(notes[0][0]["title"], "Account", "{label}");
        assert_eq!(notes[0][0]["level"], "error", "{label}");
        assert!(notes[0][0]["body"].as_str().unwrap().contains(why), "{label}: {notes:?}");
        assert_eq!(p.closes(), 1, "{label}");
    }
}

// ---------------------------------------------------------------- command palette

#[gpui::test]
fn palette_every_row_runs_its_own_command_with_its_arguments(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The longest agent name Settings takes (40 characters), in slot 5.
    let long = "Aider on the big model with every flag on";
    let long = &long[..40];
    let mut values = values_with(props());
    let mut agents = agents_fixture();
    agents[2]["name"] = json!(long);
    values.insert("knownAgentsList".into(), agents.clone());
    let count = Click { note: "this.rows().length", ..Click::new("frame/palette", &["pl-0"]) }.run(cx, &staged, values.clone()).log()[0]["note"].as_u64().unwrap() as usize;
    assert!(count > 20, "{count} rows");
    let ids: Vec<String> = (0..count).map(|i| format!("pl-{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let click = Click { before: "this.recent = []; this.query = \"\"; this.at = n;", note: "this.rows()[n].e", ..Click::new("frame/palette", &ids) };
    let p = click.run(cx, &staged, values);
    let log = p.log();
    let done = p.done();
    assert_eq!(done.len(), count, "one command per row: {done:?}");
    for (press, done) in log.iter().zip(&done) {
        let e = &press["note"];
        let name = e["name"].as_str().unwrap();
        let want = match name {
            "mod.clone" => ("openOverlay".to_owned(), json!({"mod":"prompt","kind":"dialog","width":380,"props":{"title":"Duplicate mod","hint":"Mod to copy; creates <name>-copy","command":{"name":"mod.clone","args":{}}}})),
            "layout.clone" => (name.to_owned(), json!({"name":"main"})),
            _ => (name.to_owned(), e.get("args").cloned().unwrap_or(Value::Null)),
        };
        assert_eq!(*done, want, "{}: {e}", press["id"]);
    }
    assert_eq!(p.closes(), count, "every row closes the palette");
    let agent = log.iter().map(|l| &l["note"]).find(|e| e["title"] == format!("New {long} session")).unwrap_or_else(|| panic!("no long agent row: {log:?}"));
    assert_eq!(agent["args"], json!({"index": 5}));
}

#[gpui::test]
fn palette_finds_report_a_bug_by_the_words_people_use_and_opens_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let words = ["bug", "report", "feedback", "problem", "issue"];
    let before = r#"this.query = ["bug", "report", "feedback", "problem", "issue"][n]; this.at = 0;"#;
    let note = r#"this.rows().slice(0, SHOWN_ROWS).findIndex((r) => r.e.name === "app.feedback" && r.e.title === "Report a bug")"#.replace("SHOWN_ROWS", "10");
    let p = Click { before, note: &note, ..Click::new("frame/palette", &["pl-0"; 5]) }.run(cx, &staged, values_with(props()));
    let places: Vec<Value> = p.log().iter().map(|l| l["note"].clone()).collect();
    for (word, place) in words.iter().zip(&places) {
        assert!(place.as_i64().unwrap() >= 0, "{word}: not in the ten rows that show: {places:?}");
    }
    assert_eq!((&places[0], &places[1]), (&json!(0), &json!(0)), "its own words put it first");
    assert_eq!(p.runs()[0].0, "app.feedback");
}

// ---------------------------------------------------------------- confirm, prompt, help

#[gpui::test]
fn confirm_cancel_only_closes_and_confirm_runs_the_command_after_closing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("mods/confirm", &["no"]).run(cx, &staged, values_with(props()));
    assert_eq!(p.closes(), 1);
    assert!(p.runs().is_empty(), "{:?}", p.runs());
    let p = Click::new("mods/confirm", &["yes"]).run(cx, &staged, values_with(props()));
    assert_eq!(p.names(), ["closeOverlay", "run"]);
    assert_eq!(p.runs(), [("space.rename".to_owned(), json!({"id":"s1"}))]);
    assert!(holder(&p.trees[0], "Confirm").contains("\"yes\"") && holder(&p.trees[0], "Cancel").contains("\"no\""), "{}", p.trees[0]);
}

#[gpui::test]
fn confirm_custom_buttons_each_run_their_own_command_and_keep_long_labels_whole(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Close every tab in this space and stop the agents running in them";
    let buttons = json!([
        {"label":"Keep it", "command":{"name":"tab.new","args":{"space":"s1"}}},
        {"id":"discard", "label":long, "primary":true, "command":{"name":"space.close","args":{"id":"s1"}}},
        {"label":"No arguments", "command":{"name":"app.help"}}
    ]);
    let title = "Close the space \u{1f980} called \u{201c}a very long space name that goes on and on and on\u{201d}?";
    for (id, want) in [
        ("choice-0", ("tab.new", json!({"space":"s1"}))),
        ("discard", ("space.close", json!({"id":"s1"}))),
        ("choice-2", ("app.help", json!({}))),
    ] {
        let p = Click::new("mods/confirm", &[id]).run(cx, &staged, with_props(json!({"buttons": buttons, "title": title, "detail": "x".repeat(2000)})));
        assert_eq!(p.runs(), [(want.0.to_owned(), want.1)], "{id}");
        assert_eq!(p.closes(), 1, "{id}");
        assert!(holder(&p.trees[0], long).contains("\"discard\""), "{id}: the label is whole: {}", p.trees[0]);
        assert!(p.trees[0].contains(&format!("text {title:?}")) && !p.trees[0].contains('\u{fffd}'), "{id}: {}", p.trees[0]);
        assert!(!p.trees[0].contains("\"yes\""), "custom buttons replace Confirm");
    }
}

#[gpui::test]
fn confirm_remember_goes_with_the_chosen_button_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let quit = |terminals: &str| json!({"name":"app.quit", "args":{"terminals":terminals}});
    let question = |remember: Value| {
        with_props(json!({"title":"Close?", "detail":"1 terminal is open.", "remember":remember, "buttons":[
            {"id":"close-all", "label":"Close all terminals", "primary":true, "command":quit("close")},
            {"id":"keep-running", "label":"Keep them running", "command":quit("keep")}
        ]}))
    };
    let cases: [(&[&str], Option<Value>); 5] = [
        (&["remember", "close-all"], Some(json!({"terminals":"close", "remember":true}))),
        (&["remember", "keep-running"], Some(json!({"terminals":"keep", "remember":true}))),
        (&["keep-running"], Some(json!({"terminals":"keep"}))),
        (&["remember", "remember", "close-all"], Some(json!({"terminals":"close"}))),
        (&["remember", "no"], None),
    ];
    for (ids, want) in cases {
        let p = Click::new("mods/confirm", ids).run(cx, &staged, question(json!(true)));
        assert_eq!(p.runs(), want.map(|args| ("app.quit".to_owned(), args)).into_iter().collect::<Vec<_>>(), "{ids:?}");
        assert_eq!(p.closes(), 1, "{ids:?}");
        assert!(p.trees[0].contains("text \"Remember my choice\""), "{}", p.trees[0]);
    }
    // Every other question has no checkbox.
    let p = Click::new("mods/confirm", &["close-all"]).run(cx, &staged, question(Value::Null));
    assert!(!p.trees[0].contains("Remember my choice"), "{}", p.trees[0]);
}

// The shipped confirm alone in a real window, with the app's own Tab bindings; `keys` are pressed and released one by one.
fn confirm_keys(cx: &mut TestAppContext, staged: &Staged, extra: Value, keys: &str) -> Rc<RefCell<Calls>> {
    use gpui::{KeyUpEvent, Keystroke, VisualTestContext};
    std::fs::write(staged.0.join("main.js"), "import Real from './mods/confirm/main.js'; export default class Scenario extends Real {}").unwrap();
    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(
        Policy::new()
            .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
            .with_host_module(module(with_props(extra), calls.clone()))
            .unwrap(),
    );
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window = cx.add_window(|window, cx| Behind(runtime.try_load(&staged.0, window, cx).unwrap(), Rc::default()));
    cx.update(|cx| crate::keys::install(vec![], cx));
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.update(|window, _| window.activate_window());
    files_wait(&mut visual, 50);
    for key in keys.split_whitespace() {
        files_keys(&mut visual, key);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.simulate_event(KeyUpEvent { keystroke: Keystroke::parse(key).unwrap() });
        visual.run_until_parked();
    }
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
    calls
}

// What the keys did, in order: "closed", or the command with its arguments.
fn confirm_did(calls: &Rc<RefCell<Calls>>) -> Vec<String> {
    let calls = calls.borrow();
    calls.effects.iter().map(|(name, a)| if name == "run" { format!("{} {}", a[0].as_str().unwrap(), a[1]) } else { assert_eq!((name.as_str(), &a[0]), ("closeOverlay", &json!("o1"))); "closed".into() }).collect()
}

fn confirm_two(remember: bool, primary: bool) -> Value {
    json!({"title": "Close?", "detail": "1 terminal is open.", "remember": remember, "buttons": [
        {"label": "Close them", "primary": primary, "command": {"name": "app.quit", "args": {"terminals": "close"}}},
        {"label": "Keep them", "command": {"name": "app.quit", "args": {"terminals": "keep"}}}
    ]})
}

#[gpui::test]
fn confirm_tab_goes_round_the_box_and_every_button_both_ways(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (close, keep) = (r#"app.quit {"terminals":"close"}"#, r#"app.quit {"terminals":"keep"}"#);
    for remember in [false, true] {
        // What each stop does; the box only ticks.
        let mut stops: Vec<Vec<&str>> = vec![vec!["closed"], vec!["closed", close], vec!["closed", keep]];
        if remember { stops.insert(0, vec![]); }
        for press in ["space", "enter"] {
            for tabs in 1..=2 * stops.len() + 1 {
                for (key, at) in [("tab", (tabs - 1) % stops.len()), ("shift-tab", (stops.len() - tabs % stops.len()) % stops.len())] {
                    let keys = format!("{} {press}", vec![key; tabs].join(" "));
                    assert_eq!(confirm_did(&confirm_keys(cx, &staged, confirm_two(remember, true), &keys)), stops[at], "box {remember}: {keys}");
                }
            }
        }
        let back = "tab tab tab shift-tab shift-tab enter";
        assert_eq!(confirm_did(&confirm_keys(cx, &staged, confirm_two(remember, true), back)), stops[0], "box {remember}: {back}");
    }
}

#[gpui::test]
fn confirm_enter_esc_and_space_with_nothing_focused(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let own = json!({});
    let none = json!({"buttons": []});
    let cases: [(Value, &str, &[&str]); 11] = [
        (own.clone(), "enter", &["closed", r#"space.rename {"id":"s1"}"#]),
        (own.clone(), "escape", &["closed"]),
        (own.clone(), "tab tab enter", &["closed", r#"space.rename {"id":"s1"}"#]),
        (own, "space", &[]),
        (confirm_two(true, true), "enter", &["closed", r#"app.quit {"terminals":"close"}"#]),
        (confirm_two(true, true), "space", &[]),
        (confirm_two(true, false), "enter", &[]),
        (confirm_two(true, false), "escape", &["closed"]),
        (confirm_two(false, false), "tab tab enter", &["closed", r#"app.quit {"terminals":"close"}"#]),
        (none.clone(), "enter", &[]),
        (none, "tab tab enter", &["closed"]),
    ];
    for (extra, keys, want) in cases {
        assert_eq!(confirm_did(&confirm_keys(cx, &staged, extra.clone(), keys)), want, "{keys}: {extra}");
    }
}

#[gpui::test]
fn confirm_a_ticked_box_goes_with_a_choice_made_by_key_and_never_with_a_cancel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (close, keep) = (r#"app.quit {"terminals":"close","remember":true}"#, r#"app.quit {"terminals":"keep","remember":true}"#);
    let cases: [(&str, &[&str]); 8] = [
        ("tab space tab tab enter", &["closed", close]),
        ("tab enter tab tab tab space", &["closed", keep]),
        ("shift-tab shift-tab shift-tab shift-tab space shift-tab enter", &["closed", keep]),
        // Ticked and unticked again.
        ("tab space space tab tab enter", &["closed", r#"app.quit {"terminals":"close"}"#]),
        ("tab space enter tab tab enter", &["closed", r#"app.quit {"terminals":"close"}"#]),
        ("tab space escape", &["closed"]),
        ("tab space tab space", &["closed"]),
        ("tab space tab enter", &["closed"]),
    ];
    for (keys, want) in cases {
        assert_eq!(confirm_did(&confirm_keys(cx, &staged, confirm_two(true, true), keys)), want, "{keys}");
    }
}

#[gpui::test]
fn prompt_cancel_only_closes_and_save_runs_the_command_with_the_text_as_its_name(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("mods/prompt", &["pm-cancel"]).run(cx, &staged, values_with(props()));
    assert_eq!(p.closes(), 1);
    assert!(p.runs().is_empty(), "{:?}", p.runs());
    let long = "\u{1f980} ".repeat(60) + "the end";
    for value in ["Name", "", long.as_str()] {
        let p = Click::new("mods/prompt", &["pm-save"]).run(cx, &staged, with_props(json!({"value": value})));
        assert_eq!(p.names(), ["closeOverlay", "run"], "{value:?}");
        // An empty name is allowed: the space goes back to being called after its folder.
        assert_eq!(p.runs(), [("space.rename".to_owned(), json!({"id":"s1","name":value}))], "{value:?}");
    }
}

#[gpui::test]
fn help_esc_closes_the_keybinds(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("mods/help", &["help-esc"]).run(cx, &staged, values_with(props()));
    assert_eq!(p.closes(), 1);
    assert!(p.runs().is_empty());
}

// ---------------------------------------------------------------- picker

#[gpui::test]
fn picker_rows_go_to_their_tab_or_make_new_work_on_the_right_machine(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "A tab with a very long name that keeps going well past the edge of the picker";
    let mut values = values_with(props());
    values.get_mut("spaces").unwrap()[0]["tabs"][0]["name"] = json!(long);
    let mut calls = Calls::default();
    calls.replies.insert(
        "machine ls".into(),
        json!({"code":0,"stdout":"{\"machines\":[{\"name\":\"remote\",\"state\":\"connected\"},{\"name\":\"gone\",\"state\":\"offline\"}]}","stderr":""}),
    );
    for (id, want) in [
        ("pk-tab1", Some(("tab.select", json!({"id":"tab1"})))),
        ("pk-tab2", Some(("tab.select", json!({"id":"tab2"})))),
        ("pk-new", Some(("tab.new", Value::Null))),
        ("pk-space-here", Some(("space.new", json!({"machine":""})))),
        ("pk-space-remote", Some(("space.new", json!({"machine":"remote"})))),
        ("picker-esc", None),
    ] {
        let calls = Calls { replies: calls.replies.clone(), ..Calls::default() };
        let p = Click::new("mods/picker", &[id]).run_with(cx, &staged, values.clone(), calls, |m, _| m);
        assert_eq!(p.runs(), want.into_iter().map(|(c, a)| (c.to_owned(), a)).collect::<Vec<_>>(), "{id}");
        assert_eq!(p.closes(), 1, "{id}");
        assert!(!p.trees[0].contains("pk-space-gone"), "an offline machine offers no new space");
        assert!(holder(&p.trees[0], long).contains(".truncate"), "{id}: {}", p.trees[0]);
    }
}

// ---------------------------------------------------------------- machine-add

fn ssh_values(platform: &str) -> BTreeMap<String, Value> {
    let mut values = values_with(props());
    values.get_mut("window").unwrap()["platform"] = json!(platform);
    values
}

fn ssh_config(text: &str) -> Calls {
    let mut calls = Calls::default();
    calls.files.insert("/fixture/.ssh/config".into(), text.into());
    calls.replies.insert("sh -c uname".into(), json!({"code":0,"stdout":"Darwin\n/Users/me/.local/bin/h0x-core\n","stderr":""}));
    calls.replies.insert("open x-apple.systempreferences".into(), json!({"code":0,"stdout":"","stderr":""}));
    calls
}

const OK: &str = r#"{"code":0,"stdout":"{}","stderr":""}"#;

#[gpui::test]
fn machine_add_button_adds_the_host_once_and_the_mac_card_opens_its_privacy_setting(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, double) in [("ma-add-box", false), ("ma-row-box", false), ("ma-add-box", true), ("ma-row-box", true)] {
        let ids = [id, "ma-mac-box"];
        let ok: Value = serde_json::from_str(OK).unwrap();
        let p = Click { double, ..Click::new("mods/machine-add", &ids) }.run_with(
            cx,
            &staged,
            ssh_values("linux"),
            ssh_config("Host box\n  HostName 10.0.0.5\n  User me\n"),
            machine_core(vec![ok]),
        );
        assert_eq!(adds(&p.calls), ["box"], "{id} double={double}: one add");
        assert!(p.trees[1].contains("text \"Added\"") && p.trees[1].contains("box is a Mac: allow its folders once"), "{id}: {}", p.trees[1]);
        // Each click on "Open the setting" opens it (on the Mac, where its h0x-core runs).
        let execs = p.calls.borrow().execs.clone();
        let open = vec!["open".to_owned(), "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles".to_owned()];
        assert_eq!(execs.iter().filter(|e| e[0] == "open").cloned().collect::<Vec<_>>(), vec![open; if double { 2 } else { 1 }], "{id} double={double}");
        assert!(p.last().contains("It's open on the Mac's screen."), "{}", p.last());
        assert_eq!(p.closes(), 0, "{id}: adding keeps the dialog open");
    }
}

#[gpui::test]
fn machine_add_that_fails_shows_why_and_its_add_button_tries_again(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let refused = json!({"code":1,"stdout":"{\"error\":{\"kind\":\"unreachable\",\"message\":\"ssh: connect to host 10.0.0.5 port 22: Connection refused\"}}","stderr":""});
    let ok: Value = serde_json::from_str(OK).unwrap();
    let p = Click::new("mods/machine-add", &["ma-add-box", "ma-add-box"]).run_with(
        cx,
        &staged,
        ssh_values("linux"),
        ssh_config("Host box\n  HostName 10.0.0.5\n"),
        machine_core(vec![refused, ok]),
    );
    assert_eq!(adds(&p.calls), ["box", "box"]);
    assert!(p.trees[1].contains("Connection refused") && p.trees[1].contains("\"ma-add-box\""), "{}", p.trees[1]);
    assert!(!p.trees[1].contains("\"ma-copy-box\""), "nothing to run by hand: {}", p.trees[1]);
    assert!(p.trees[2].contains("text \"Added\"") && !p.trees[2].contains("Connection refused"), "{}", p.trees[2]);
}

#[gpui::test]
fn machine_add_typed_adds_what_was_typed_and_nothing_when_empty(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for typed in ["", "   "] {
        let setup = format!("this.typed = {typed:?};");
        let p = Click { setup: &setup, ..Click::new("mods/machine-add", &["ma-add-typed"]) }.run_with(cx, &staged, ssh_values("linux"), ssh_config(""), machine_core(vec![]));
        assert!(adds(&p.calls).is_empty(), "{typed:?}");
        assert!(holder(&p.trees[0], "Add").contains(".opacity"), "{typed:?}: dimmed: {}", p.trees[0]);
    }
    let host_key = json!({"code":1,"stdout":"{\"error\":{\"kind\":\"host_key\",\"message\":\"unknown host key\"}}","stderr":""});
    for (platform, typed, quoted) in [("linux", "me@10.0.0.9", "me@10.0.0.9"), ("windows", "me@my box", "'me@my box'"), ("linux", "o'neil@box", "'o'\\''neil@box'")] {
        let setup = format!("this.typed = {typed:?};");
        let p = Click { setup: &setup, ..Click::new("mods/machine-add", &["ma-add-typed"]) }.run_with(
            cx,
            &staged,
            ssh_values(platform),
            ssh_config(""),
            machine_core(vec![host_key.clone()]),
        );
        assert_eq!(adds(&p.calls), [typed], "{platform}");
        // As the description writes the message: quoted, so a backslash shows doubled.
        let command = format!("{:?}", format!("h0x-core machine add {quoted}"));
        assert!(p.last().contains(&command[1..command.len() - 1]), "{platform}: {command}: {}", p.last());
        assert!(p.last().contains(&format!("\"ma-copy-{typed}\"")), "{platform}: {}", p.last());
    }
}

#[gpui::test]
fn machine_add_esc_closes_the_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let p = Click::new("mods/machine-add", &["ma-esc"]).run_with(cx, &staged, ssh_values("linux"), ssh_config("Host box\n"), machine_core(vec![]));
    assert_eq!(p.closes(), 1);
    assert!(adds(&p.calls).is_empty());
}

#[gpui::test]
fn machine_add_long_host_alias_stays_on_one_line_and_keeps_its_add_button(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let alias = "eu-west-1-production-database-replica-primary-0001.internal.example.com";
    let ok: Value = serde_json::from_str(OK).unwrap();
    let id = format!("ma-add-{alias}");
    let ids = [id.as_str()];
    let p = Click::new("mods/machine-add", &ids).run_with(
        cx,
        &staged,
        ssh_values("linux"),
        ssh_config(&format!("Host {alias}\n  HostName 10.0.0.7\n")),
        machine_core(vec![ok]),
    );
    assert_eq!(adds(&p.calls), [alias]);
    // The alias is the row's label: a long one must shrink (one line, cut at the end), not push Add out of the row.
    let label = holder(&p.trees[0], alias);
    assert!(label.contains(".truncate") && !label.contains(".flex_none"), "{label}");
}

// ---------------------------------------------------------------- toast

#[gpui::test]
fn toast_click_runs_its_action_and_each_action_button_runs_only_its_own(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Open the pull request for this branch in the browser and review it";
    let toast = json!({"title":"Finished","body":"Build done","action":{"name":"tab.select","args":{"id":"tab1"}},
        "actions":[{"label":"Help","name":"app.help"},{"label":long,"name":"tab.new","args":{"space":"s1"}},{"label":"Dismiss"},{"name":"app.help"}]});
    for (id, want, stops) in [
        ("toast", vec![("tab.select", json!({"id":"tab1"}))], false),
        ("toast-action-0", vec![("app.help", json!({}))], true),
        ("toast-action-1", vec![("tab.new", json!({"space":"s1"}))], true),
        ("toast-action-2", vec![], true),
    ] {
        let p = Click::new("mods/toast", &[id]).run(cx, &staged, with_props(toast.clone()));
        assert_eq!(p.runs(), want.into_iter().map(|(c, a)| (c.to_owned(), a)).collect::<Vec<_>>(), "{id}");
        assert_eq!(p.closes(), 1, "{id}");
        assert_eq!(p.log()[0]["stopped"], stops, "{id}: an action button must not also run the toast's own action");
        assert!(holder(&p.trees[0], long).contains("\"toast-action-1\"") && holder(&p.trees[0], long).contains(".flex_none"), "{id}: {}", p.trees[0]);
        assert!(!p.trees[0].contains("\"toast-action-3\""), "an action with no label draws no button");
    }
    let p = Click::new("mods/toast", &["toast"]).run(cx, &staged, with_props(json!({"title":"Plain", "action": null})));
    assert!(p.runs().is_empty(), "no action: only closes");
    assert_eq!(p.closes(), 1);
}

// ---------------------------------------------------------------- peek

#[gpui::test]
fn peek_close_closes_without_moving_the_terminal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for terminal in ["t1", "remote/t9", "gone"] {
        let p = Click::new("mods/peek", &["close"]).run(cx, &staged, with_props(json!({"terminal": terminal})));
        assert_eq!(p.closes(), 1, "{terminal}");
        assert!(p.runs().is_empty(), "{terminal}: {:?}", p.runs());
    }
}

// ---------------------------------------------------------------- context menus

// `run` as the app has it: a command the app knows must get valid arguments; any other name (`sessions.pin`) is
// for the mod that listens for it.
fn mod_run(m: HostModule, calls: &Rc<RefCell<Calls>>) -> HostModule {
    let calls = calls.clone();
    m.function("run", move |a| {
        let args = a.get(1).map(from_host).unwrap_or(Value::Null);
        if let Some(command) = crate::commands::find(a.string(0)?) {
            crate::commands::validate_args(command, &args).unwrap();
        }
        calls.borrow_mut().effects.push(("run".into(), (0..2).filter_map(|i| a.get(i).map(from_host)).collect()));
        Ok(HostValue::Null)
    })
}

fn menu_ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("mi-{i}")).collect()
}

// Presses every item of the menu `props` opens, in order, and checks each one closes the menu, then runs `want`.
fn press_menu(cx: &mut TestAppContext, staged: &Staged, label: &str, values: BTreeMap<String, Value>, replies: &[(&str, Value)], want: &[(&str, Value)]) -> Pressed {
    let ids = menu_ids(want.len());
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut calls = Calls::default();
    calls.replies.extend(replies.iter().map(|(k, v)| (k.to_string(), v.clone())));
    let p = Click { note: "this.git", ..Click::new("mods/menu", &ids) }.run_with(cx, staged, values, calls, mod_run);
    let done = p.done();
    let want: Vec<(String, Value)> = want.iter().map(|(c, a)| (c.to_string(), a.clone())).collect();
    assert_eq!(done, want, "{label}");
    assert_eq!(p.closes(), want.len(), "{label}");
    let names = p.names();
    let order: Vec<&str> = names.iter().map(String::as_str).filter(|n| ["closeOverlay", "run", "openOverlay"].contains(n)).collect();
    assert!(order.chunks(2).all(|c| c[0] == "closeOverlay"), "{label}: each item closes the menu first: {order:?}");
    assert!(!p.trees[0].contains(&format!("\"mi-{}\"", want.len())), "{label}: more items than expected: {}", p.trees[0]);
    p
}

#[gpui::test]
fn default_menu_items_each_run_their_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    press_menu(cx, &staged, "logo", with_props(json!({"tab":"global","target":{}})), &[], &[
        ("space.new", json!({})),
        ("app.help", json!({})),
        ("app.theme", json!({"name":"graphite"})),
        ("app.theme", json!({"name":"ink"})),
        ("app.theme", json!({"name":"moss"})),
        ("app.theme", json!({"name":"atom-one-dark"})),
    ]);
}

#[gpui::test]
fn tab_menu_items_each_run_their_command_on_that_tab(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    press_menu(cx, &staged, "tab", with_props(json!({"tab":"tab","target":{"id":"tab2","space":"s2"}})), &[], &[
        ("tab.rename", json!({"id":"tab2"})),
        ("tab.new", json!({"space":"s2"})),
        ("tab.close", json!({"id":"tab2"})),
    ]);
}

#[gpui::test]
fn pane_menu_split_zoom_right_click_and_close_run_on_that_pane(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let pane = json!({"tab":"pane","target":{"pane":"p1","terminal":"t1"}});
    let items = |to: &str| {
        vec![
            ("terminal.copy_screen", json!({})),
            ("terminal.paste", json!({})),
            ("pane.split", json!({"direction":"right","pane":"p1"})),
            ("pane.split", json!({"direction":"down","pane":"p1"})),
            ("pane.zoom", json!({"pane":"p1"})),
            ("terminal.right_click", json!({"terminal":"t1","to":to})),
            ("terminal.resume", json!({"terminal":"t1","on":false})),
            ("openOverlay", json!({"mod":"session","kind":"dialog","width":460,"height":500,"props":{"terminal":"t1"}})),
            ("pane.close", json!({"pane":"p1"})),
        ]
    };
    let p = press_menu(cx, &staged, "pane", with_props(pane.clone()), &[], &items("program"));
    assert!(p.trees[0].contains("Send right-clicks to pane"), "{}", p.trees[0]);
    let mut values = with_props(pane);
    values.get_mut("terminals").unwrap()[0]["labels"] = json!({"h0x.right-click":"program"});
    let p = press_menu(cx, &staged, "right-clicks go to the program", values, &[], &items("menu"));
    assert!(p.trees[0].contains("Use Hyper-0x right-click menu"), "{}", p.trees[0]);
}

#[gpui::test]
fn pane_menu_of_a_kept_helper_sends_it_back_to_its_parent_with_a_long_name_on_one_line(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The longest agent name Settings takes (40 characters).
    let parent = "Claude Code reviewing the payments servi";
    let mut values = with_props(json!({"tab":"pane","target":{"pane":"block-1","terminal":"t3"}}));
    let terminals = values.get_mut("terminals").unwrap();
    terminals[0]["name"] = json!(parent);
    let helper = json!({"address":"t3","name":"helper","title":"helper","argv":["pi"],"parent":"t1","labels":{},"state":"running","status":"working","report":{"app":"pi"},"program":terminals[0]["program"].clone(),"cwd":"/fixture/project"});
    terminals.as_array_mut().unwrap().push(helper);
    let p = press_menu(cx, &staged, "kept helper", values, &[], &[
        ("terminal.copy_screen", json!({})),
        ("terminal.paste", json!({})),
        ("terminal.right_click", json!({"terminal":"t3","to":"program"})),
        ("terminal.resume", json!({"terminal":"t3","on":false})),
        ("openOverlay", json!({"mod":"session","kind":"dialog","width":460,"height":500,"props":{"terminal":"t3"}})),
        ("terminal.park", json!({"terminal":"t3"})),
    ]);
    // Outside a tab there is no pane to split, zoom or close.
    assert!(!p.trees[0].contains("Split right") && !p.trees[0].contains("Close pane"), "{}", p.trees[0]);
    let label = format!("Send back to {parent}");
    assert!(holder(&p.trees[0], &label).contains(".truncate"), "a long parent name stays on one line beside its key: {}", p.trees[0]);
}

#[gpui::test]
fn the_menu_of_an_agents_row_renames_it_and_starts_a_session_from_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for terminal in ["t1", "remote/t5"] {
        press_menu(cx, &staged, terminal, with_props(json!({"tab":"agent","target":{"terminal":terminal}})), &[], &[
            ("terminal.rename", json!({"terminal":terminal})),
            ("openOverlay", json!({"mod":"session","kind":"dialog","width":460,"height":500,"props":{"terminal":terminal}})),
        ]);
    }
}

#[gpui::test]
fn space_menu_offers_worktree_items_only_in_a_repo_and_each_item_does_its_own_thing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let dialog = |space: &str, action: &str| {
        let (width, height) = if action == "open" { (560, 480) } else { (440, 260) };
        ("openOverlay", json!({"mod":"worktree","kind":"dialog","width":width,"height":height,"props":{"space":space,"action":action}}))
    };
    let top = |folder: &str| ("git rev-parse --show-toplevel", json!({"code":0,"stdout":format!("{folder}\n"),"stderr":""}));
    let common = |dir: &str| ("git rev-parse --path-format=absolute --git-common-dir", json!({"code":0,"stdout":format!("{dir}\n"),"stderr":""}));
    // Not a repo (the fixture's git answers 128): rename and close only.
    let p = press_menu(cx, &staged, "no repo", with_props(json!({"tab":"space","target":{"id":"s1"}})), &[], &[("space.rename", json!({"id":"s1"})), ("space.close", json!({"id":"s1"}))]);
    assert_eq!(p.log()[0]["note"], Value::Null);
    // The repo's own checkout: new and open.
    let p = press_menu(cx, &staged, "main checkout", with_props(json!({"tab":"space","target":{"id":"s1"}})), &[top("/fixture/project"), common("/fixture/project/.git")], &[
        ("space.rename", json!({"id":"s1"})),
        dialog("s1", "new"),
        dialog("s1", "open"),
        ("space.close", json!({"id":"s1"})),
    ]);
    assert_eq!(p.log()[0]["note"], "main");
    // A linked worktree on the remote machine: merge and remove too.
    let p = press_menu(cx, &staged, "linked worktree on a remote machine", with_props(json!({"tab":"space","target":{"id":"s2"}})), &[top("/remote/project"), common("/remote/main/.git")], &[
        ("space.rename", json!({"id":"s2"})),
        dialog("s2", "new"),
        dialog("s2", "open"),
        dialog("s2", "merge"),
        dialog("s2", "remove"),
        ("space.close", json!({"id":"s2"})),
    ]);
    assert_eq!(p.log()[0]["note"], "linked");
}

#[gpui::test]
fn session_menu_items_each_run_their_session_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    press_menu(cx, &staged, "local, unpinned", with_props(json!({"tab":"session","target":{"pinned":false,"local":true}})), &[], &[
        ("sessions.resume", json!({})),
        ("sessions.resume-tab", json!({})),
        ("sessions.pin", json!({})),
        ("sessions.rename", json!({})),
        ("sessions.copy", json!({})),
        ("sessions.reveal", json!({})),
        ("sessions.delete", json!({})),
    ]);
    // On another machine nothing to show in a file manager; a pinned one unpins.
    press_menu(cx, &staged, "remote, pinned", with_props(json!({"tab":"session","target":{"pinned":true,"local":false}})), &[], &[
        ("sessions.resume", json!({})),
        ("sessions.resume-tab", json!({})),
        ("sessions.unpin", json!({})),
        ("sessions.rename", json!({})),
        ("sessions.copy", json!({})),
        ("sessions.delete", json!({})),
    ]);
}

// ---------------------------------------------------------------- new menu

fn new_menu_values(active: bool, long: &str) -> BTreeMap<String, Value> {
    let mut values = values_with(props());
    if !active {
        for space in values.get_mut("spaces").unwrap().as_array_mut().unwrap() {
            space["active"] = json!(false);
        }
    }
    let mut agents = agents_fixture();
    agents[2]["name"] = json!(long);
    values.insert("knownAgentsList".into(), agents);
    values
}

#[gpui::test]
fn new_menu_rows_start_a_terminal_an_agent_a_space_or_a_worktree_in_the_shown_space(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let worktree = |action: &str, width: u32, height: u32| {
        ("openOverlay", json!({"mod":"worktree","kind":"dialog","width":width,"height":height,"props":{"space":"s1","folder":"/fixture/project","action":action}}))
    };
    for (id, want) in [
        ("terminal", ("tab.new", json!({"space":"s1"}))),
        ("claude", ("tab.new", json!({"name":"Claude Code","space":"s1","argv":["claude"]}))),
        ("aider", ("tab.new", json!({"name":"Aider","space":"s1","argv":["aider","--model","gpt 5"]}))),
        ("pi", ("tab.new", json!({"name":"Pi","space":"s1","argv":["pi"]}))),
        ("space", ("space.new", Value::Null)),
        ("worktree", worktree("new", 460, 280)),
        ("worktree-open", worktree("open", 560, 480)),
    ] {
        let p = Click::new("mods/new-menu", &[id]).run(cx, &staged, new_menu_values(true, "Aider"));
        assert_eq!(p.done(), [(want.0.to_owned(), want.1)], "{id}");
        assert_eq!(p.closes(), 1, "{id}");
        assert_eq!(p.names().first().map(String::as_str), Some("closeOverlay"), "{id}: closes the menu first");
    }
}

#[gpui::test]
fn new_menu_rows_that_cannot_start_do_nothing_when_pressed(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Codex is not installed; with no space shown there is nowhere to make a worktree.
    for (active, id) in [(true, "codex"), (false, "worktree"), (false, "worktree-open")] {
        let p = Click::new("mods/new-menu", &[id]).run(cx, &staged, new_menu_values(active, "Aider"));
        assert_eq!(p.closes(), 0, "{id}");
        assert!(p.runs().is_empty() && p.effects("openOverlay").is_empty(), "{id}: {:?}", p.names());
    }
}

#[gpui::test]
fn new_menu_agent_with_the_longest_name_stays_on_one_line_beside_its_key(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The longest agent name Settings takes (40 characters), in a 250 px menu.
    let long = "Aider on the big model with every flag on";
    let long = &long[..40];
    let p = Click::new("mods/new-menu", &["aider"]).run(cx, &staged, new_menu_values(true, long));
    assert_eq!(p.runs(), [("tab.new".to_owned(), json!({"name":long,"space":"s1","argv":["aider","--model","gpt 5"]}))]);
    assert!(holder(&p.trees[0], long).contains(".truncate"), "{}", p.trees[0]);
}

#[gpui::test]
fn welcome_says_when_an_answer_or_the_appearance_is_not_saved(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    const FILE: &str = "/fixture/app/settings.json";
    for (id, text, refusal, told) in [
        ("w-seg-Dark", "{}", None, false),
        ("w-found-github", "{}", None, false),
        ("w-seg-Dark", "{}", Some("writeTextFile"), true),
        ("w-found-github", "{}", Some("writeTextFile"), true),
        ("w-seg-Dark", "{}", Some("readTextFile"), true),
        // Damaged, cut short, empty of settings.
        ("w-seg-Dark", "{not json", None, true),
        ("w-seg-Dark", "{\"zoom\": 1.", None, true),
        ("w-seg-Dark", "[]", None, true),
    ] {
        let mut calls = Calls::default();
        calls.files.insert(FILE.into(), text.into());
        if let Some(name) = refusal { calls.refusals.insert(format!("{name} {FILE}"), vec![Some("access denied".into())]); }
        let ids = [id];
        let setup = if id.starts_with("w-seg") { "this.page = 1;" } else { "this.page = 4;" };
        let p = Click { setup, ..Click::new("frame/welcome", &ids) }.run_with(cx, &staged, values_with(props()), calls, |m, _| m);
        assert!(!p.trees[0].contains("settings.json"), "{}", p.trees[0]);
        assert_eq!(p.last().contains("settings.json"), told, "{id} {text:?} {refusal:?}: {}", p.last());
        assert_eq!(p.calls.borrow().writes.len(), usize::from(!told), "{id} {text:?} {refusal:?}");
    }
}

#[gpui::test]
fn machine_add_says_when_the_computers_cannot_be_listed_and_keeps_the_ones_it_knew(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = |names: &[&str]| json!({"code":0, "stdout":json!({"machines":names.iter().map(|n| json!({"name":n, "target":n})).collect::<Vec<_>>()}).to_string(), "stderr":""});
    let fails = json!({"code":1, "stdout":"", "stderr":json!({"error":{"kind":"unavailable", "message":"the list is locked"}}).to_string()});
    // Each `machine ls` gets the next answer, the last one again and again.
    let run = |cx: &mut TestAppContext, answers: Vec<Value>, ids: &[&str]| {
        Click::new("mods/machine-add", ids).run_with(cx, &staged, ssh_values("linux"), ssh_config("Host box\n  HostName 10.0.0.5\nHost other\n  HostName 10.0.0.6\n"), move |m, calls| {
            let (calls, answers) = (calls.clone(), RefCell::new(answers));
            m.async_function("core", move |a| {
                let args: Vec<String> = serde_json::from_value(a.get(0).map(from_host).unwrap_or(Value::Null)).unwrap();
                calls.borrow_mut().cores.push(args.clone());
                let mut answers = answers.borrow_mut();
                let reply = if args[1] == "add" { json!({"code":0, "stdout":"{}", "stderr":""}) } else if answers.len() > 1 { answers.remove(0) } else { answers[0].clone() };
                Ok(std::future::ready(Ok(to_host(&reply))))
            })
        })
    };
    let added = |tree: &str| tree.matches("text \"Added\"").count();
    let empty = run(cx, vec![list(&[])], &[]);
    let texts = |tree: &str| tree.lines().map(|l| l.trim_start().to_owned()).filter(|l| l.starts_with("text ")).collect::<Vec<_>>();
    assert_eq!(texts(run(cx, vec![list(&[])], &[]).last()), texts(empty.last()));
    assert_eq!(added(run(cx, vec![list(&["box"])], &[]).last()), 1);

    let p = run(cx, vec![list(&["box"]), fails.clone()], &["ma-add-other"]);
    assert_eq!(adds(&p.calls), ["other"]);
    assert_eq!(added(&p.trees[0]), 1, "{}", p.trees[0]);
    assert!(added(p.last()) >= 1, "box was not taken away: {}", p.last());

    let p = run(cx, vec![fails], &[]);
    assert!(p.last().contains("the list is locked"), "{}", p.last());
    for unreadable in ["not json", "null", ""] {
        let p = run(cx, vec![json!({"code":0, "stdout":unreadable, "stderr":""})], &[]);
        assert_ne!(texts(p.last()), texts(empty.last()), "{unreadable:?} is not an empty list");
    }
}
