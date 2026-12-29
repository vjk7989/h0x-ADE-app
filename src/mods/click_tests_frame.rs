//! Click tests: welcome, whatsnew, feedback, consent, account, palette, dialogs, context menus, Rust setup, signin, update pill, overlay.
//!
//! Each test loads the shipped mod, finds the control by its element id in a drawn frame (the handler GPUI would
//! run: its left mouse-down, then its click) and presses it, then checks what the press did: the host calls and
//! their arguments, the overlay closing, the command run. A control that is not in the frame fails the test.
use super::render_tests::{Calls, Empty, Staged, account_value, advance, agents_fixture, describe_with_values, files_keys, files_wait, fixture, module, props, updates, written};
use super::{from_host, to_host};
use crate::pixel_line::measure::{across, one_piece};
use gpui::TestAppContext;
use gpui_shell::{Capabilities, HostError, HostModule, HostValue, ShellRuntime, plugin::DescriptionSession, policy::Policy};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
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
    std::fs::write(&script, text + "\nexport { violet, laySquare, layTrail, pruneTrail, CELL, LIFE, TICK, MOST };\n").unwrap();
    std::fs::write(
        staged.0.join("main.js"),
        "import { View, div } from 'gpui-kit';\nimport { violet, laySquare, layTrail, pruneTrail, CELL, LIFE, TICK, MOST } from './frame/welcome/main.js';\n\
         const bad = [], check = (ok, what) => { if (!ok) bad.push(what); };\nconst fresh = () => ({ cells: new Map(), from: null });\n"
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

// A drawing on a fresh trail: lines with the pointer gone in between, each as corners, followed in moves of about so many px.
type Drawing = (Vec<Vec<(f64, f64)>>, f64);

// What the welcome's `layTrail` leaves of each drawing: its squares as (column, row, age), the first point laid 10 ms before
// the rest. A square of the path is 0 or 10 ms old, a stray one 250 or more. The script only lays them, one drawing per
// timer tick: the engine stops any call after 0.5 s, loading included, and an unoptimized build is slow.
fn welcome_squares(cx: &mut TestAppContext, drawings: &[Drawing]) -> Vec<Vec<(i32, i32, i32)>> {
    let staged = Staged::new();
    let script = staged.0.join("frame/welcome/main.js");
    let text = std::fs::read_to_string(&script).unwrap();
    std::fs::write(&script, text + "\nexport { layTrail, CELL };\n").unwrap();
    std::fs::write(
        staged.0.join("main.js"),
        r#"
import { View, div } from 'gpui-kit';
import { layTrail, CELL } from './frame/welcome/main.js';
import { drawing, laid } from 'fixture';
export default class extends View {
  init(_props, cx) {
    cx.timer.every(50, () => {
      const next = drawing();
      if (!next) return;
      const [lines, move] = next, trail = { cells: new Map(), from: null };
      let now = 1000;
      for (const line of lines) {
        trail.from = null;
        let [ax, ay] = line[0];
        layTrail(trail, ax, ay, now);
        now = 1010;
        for (const [bx, by] of line.slice(1)) {
          const steps = Math.max(1, Math.round(Math.hypot(bx - ax, by - ay) / move));
          for (let i = 1; i <= steps; i++) layTrail(trail, ax + ((bx - ax) * i) / steps, ay + ((by - ay) * i) / steps, now);
          [ax, ay] = [bx, by];
        }
      }
      laid([...trail.cells.values()].map((c) => `${c.x / CELL},${c.y / CELL},${1010 - c.t}`).join(" "));
    });
  }
  render() { return div(); }
}
"#,
    )
    .unwrap();
    let left = RefCell::new(drawings.iter().map(|d| to_host(&json!(d))).collect::<std::collections::VecDeque<_>>());
    let squares = Rc::new(RefCell::new(Vec::new()));
    let kept = squares.clone();
    let policy = Policy::new()
        .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
        .with_host_module(module(values_with(props()), Rc::default()))
        .unwrap()
        .with_host_module(HostModule::new("fixture").function("drawing", move |_| Ok(left.borrow_mut().pop_front().unwrap_or(HostValue::Null))).function("laid", move |a| {
            // A square off the grid is no whole number and fails here.
            let numbers = |square: &str| square.split(',').map(|n| n.parse::<i32>().unwrap_or_else(|e| panic!("{square}: {e}"))).collect::<Vec<_>>();
            let all = a.string(0)?.split_whitespace().map(numbers).map(|n| (n[0], n[1], n[2])).collect::<Vec<_>>();
            kept.borrow_mut().push(all);
            Ok(HostValue::Null)
        }))
        .unwrap();
    let window = cx.add_window(|_, _| Empty);
    let session = window
        .update(cx, |_, window, cx| DescriptionSession::load(ShellRuntime::new_isolated().unwrap(), staged.0.clone(), policy, window, cx))
        .unwrap()
        .unwrap();
    advance(cx, 50 * (drawings.len() as u64 + 2));
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    drop(session);
    let squares = squares.take();
    assert_eq!(squares.len(), drawings.len(), "every drawing was laid");
    squares
}

// The squares of the path among `squares`.
fn on_path(squares: &[(i32, i32, i32)]) -> HashSet<(i32, i32)> {
    squares.iter().filter(|s| s.2 <= 10).map(|s| (s.0, s.1)).collect()
}

#[gpui::test]
fn welcome_pixel_line_has_no_gaps_keeps_its_caps_and_ends_within_700_ms(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let cell = |(x, y): (f64, f64)| ((x / 4.0).floor() as i32, (y / 4.0).floor() as i32);
    // One fast move each.
    let mut moves = Vec::new();
    for (x, y) in [(300.5, 300.25), (0.0, 0.0), (-37.0, -90.5)] {
        for (dx, dy) in [
            (400.0, 0.0), (-400.0, 0.0), (0.0, 400.0), (0.0, -400.0), (300.0, 300.0), (-300.0, -300.0), (300.0, -300.0), (-300.0, 300.0),
            (400.0, 37.0), (-41.0, 400.0), (-333.0, -100.0), (3.0, -1.0),
        ] {
            moves.push(((x, y), (x + dx, y + dy)));
        }
    }
    let jumps = [(600.0, 0.0), (5000.0, 5000.0), (-1e6, 3.0), (1e9, -1e9)];
    let drawings: Vec<Drawing> = moves.iter().copied().chain(jumps.map(|to| ((0.0, 0.0), to))).map(|(from, to)| (vec![vec![from, to]], f64::MAX)).collect();
    let squares = welcome_squares(cx, &drawings);
    for ((from, to), squares) in moves.iter().zip(&squares) {
        let (path, what) = (on_path(squares), format!("{from:?} to {to:?}"));
        assert!(path.contains(&cell(*from)) && path.contains(&cell(*to)), "{what}: from end to end");
        assert!(one_piece(&path), "{what}: in one piece");
        let across = |axis: fn(&(i32, i32, i32)) -> i32| squares.iter().map(axis).collect::<HashSet<_>>().len();
        assert!(from.1 != to.1 || across(|s| s.1) <= 2, "{what}: over 8 px high");
        assert!(from.0 != to.0 || across(|s| s.0) <= 2, "{what}: over 8 px wide");
    }
    // However far the jump, at most 150 are alive: the end of the path, whole.
    for (to, squares) in jumps.iter().zip(&squares[moves.len()..]) {
        let end: HashSet<(i32, i32)> = squares.iter().filter(|s| s.2 == 0).map(|s| (s.0, s.1)).collect();
        assert!(squares.len() <= 150, "{to:?}: {} alive", squares.len());
        assert!(end.len() > 75 && end.contains(&cell(*to)) && one_piece(&end), "{to:?}: the end of the path is whole");
    }

    let tree = welcome_checks(
        cx,
        r###"
// The same point twice is one place, as new; a square never gets older than it was.
{
  const trail = fresh();
  layTrail(trail, 9, 9, 1000);
  const size = trail.cells.size;
  layTrail(trail, 9, 9, 1100);
  check(trail.cells.size === size && trail.cells.get("2,2").t === 1100, "the same point twice");
  laySquare(trail.cells, 2, 2, 500);
  check(trail.cells.get("2,2").t === 1100, "an older stray made it older");
}
// Leaving, or 200 ms of silence, breaks the path; 199 ms does not.
for (const [wait, left, joined] of [[10, true, false], [200, false, false], [199, false, true]]) {
  const trail = fresh();
  layTrail(trail, 0, 0, 1000);
  if (left) trail.from = null;
  layTrail(trail, 200, 0, 1000 + wait);
  check(trail.cells.has("25,0") === joined && trail.cells.has("50,0"), `after ${wait} ms, left ${left}`);
}
// Positions that are no numbers lay nothing, and the line goes on after them.
for (const [x, y] of [[NaN, 5], [5, NaN], [NaN, NaN]]) {
  const trail = fresh();
  layTrail(trail, 0, 0, 1000);
  const size = trail.cells.size;
  layTrail(trail, x, y, 1010);
  check(trail.cells.size === size, `${x},${y}: laid something`);
  layTrail(trail, 100, 100, 1020);
  layTrail(trail, 140, 100, 1030);
  check([...trail.cells.values()].filter((c) => c.t === 1030).length === 10, `${x},${y}: the line stopped`);
}
// Gone at LIFE, and the tick after it still comes by 700 ms.
{
  const trail = fresh();
  layTrail(trail, 0, 0, 1000);
  pruneTrail(trail, 1000 + LIFE - 1);
  check(trail.cells.has("0,0"), "dropped early");
  pruneTrail(trail, 1000 + LIFE);
  check(trail.cells.size === 0, "still there");
  check(LIFE + TICK <= 700, `${LIFE + TICK} ms`);
}
// The clock set back: squares laid "later" than now are gone, and the next one starts afresh.
{
  const trail = fresh();
  layTrail(trail, 0, 0, 100000);
  layTrail(trail, 200, 0, 100010);
  pruneTrail(trail, 100009);
  check(!trail.cells.has("50,0") && trail.cells.has("0,0"), "only those from later go");
  layTrail(trail, 400, 0, 5000);
  check(trail.cells.has("100,0") && trail.cells.size <= 2 && [...trail.cells.values()].every((c) => c.t <= 5000), `${trail.cells.size} after the clock went back`);
}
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

#[gpui::test]
fn welcome_pixel_line_is_one_piece_and_two_squares_across_at_every_angle_and_turn(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    // The measuring sees what it must: a step with its corner square and a stray under it (the old line), and a gap.
    let (sin, cos) = 15_f64.to_radians().sin_cos();
    let step = [(0, 0), (1, 0), (2, 0), (3, 1), (4, 1), (5, 1)];
    assert!(across(&step, cos, sin) <= 8.5 && one_piece(&step.into()));
    assert!(across(&[&step[..], &[(3, 0), (3, 2)]].concat(), cos, sin) > 12.0);
    assert!(!one_piece(&[(0, 0), (1, 1), (3, 1)].into()));

    // A straight path at every angle: at most 8 px and the slant of a square across, faint squares included.
    let (mut angles, mut drawings) = (Vec::new(), Vec::<Drawing>::new());
    for (x, y) in [(300.5, 300.25), (-37.0, -90.5)] {
        for angle in (0..360).step_by(5) {
            let (uy, ux) = f64::from(angle).to_radians().sin_cos();
            for step in [1.0, 3.0, 7.0, 200.0] {
                let long = step * (48.0_f64 / step).ceil();
                angles.push((format!("{angle} degrees from {x},{y} by {step} px"), ux, uy));
                drawings.push((vec![vec![(x, y), (x + ux * long, y + uy * long)]], step));
            }
        }
    }
    // Turning back, zigzags and circles.
    let circle = |r: f64| (0..145).map(|i| (f64::from(i) * std::f64::consts::PI / 36.0).sin_cos()).map(|(y, x)| (r * x, r * y)).collect::<Vec<_>>();
    let mut turns = Vec::new();
    for (name, corners) in [
        ("back", vec![(0.0, 0.0), (120.0, 0.0), (0.0, 0.0)]),
        ("slanted back", vec![(0.0, 0.0), (110.0, 70.0), (0.0, 0.0)]),
        ("zigzag", vec![(0.0, 0.0), (20.0, 30.0), (40.0, 0.0), (60.0, 30.0), (80.0, 0.0), (100.0, 30.0)]),
        ("sharp zigzag", vec![(0.0, 0.0), (60.0, 8.0), (0.0, 16.0), (60.0, 24.0), (0.0, 32.0)]),
        ("6 px circle", circle(6.0)),
        ("10 px circle", circle(10.0)),
    ] {
        for (right, down) in [(0.0, 0.0), (2.0, 2.0), (3.0, 1.5)] {
            for step in [1.0, 2.0] {
                turns.push(format!("{name} from {right},{down} by {step} px"));
                drawings.push((vec![corners.iter().map(|(x, y)| (x + right, y + down)).collect()], step));
            }
        }
    }
    // Flat lines, across and down: a long one; a lower one; that one and then one just above, whose strays would fall on it.
    for flip in [false, true] {
        let line = |to: f64, side: f64| [(2.0, side), (to, side)].map(|(a, b)| if flip { (b, a) } else { (a, b) }).to_vec();
        drawings.extend([vec![line(398.0, 2.0)], vec![line(198.0, 6.0)], vec![line(198.0, 6.0), line(198.0, 2.0)]].map(|lines| (lines, 2.0)));
    }
    // A stroke, and after leaving another that starts at its corner.
    drawings.push((vec![vec![(2.0, 2.0), (6.0, 2.0)], vec![(6.0, 6.0)]], 1.0));

    let all = welcome_squares(cx, &drawings);
    for ((what, ux, uy), squares) in angles.iter().zip(&all) {
        let wide = across(&squares.iter().map(|s| (s.0, s.1)).collect::<Vec<_>>(), *ux, *uy);
        assert!(wide <= 8.5, "{what}: {wide:.2} px across");
        assert!(one_piece(&on_path(squares)), "{what}: a gap");
    }
    let all = &all[angles.len()..];
    for (what, squares) in turns.iter().zip(all) {
        assert!(one_piece(&on_path(squares)) && squares.len() <= 150, "{what}: {squares:?}");
    }
    let all = &all[turns.len()..];
    for (flip, lines) in [false, true].into_iter().zip(all.chunks(3)) {
        let stray: Vec<i32> = lines[0].iter().filter(|s| s.2 > 10).map(|s| if flip { s.0 } else { s.1 }).collect();
        assert!(!stray.is_empty() && stray.iter().all(|side| *side == 1), "strays, flip {flip}: {stray:?}");
        assert_eq!(on_path(&lines[0]).len(), 100, "flip {flip}");
        let lower = on_path(&lines[1]);
        assert!(lower.len() == 50 && on_path(&lines[2]).is_superset(&lower), "flip {flip}: a stray on a path square");
    }
    assert_eq!(on_path(&all[6]), HashSet::from([(0, 0), (1, 0), (1, 1)]), "the old corner stays");
}

// A counter stops an endless loop, so a wrong script fails here instead of hanging the run.
#[gpui::test]
fn welcome_pixel_line_does_not_hang_on_an_endless_or_enormous_jump(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let tree = welcome_checks(
        cx,
        r#"
for (const [x, y] of [[Infinity, 5], [5, -Infinity], [Infinity, Infinity], [-Infinity, Infinity], [1e300, 1e300], [Infinity, NaN]]) {
  let laid = 0;
  const cells = new Map(), set = cells.set.bind(cells);
  cells.set = (key, c) => { if (++laid > 10000) throw new Error("endless"); return set(key, c); };
  const trail = { cells, from: null };
  try {
    layTrail(trail, 0, 0, 1000);
    layTrail(trail, x, y, 1010);
    layTrail(trail, 100, 100, 1020);
    check(cells.size <= MOST, `${x},${y}: ${cells.size} alive`);
  } catch (e) { check(false, `${x},${y}: ${e.message}`); }
}
"#,
    );
    assert!(tree.contains("FAILED  END"), "{tree}");
}

// The welcome in a real window: `Date.now` is the test's (`t.now`, each call counted in `t.asked`) and a timer keeps its state in `t.state`.
const LIVE_WELCOME: &str = r#"
import Real from './frame/welcome/main.js';
import { setShared, shared } from 'h0x';
let asked = 0;
Date.now = () => { setShared('t.asked', ++asked); return shared('t.now'); };
export default class Scenario extends Real {
  init(props, cx) {
    super.init(props, cx);
    cx.timer.every(10, () => setShared('t.state', { page: this.page, cells: this.trail.cells.size, ticking: this.ticker !== null }));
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
fn welcome_clicks_keys_scrolling_and_dragging_work_while_the_line_is_alive_and_its_timer_ends(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton, VisualTestContext, point, px};
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(staged.0.join("main.js"), LIVE_WELCOME).unwrap();
    let values = values_with(props());
    let settings = values["settings"].clone();
    let calls = Rc::new(RefCell::new(Calls::default()));
    let put = |key: &str, value: Value| {
        calls.borrow_mut().shared.insert(key.into(), value);
    };
    put("t.now", json!(1_000_000));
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
    // A fast move through the header: 100 px are 25 squares and the first.
    let sweep = |visual: &mut VisualTestContext, y: f32| {
        for x in [100., 200.] {
            visual.simulate_mouse_move(point(px(x), px(y)), None, Modifiers::default());
        }
    };
    assert_eq!(state(visual), json!({"page": 1, "cells": 0, "ticking": false}), "a still pointer starts nothing");
    sweep(visual, 24.);
    let alive = state(visual);
    assert!(alive["cells"].as_u64().unwrap() >= 25 && alive["ticking"] == true, "{alive}");

    // A press on the header reaches the window behind, one on the page does not.
    draw(visual);
    for (y, want) in [(24., 1), (300., 1)] {
        visual.simulate_mouse_down(point(px(200.), px(y)), MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(point(px(200.), px(y)), MouseButton::Left, Modifiers::default());
        assert_eq!(*presses.borrow(), want, "pressed at {y}");
    }

    // The page scrolls, and stays where it was when the squares change. The security points have a violet edge.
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
    sweep(visual, 200.);
    files_wait(visual, 50);
    assert!((edge(visual) - scrolled).abs() < 1., "the page jumped to {}", edge(visual));

    // Next, with a repaint and fewer squares between the press and the release.
    let next = point(px(630.), px(573.));
    visual.simulate_mouse_move(next, None, Modifiers::default());
    draw(visual);
    visual.simulate_mouse_down(next, MouseButton::Left, Modifiers::default());
    put("t.now", json!(1_000_500));
    files_wait(visual, 50);
    draw(visual);
    visual.simulate_mouse_up(next, MouseButton::Left, Modifiers::default());
    let now = state(visual);
    assert!(now["page"] == 2 && now["cells"].as_u64().unwrap() > 0, "{now}");
    for (keys, page) in [("left", 1), ("enter", 2), ("right", 3), ("left", 2)] {
        sweep(visual, 24.);
        files_keys(visual, keys);
        let now = state(visual);
        assert!(now["page"] == page && now["ticking"] == true, "{keys}: {now}");
    }

    // The timer ends by itself once the last squares are old, and also when the clock is set back.
    let none = json!({"page": 2, "cells": 0, "ticking": false});
    for now in [1_002_000, 500_000] {
        sweep(visual, 24.);
        assert_eq!(state(visual)["ticking"], true);
        put("t.now", json!(now));
        files_wait(visual, 50);
        assert_eq!(state(visual), none, "at {now}");
    }

    // Reduced motion, switched on: the living squares go at once, no new ones come, and the timer ends.
    sweep(visual, 24.);
    assert_eq!(state(visual)["ticking"], true);
    let mut reduced = settings.clone();
    reduced["reduce_motion"] = json!(true);
    put("fixture.settings", reduced);
    // One tick repaints, which drops the squares; the next finds none and ends the timer.
    for _ in 0..2 {
        files_wait(visual, 50);
        draw(visual);
    }
    assert_eq!(state(visual), none, "the living squares are gone");
    sweep(visual, 24.);
    assert_eq!(state(visual), none, "reduced motion lays nothing and starts no timer");
    // Off again: a new path, not one from where the pointer was (one square, perhaps one beside it).
    put("fixture.settings", settings);
    visual.simulate_mouse_move(point(px(600.), px(24.)), None, Modifiers::default());
    let again = state(visual);
    assert!((1..=2).contains(&again["cells"].as_u64().unwrap()), "{again}");

    // Escape still closes; then the window goes with squares alive, and no timer of the line is left.
    sweep(visual, 24.);
    files_keys(visual, "escape");
    assert_eq!(calls.borrow().shared["frame.welcomed"], json!("skipped"));
    assert!(calls.borrow().effects.iter().any(|(name, args)| name == "closeOverlay" && args[0] == "o1"), "{:?}", calls.borrow().effects);
    let still = state(visual);
    assert!(still["ticking"] == true && still["cells"].as_u64().unwrap() > 0, "{still}");
    visual.update(|window, _| window.remove_window());
    visual.run_until_parked();
    let asked = calls.borrow().shared["t.asked"].clone();
    for _ in 0..20 {
        files_wait(visual, 50);
    }
    assert_eq!(calls.borrow().shared["t.asked"], asked, "the line's timer ran after the window closed");
    assert!(calls.borrow().unexpected.is_empty(), "{:?}", calls.borrow().unexpected);
}

#[gpui::test]
fn welcome_draws_no_squares_at_all_with_reduced_motion_even_ones_laid_before(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Laid an hour "later" than now, as after the clock was set back: still no stronger than 1.
    let setup = "this.trail.cells.set('1,1', { x: 4, y: 4, t: Date.now() + 3600000 });";
    for (reduced, squares) in [(false, 1), (true, 0)] {
        let mut values = values_with(props());
        values.get_mut("settings").unwrap()["reduce_motion"] = json!(reduced);
        let tree = describe_with_values(cx, &staged, "frame/welcome", values, Some(setup)).unwrap();
        let drawn: Vec<&str> = tree.lines().filter(|l| l.contains(".size[Number(4.0)]")).collect();
        assert_eq!(drawn.len(), squares, "reduced motion {reduced}: {tree}");
        assert!(drawn.iter().all(|l| l.contains(".opacity[Number(1.0)]")), "{drawn:?}");
    }
}

#[gpui::test]
fn settings_tell_scripts_about_reduced_motion_and_keep_everything_else(cx: &mut TestAppContext) {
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
    assert!(want.as_object().unwrap().len() > 10 && want.get("reduce_motion").is_none(), "{want}");
    for reduced in [false, true, false] {
        cx.update(|app| app.set_reduce_motion(reduced));
        notes.borrow_mut().clear();
        window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
        let mut got = notes.borrow().last().cloned().expect("the script asked");
        assert_eq!(got.as_object_mut().unwrap().remove("reduce_motion"), Some(json!(reduced)));
        assert_eq!(got, want, "everything else as before");
    }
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
