//! The inbox: which agents wait for you, in what order, what a row says and never says, and going to one.
//! Also the status bar's "need you", which opens it.
use super::render_tests::{Calls, MINUTE, Staged, describe_pressing, describe_with_values, files_keys, fixture, module, now_ms, props, updates};
use gpui::{InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, TestAppContext, VisualTestContext, anchored, div, point, px, size};
use gpui_shell::{Capabilities, ShellRoot, ShellRuntime, policy::Policy};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};

const NOBODY: &str = "Nobody is waiting for you";
const HOUR: u64 = 60 * MINUTE;

/// A live terminal that waits, named after its address; `rest` replaces or adds fields.
fn waiting(address: &str, rest: Value) -> Value {
    let mut record = json!({"address":address, "name":format!("n-{address}"), "state":"live", "status":"blocked", "labels":{}, "parent":null});
    record.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
    record
}

fn values(terminals: Vec<Value>) -> BTreeMap<String, Value> {
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert("terminals".into(), json!(terminals));
    values
}

fn inbox(cx: &mut TestAppContext, staged: &Staged, values: BTreeMap<String, Value>) -> String {
    describe_with_values(cx, staged, "mods/inbox", values, None).unwrap()
}

/// Asserts the texts under the header, in order: every text of every row and line.
fn assert_texts(tree: &str, want: &[&str]) {
    let got: Vec<&str> = tree.lines().filter_map(|l| l.trim_start().strip_prefix("text ")).collect();
    let want: Vec<String> = ["Needs you", "Esc"].iter().chain(want).map(|t| format!("{t:?}")).collect();
    assert_eq!(got, want, "{tree}");
}

/// A `describe_pressing` setup that clicks the element `id` once.
fn click(id: &str) -> String {
    r#"const view = this, draw = view.render.bind(view); let patched = false, hit = false;
view.render = (...args) => {
  const root = draw(...args);
  if (!patched) {
    patched = true;
    const proto = Object.getPrototypeOf(root), { id, on_click } = proto;
    proto.id = function (name) { this.__clickId = name; return id.call(this, name); };
    proto.on_click = function (f) {
      if (this.__clickId === WANT && !hit) { hit = true; view.press = f; }
      return on_click.call(this, f);
    };
  }
  return root;
};"#
        .replace("WANT", &json!(id).to_string())
}

/// The host calls so far as [name, arguments]; forgets them.
fn take(calls: &Rc<RefCell<Calls>>) -> Vec<Value> {
    std::mem::take(&mut calls.borrow_mut().effects).into_iter().map(|(name, args)| json!([name, args])).collect()
}

fn closes() -> Value {
    json!(["closeOverlay", ["o1"]])
}

fn goes_to(address: &str) -> [Value; 2] {
    [closes(), json!(["run", ["agent.focus", {"terminal":address}]])]
}

#[gpui::test]
fn inbox_lists_only_live_awake_agents_that_wait_and_says_why(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let kind = |kind: Value| json!({"report":{"kind":kind}});
    let cases = [
        (kind(json!("permission")), Some("permission")),
        (kind(json!("question")), Some("question")),
        (kind(json!("auth")), Some("sign-in")),
        (kind(json!("other")), Some("needs you")),
        (kind(json!("")), Some("needs you")),
        (kind(Value::Null), Some("needs you")),
        (kind(json!(7)), Some("needs you")),
        (kind(json!("__proto__")), Some("needs you")),
        (kind(json!("constructor")), Some("needs you")),
        (json!({"report":{}}), Some("needs you")),
        (json!({"report":null}), Some("needs you")),
        (json!({}), Some("needs you")),
        (json!({"asleep":false}), Some("needs you")),
        (json!({"status":"error"}), Some("error")),
        (json!({"status":"error", "report":{"kind":"other"}}), Some("error")),
        (json!({"status":"working", "report":{"kind":"permission"}}), None),
        (json!({"status":"idle"}), None),
        (json!({"status":null}), None),
        (json!({"asleep":true}), None),
        (json!({"asleep":true, "status":"error"}), None),
        (json!({"state":"finished"}), None),
    ];
    // Without a time the rows are in the order of their addresses: this one.
    let (mut terminals, mut want) = (Vec::new(), Vec::new());
    for (i, (rest, reason)) in cases.into_iter().enumerate() {
        terminals.push(waiting(&format!("t{i:02}"), rest));
        if let Some(reason) = reason {
            want.extend([format!("n-t{i:02}"), reason.to_owned(), "This computer".to_owned()]);
        }
    }
    let tree = inbox(cx, &staged, values(terminals));
    assert_texts(&tree, &want.iter().map(String::as_str).collect::<Vec<_>>());
}

#[gpui::test]
fn inbox_puts_the_longest_wait_first_and_those_without_a_time_last_by_address(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let ago = |ms: u64| json!({"status_ms":now - ms});
    // As they must be listed; half a minute on the near side of a boundary leaves room for a slow run.
    let rows = [
        ("t1", ago(24 * HOUR), Some("1d")),
        ("t2", ago(24 * HOUR - MINUTE / 2), Some("23h")),
        ("cloud/t3", ago(HOUR), Some("1h")),
        ("t3", ago(HOUR), Some("1h")),
        ("t4", ago(HOUR - MINUTE / 2), Some("59m")),
        ("t5", ago(MINUTE), Some("1m")),
        ("t6", ago(MINUTE / 2), Some("<1m")),
        ("a-future", json!({"status_ms":now + HOUR}), Some("<1m")),
        ("cloud/t7", json!({"status_ms":null}), None),
        ("t10", json!({}), None),
        ("t8", json!({"status_ms":"5"}), None),
        ("t9", json!({"status_ms":null}), None),
    ];
    let mut want = Vec::new();
    for (address, _, time) in &rows {
        want.extend([format!("n-{address}"), "needs you".into()]);
        want.extend(time.map(str::to_owned));
        want.push(if address.starts_with("cloud/") { "cloud" } else { "This computer" }.into());
    }
    let listed = rows.iter().rev().map(|(address, rest, _)| waiting(address, rest.clone())).collect();
    let tree = inbox(cx, &staged, values(listed));
    assert_texts(&tree, &want.iter().map(String::as_str).collect::<Vec<_>>());
}

#[gpui::test]
fn inbox_says_where_each_agent_is_a_sub_agent_where_its_nearest_shown_ancestor_is(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let under = |parent: &str| json!({"parent":parent});
    let rows = [
        ("cloud/t1", json!({}), "cloud · C:\\Users\\Jane Doe\\app / Fix"),
        ("cloud/t2", under("cloud/t1"), "cloud · C:\\Users\\Jane Doe\\app / Fix"),
        ("t1", json!({}), "This computer · Local / Build"),
        ("t2", under("t1"), "This computer · Local / Build"),
        ("t3", under("t2"), "This computer · Local / Build"),
        // Its parent is shown elsewhere than its grandparent.
        ("t4", under("t8"), "This computer · Local / Tests"),
        ("t5", under("t5"), "This computer"),
        ("t6", under("t7"), "This computer"),
        ("t7", under("t6"), "This computer"),
        ("t91", under("gone"), "This computer"),
        ("t92", under(""), "This computer"),
        ("t93", json!({}), "This computer"),
    ];
    let mut terminals: Vec<Value> = rows.iter().map(|(address, rest, _)| waiting(address, rest.clone())).collect();
    // An ancestor need not wait itself.
    terminals.push(waiting("t8", json!({"parent":"t1", "status":"working"})));
    let mut values = values(terminals);
    values.insert("spaces".into(), json!([
        {"id":"s1", "name":"Local", "machine":null, "active":true, "tabs":[{"id":"tab1", "name":"Build"}, {"id":"tab2", "name":"Tests"}]},
        {"id":"s2", "name":"C:\\Users\\Jane Doe\\app", "machine":"cloud", "active":false, "tabs":[{"id":"tab3", "name":"Fix"}]},
        {"id":"s3", "name":"Empty", "machine":null, "active":false, "tabs":[]},
    ]));
    values.insert("panes".into(), json!([
        {"pane":"p0", "terminal":null, "mod":"todo", "tab":"tab2"},
        {"pane":"p1", "terminal":"t1", "tab":"tab1"},
        {"pane":"p2", "terminal":"cloud/t1", "tab":"tab3"},
        {"pane":"p3", "terminal":"t8", "tab":"tab2"},
        {"pane":"p4", "terminal":"t93", "tab":"closed"},
    ]));
    let want: Vec<String> = rows.iter().flat_map(|(address, _, place)| [format!("n-{address}"), "needs you".into(), place.to_string()]).collect();
    let tree = inbox(cx, &staged, values);
    assert_texts(&tree, &want.iter().map(String::as_str).collect::<Vec<_>>());
}

#[gpui::test]
fn inbox_shows_hidden_characters_of_names_as_their_code(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "x".repeat(500);
    let rows = [
        (json!({"name":"日本語の端末"}), "日本語の端末"),
        (json!({"name":"a\u{202e}b"}), "a\\u{202e}b"),
        (json!({"name":"\u{200b}"}), "\\u{200b}"),
        (json!({"name":"a\n\u{1b}[31m\tb"}), "a\\u{a}\\u{1b}[31m\\u{9}b"),
        (json!({"name":"a b\u{3000}c\u{a0}d"}), "a b\\u{3000}c\\u{a0}d"),
        (json!({"name":"C:\\tools\\claude"}), "C:\\tools\\claude"),
        (json!({"name":long}), long.as_str()),
        (json!({"labels":{"h0x.name":"mine\u{2066}"}}), "mine\\u{2066}"),
        (json!({"name":"", "program":{"name":"Claude Code"}}), "Claude Code"),
        (json!({"name":null, "labels":null, "program":null}), "agent"),
    ];
    let mut terminals: Vec<Value> = rows.iter().enumerate().map(|(i, (rest, _))| waiting(&format!("t{i}"), rest.clone())).collect();
    terminals.push(waiting("vm\u{202e}x/t1", json!({"name":"far"})));
    let mut values = values(terminals);
    values.insert("spaces".into(), json!([{"id":"s1", "name":"家\u{202e}", "tabs":[{"id":"tab1", "name":"b\u{feff}"}]}]));
    values.insert("panes".into(), json!([{"pane":"p1", "terminal":"vm\u{202e}x/t1", "tab":"tab1"}]));
    values.insert("machines".into(), json!([{"name":"vm\u{202e}y", "layout":"unavailable"}]));
    let mut want: Vec<&str> = rows.iter().flat_map(|(_, name)| [*name, "needs you", "This computer"]).collect();
    want.extend(["far", "needs you", "vm\\u{202e}x · 家\\u{202e} / b\\u{feff}", "vm\\u{202e}y: not available now, some agents may be missing"]);
    let tree = inbox(cx, &staged, values);
    assert_texts(&tree, &want);
}

#[gpui::test]
fn inbox_never_shows_an_agents_message_title_or_command_line(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    const SECRET: &str = "sk-live-9f3cSECRET";
    let told = |status: &str, rest: Value| {
        let mut record = json!({
            "status":status, "title":SECRET, "argv":["claude", "--token", SECRET], "foreground":{"name":"claude", "argv":["claude", SECRET]},
            "last_report":{"turn":1, "text":SECRET}, "report":{"app":"claude", "msg":SECRET, "title":SECRET, "kind":"question"},
        });
        record.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        record
    };
    let terminals = vec![
        waiting("t1", told("blocked", json!({}))),
        waiting("t2", told("error", json!({"parent":"t1"}))),
        // Nothing to call it by, and a reason that is none: neither is filled from what it said.
        waiting("t3", told("blocked", json!({"name":null, "program":null, "report":{"kind":SECRET, "msg":SECRET, "title":SECRET}}))),
    ];
    let mut values = values(terminals);
    values.insert("spaces".into(), json!([{"id":"s1", "name":"Local", "tabs":[{"id":"tab1", "name":"Build"}]}]));
    values.insert("panes".into(), json!([{"pane":"p1", "terminal":"t1", "tab":"tab1", "title":SECRET}]));
    let tree = inbox(cx, &staged, values);
    assert!(!tree.contains(SECRET), "{tree}");
    let place = "This computer · Local / Build";
    assert_texts(&tree, &["n-t1", "question", place, "n-t2", "question", place, "agent", "needs you", "This computer"]);
}

#[gpui::test]
fn inbox_names_the_machines_it_cannot_list_with_and_without_rows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let machines = json!([{"name":null, "layout":"loading"}, {"name":"cloud", "layout":"unavailable"}, {"name":"vps", "layout":"ready"}, {"name":"lab", "layout":"loading"}]);
    let away = json!([{"name":null, "layout":"unavailable"}]);
    let (here, lab) = ("This computer: connecting…", "lab: connecting…");
    let cloud = "cloud: not available now, some agents may be missing";
    for (machines, terminals, want) in [
        (json!([]), vec![], vec![NOBODY]),
        (json!([{"name":null, "layout":"ready"}]), vec![], vec![NOBODY]),
        (machines.clone(), vec![], vec![NOBODY, here, cloud, lab]),
        (away, vec![], vec![NOBODY, "This computer: not available now, some agents may be missing"]),
        (machines, vec![waiting("vps/t1", json!({}))], vec!["n-vps/t1", "needs you", "vps", here, cloud, lab]),
    ] {
        let mut values = values(terminals);
        values.insert("machines".into(), machines);
        let tree = inbox(cx, &staged, values);
        assert_texts(&tree, &want);
    }
}

#[gpui::test]
fn inbox_has_a_row_for_every_one_of_two_hundred(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for n in [0, 1, 100, 200] {
        let tree = inbox(cx, &staged, values((0..n).map(|i| waiting(&format!("t{i}"), json!({}))).collect()));
        assert_eq!(tree.matches(":id[Str(\"inbox-t").count(), n, "{n} rows");
        assert_eq!(tree.contains(NOBODY), n == 0, "{n} rows");
    }
}

#[gpui::test]
fn inbox_click_goes_to_that_row_and_esc_only_closes(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The same terminal number on two computers: two rows, each its own.
    for (id, want) in [("inbox-t1", goes_to("t1").to_vec()), ("inbox-cloud/t1", goes_to("cloud/t1").to_vec()), ("inbox-esc", vec![closes()])] {
        let terminals = vec![waiting("t1", json!({})), waiting("cloud/t1", json!({}))];
        let (trees, calls) = describe_pressing(cx, &staged, "mods/inbox", values(terminals), None, &click(id), 3);
        assert_eq!(take(&calls), want, "{id}: {}", trees[0]);
    }
}

// The mod with its clock in the test's hands; it notes the time of each render.
const TIMED: &str = "import Real from './mods/inbox/main.js'; import { shared, setShared } from 'h0x'; Date.now = () => shared('clock'); \
    export default class extends Real { render() { setShared('drawn', Date.now()); return super.render(); } }";

/// The inbox as `render_overlays` shows it: a popup 560 wide, 40 below the top, as high as what is in it.
struct Popup(gpui::Entity<ShellRoot>);
impl gpui::Render for Popup {
    fn render(&mut self, window: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let slot = div().size_full().h_auto().min_h_0().flex().flex_col().child(self.0.clone());
        let body = div().id("ov-inbox").w(px(560.)).max_h(viewport.height * 0.85).border_1().overflow_hidden().flex().occlude().child(slot);
        let at = point((viewport.width - px(560.)) / 2., px(40.));
        div().size_full().child(anchored().position(at).snap_to_window_with_margin(px(8.)).child(body))
    }
}

/// The inbox open in a window, taking real keys and clicks.
struct Open {
    visual: VisualTestContext,
    runtime: Rc<ShellRuntime>,
    root: gpui::Entity<ShellRoot>,
    calls: Rc<RefCell<Calls>>,
    now: u64,
}

impl Open {
    fn new(cx: &mut TestAppContext, staged: &Staged, now: u64, terminals: Vec<Value>) -> Self {
        std::fs::write(staged.0.join("main.js"), TIMED).unwrap();
        let calls = Rc::new(RefCell::new(Calls::default()));
        calls.borrow_mut().shared.insert("clock".into(), json!(now));
        gpui_shell::policy::set_default(
            Policy::new()
                .with_capabilities(Capabilities::new().read_roots([staged.0.clone()]))
                .with_host_module(module(values(terminals), calls.clone()))
                .unwrap(),
        );
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|window, cx| {
            let root = runtime.try_load(&staged.0, window, cx).unwrap();
            root.update(cx, |root, cx| root.set_fit_content(true, cx));
            Popup(root)
        });
        let root = window.update(cx, |popup, _, _| popup.0.clone()).unwrap();
        let mut visual = VisualTestContext::from_window(*window, cx);
        visual.update(|window, _| window.activate_window());
        visual.simulate_resize(size(px(1000.), px(700.)));
        let mut open = Self { visual, runtime, root, calls, now };
        open.draw();
        open
    }

    /// One frame; a scroll asked for in the one before happens now.
    fn draw(&mut self) {
        self.visual.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx)
        });
        self.visual.run_until_parked();
    }

    /// The app has new facts: `name` answers `value`, and the inbox is told, as the window does it.
    fn set(&mut self, name: &str, value: Value) {
        self.calls.borrow_mut().shared.insert(format!("fixture.{name}"), value);
        let (runtime, root) = (self.runtime.clone(), self.root.clone());
        self.visual.update(|_, cx| runtime.refresh(&root, cx)).unwrap();
        self.draw();
    }

    fn after(&mut self, ms: u64) {
        self.now += ms;
        self.calls.borrow_mut().shared.insert("clock".into(), json!(self.now));
        self.visual.executor().advance_clock(std::time::Duration::from_millis(ms));
        self.visual.run_until_parked();
        self.draw();
    }

    #[track_caller]
    fn press(&mut self, keys: &str, want: &[Value]) {
        files_keys(&mut self.visual, keys);
        self.visual.run_until_parked();
        assert_eq!(take(&self.calls), want, "{keys}");
    }

    /// The mark has just moved by itself to `address`: Enter does nothing for half a second, then goes there.
    #[track_caller]
    fn moved_to(&mut self, address: &str) {
        self.press("enter enter", &[]);
        self.after(499);
        self.press("enter", &[]);
        self.after(2);
        self.press("enter", &goes_to(address));
    }

    fn drawn(&self) -> Value {
        self.calls.borrow().shared["drawn"].clone()
    }

    /// The marked row's top and bottom, then those of the part of the window its list may paint in.
    #[track_caller]
    fn marked(&mut self) -> [f32; 4] {
        self.draw();
        self.draw();
        let rows: Vec<[f32; 4]> = self.visual.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads().into_iter().filter(|q| (q.corner_radii.top_left.0 / scale - 7.).abs() < 0.1);
            let ends = |b: gpui::Bounds<gpui::ScaledPixels>| [b.origin.y.0 / scale, (b.origin.y.0 + b.size.height.0) / scale];
            quads.map(|q| (ends(q.bounds), ends(q.content_mask.bounds))).map(|([a, b], [c, d])| [a, b, c, d]).collect()
        });
        assert_eq!(rows.len(), 1, "one row is marked and on screen: {rows:?}");
        rows[0]
    }

    /// `marked`, once it is seen whole: its top, and the list's top and bottom.
    #[track_caller]
    fn seen(&mut self) -> [f32; 3] {
        let [top, bottom, from, to] = self.marked();
        assert!((bottom - top - 44.).abs() < 0.6 && top > from - 0.6 && bottom < to + 0.6, "row {top}..{bottom} in a list {from}..{to}");
        [top, from, to]
    }

    #[track_caller]
    fn click(&mut self, y: f32, address: &str) {
        self.visual.simulate_click(point(px(500.), px(y)), gpui::Modifiers::none());
        self.visual.run_until_parked();
        assert_eq!(take(&self.calls), goes_to(address), "a click at {y}");
    }
}

#[gpui::test]
fn inbox_keys_walk_the_rows_around_both_ends_and_enter_goes_to_the_marked_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let since = |address: &str, minutes: u64| waiting(address, json!({"status_ms":now - minutes * MINUTE}));
    let (t1, cloud, t3) = (since("t1", 30), since("cloud/t1", 20), since("t3", 10));
    let mut open = Open::new(cx, &staged, now, vec![t3.clone(), t1.clone(), cloud.clone()]);
    // It opens on the first row, and Enter works at once; the overlay stays here, so each step goes on from the last.
    for (keys, address) in [("enter", "t1"), ("down enter", "cloud/t1"), ("down enter", "t3"), ("down enter", "t1"), ("up enter", "t3"), ("up up enter", "t1"), ("down enter", "cloud/t1")] {
        open.press(keys, &goes_to(address));
    }
    // One that waits longer comes in above: the mark stays with its agent, so Enter still works at once.
    open.set("terminals", json!([t1, cloud, t3, since("t9", 40)]));
    open.press("enter", &goes_to("cloud/t1"));
    open.press("up enter", &goes_to("t1"));
    open.press("x space", &[]);
    // Nobody left: the keys do nothing, however long it stays so, but Esc closes.
    open.set("terminals", json!([]));
    open.press("up down enter", &[]);
    open.after(600);
    open.press("up down enter", &[]);
    open.press("escape", &[closes()]);
    // Then many at once: the first is marked, the last is one step up from it.
    open.set("terminals", (0..200).map(|i| waiting(&format!("t{i:03}"), json!({}))).collect());
    open.moved_to("t000");
    open.press("up enter", &goes_to("t199"));
    open.press("down enter", &goes_to("t000"));
    open.press("escape", &[closes()]);
}

#[gpui::test]
fn inbox_mark_moves_to_the_row_that_took_its_place_and_enter_waits_a_moment(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let since = |address: &str, minutes: u64, rest: Value| {
        let mut record = waiting(address, json!({"status_ms":now - minutes * MINUTE}));
        record.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
        record
    };
    let here = |rest: Value| since("t1", 30, rest);
    let (cloud, t3) = (since("cloud/t1", 20, json!({})), since("t3", 10, json!({})));
    let all = json!([here(json!({})), cloud, t3]);
    let ready = json!([{"name":null, "layout":"ready"}, {"name":"cloud", "layout":"ready"}]);
    let mut open = Open::new(cx, &staged, now, vec![]);
    open.set("machines", ready.clone());
    // Whatever takes the marked agent off the list while it is open, Enter meant for it never goes to the next one.
    for (what, left, next) in [
        ("it works again", json!([here(json!({"status":"working"})), cloud, t3]), "cloud/t1"),
        ("it goes to sleep", json!([here(json!({"asleep":true})), cloud, t3]), "cloud/t1"),
        ("it ends", json!([here(json!({"state":"finished"})), cloud, t3]), "cloud/t1"),
        ("it is gone", json!([cloud, t3]), "cloud/t1"),
        ("it goes with the one after it", json!([t3]), "t3"),
    ] {
        println!("{what}");
        open.set("terminals", json!([]));
        open.set("terminals", all.clone());
        open.moved_to("t1");
        open.set("terminals", left);
        open.moved_to(next);
    }
    // From the middle: its computer disconnects, and takes its agents along.
    open.set("terminals", all.clone());
    open.press("up enter", &goes_to("cloud/t1"));
    open.set("machines", json!([{"name":null, "layout":"ready"}, {"name":"cloud", "layout":"unavailable"}]));
    open.set("terminals", json!([here(json!({})), t3]));
    open.moved_to("t3");
    // The last one goes: the new last one. It comes back: the mark stays where it is.
    open.set("terminals", json!([here(json!({}))]));
    open.moved_to("t1");
    open.set("machines", ready);
    open.set("terminals", all);
    open.press("enter", &goes_to("t1"));
    // An arrow right after a move is the person's own choice: Enter works at once.
    open.set("terminals", json!([cloud, t3]));
    open.press("down enter", &goes_to("t3"));
    open.set("terminals", json!([cloud]));
    open.press("up enter", &goes_to("cloud/t1"));
    // The computer's clock is set back during the wait: it does not last until the clock has caught up.
    open.set("terminals", json!([t3]));
    open.press("enter", &[]);
    open.now -= HOUR;
    open.after(0);
    open.press("enter", &goes_to("t3"));
}

#[gpui::test]
fn inbox_popup_is_high_enough_for_every_row_and_a_click_goes_to_the_last(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for n in [1, 3] {
        let mut open = Open::new(cx, &staged, now_ms(), (0..n).map(|i| waiting(&format!("t{i}"), json!({}))).collect());
        let mut last = open.seen()[0];
        for _ in 1..n {
            open.press("down", &[]);
            let top = open.seen()[0];
            assert!((top - last - 44.).abs() < 0.6, "{n} rows: {last}, then {top}");
            last = top;
        }
        open.click(last + 22., &format!("t{}", n - 1));
    }
}

#[gpui::test]
fn inbox_popup_scrolls_many_rows_and_keeps_the_marked_one_in_view(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // In a low window the list gets less than its most.
    for (height, most) in [(700., 360.), (300., 255.)] {
        let mut open = Open::new(cx, &staged, now_ms(), (0..40).map(|i| waiting(&format!("t{i:02}"), json!({}))).collect());
        open.visual.simulate_resize(size(px(1000.), px(height)));
        let [_, from, to] = open.seen();
        assert!(to - from < most + 0.6, "{height}: {from}..{to}");
        // Down to the last, around to the first, and back up to the last.
        for keys in ["down"; 40].into_iter().chain(["up"]) {
            open.press(keys, &[]);
            open.seen();
        }
        open.press("enter", &goes_to("t39"));
        // The wheel reaches both ends.
        for (wheel, y, address) in [(100_000., from + 22., "t00"), (-100_000., to - 22., "t39")] {
            open.visual.simulate_event(gpui::ScrollWheelEvent {
                position: point(px(500.), px((from + to) / 2.)),
                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(wheel))),
                ..Default::default()
            });
            open.draw();
            open.draw();
            open.click(y, address);
        }
    }
}

#[gpui::test]
fn inbox_waiting_times_go_on_by_themselves_only_while_the_window_is_seen(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let now = now_ms();
    let mut open = Open::new(cx, &staged, now, vec![waiting("t1", json!({"status_ms":now}))]);
    assert_eq!(open.drawn(), json!(now));
    open.after(30_000);
    assert_eq!(open.drawn(), json!(now + 30_000), "drawn again with the new time");
    // `set` draws it once more itself.
    open.set("windowVisible", json!(false));
    open.after(30_000);
    assert_eq!(open.drawn(), json!(now + 30_000), "nobody sees it");
    open.set("windowVisible", json!(true));
    open.after(30_000);
    assert_eq!(open.drawn(), json!(now + 90_000));
}

#[gpui::test]
fn inbox_has_as_many_rows_as_the_status_bar_says_need_you(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let kinds = [
        ("shown", waiting("t1", json!({})), 1),
        ("an error", waiting("t2", json!({"status":"error"})), 1),
        ("a sub-agent without a pane", waiting("t3", json!({"parent":"t1"})), 1),
        ("on another computer", waiting("cloud/t1", json!({})), 1),
        ("a sub-agent there", waiting("cloud/t2", json!({"parent":"cloud/t1", "status":"error"})), 1),
        ("asleep", waiting("t4", json!({"asleep":true})), 0),
        ("finished", waiting("t5", json!({"state":"finished"})), 0),
        ("finished with an error", waiting("t6", json!({"state":"finished", "status":"error"})), 0),
        ("working", waiting("t7", json!({"status":"working"})), 0),
        ("never said a word", waiting("t8", json!({"status":null})), 0),
    ];
    let mut cases = vec![("nobody", vec![], 0), ("all of them", kinds.iter().map(|k| k.1.clone()).collect(), 5)];
    cases.extend(kinds.into_iter().map(|(what, terminal, n)| (what, vec![terminal], n)));
    for (what, terminals, n) in cases {
        let mut values = values(terminals);
        // The shown agents say something else: one that sleeps was waiting, and the rest are not among them.
        values.insert("agents".into(), json!([{"address":"t4", "status":"blocked", "asleep":true}]));
        values.insert("panes".into(), json!([{"pane":"p1", "terminal":"t1", "tab":"tab1"}, {"pane":"p4", "terminal":"t4", "tab":"tab1"}]));
        let bar = describe_with_values(cx, &staged, "mods/workspace-status", values.clone(), None).unwrap();
        let list = inbox(cx, &staged, values);
        let said = bar.lines().find_map(|l| l.trim_start().strip_prefix("text \"· ")?.split_once(" need")?.0.parse::<usize>().ok()).unwrap_or(0);
        let rows = list.lines().filter(|l| l.contains(":id[Str(\"inbox-t") || l.contains(":id[Str(\"inbox-cloud/")).count();
        assert_eq!((said, rows), (n, n), "{what}: {bar}\n{list}");
    }
}

#[gpui::test]
fn inbox_opens_from_the_status_bar_only_while_someone_needs_you(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (statuses, label) in [
        (vec![], None),
        (vec!["working", "idle", "done"], None),
        (vec!["blocked", "working"], Some("· 1 needs you")),
        (vec!["blocked", "blocked"], Some("· 2 need you")),
    ] {
        let values = values(statuses.iter().enumerate().map(|(i, status)| waiting(&format!("t{i}"), json!({"status":status}))).collect());
        let (trees, calls) = describe_pressing(cx, &staged, "mods/workspace-status", values, None, &click("need-you"), 3);
        assert_eq!(trees[0].contains(":id[Str(\"need-you\")]"), label.is_some(), "{statuses:?}: {}", trees[0]);
        let want: Vec<Value> = label.iter().map(|_| json!(["run", ["mod.open", {"name":"inbox"}]])).collect();
        assert_eq!(take(&calls), want, "{statuses:?}");
        if let Some(label) = label {
            assert!(trees[0].contains(&format!("text {label:?}")), "{}", trees[0]);
        }
    }
}

#[gpui::test]
fn inbox_leaves_out_the_agents_of_a_computer_that_is_out_of_reach(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (layout, shown) in [(Some("ready"), true), (None, true), (Some("loading"), false), (Some("unavailable"), false)] {
        let mut values = values(vec![waiting("t1", json!({})), waiting("cloud/t3", json!({}))]);
        let mut machines = vec![json!({"name":null, "layout":"ready"})];
        machines.extend(layout.map(|layout| json!({"name":"cloud", "layout":layout})));
        values.insert("machines".into(), json!(machines));
        let bar = describe_with_values(cx, &staged, "mods/workspace-status", values.clone(), None).unwrap();
        let list = inbox(cx, &staged, values);
        assert!(list.contains(":id[Str(\"inbox-t1\")]"), "{layout:?}: {list}");
        assert_eq!(list.contains(":id[Str(\"inbox-cloud/t3\")]"), shown, "{layout:?}: {list}");
        let count = if shown { "\"· 2 need you\"" } else { "\"· 1 needs you\"" };
        assert!(bar.contains(count), "{layout:?}: {bar}");
    }
}
