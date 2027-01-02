//! Click tests: tabs, spaces, agents panel, terminals, panes, sessions, workspaces, chrome, files, changes, todo, worktree.
//!
//! Each test presses the real handler a control was drawn with: `CLICKER` (run after the mod's init) keeps the
//! handlers every render hands to `on_click`, `on_mouse_down`, `on_mouse_up`, `on_mouse_move` and `on_hover`, by element id, and a
//! 50 ms timer fires the test's steps in order, each once its element is drawn again. A step whose element or
//! handler is never drawn stays "left" in the report the root ends with, so the test fails.
use super::render_tests::{
    Calls, Empty, MINUTE, Staged, TODO_LISTS, TODO_TASKS, TODO_TWO_LISTS, TODO_WORK,
    TODO_WORK_TEXT, advance, closed, core_error, core_ok, files_creates, files_disk, files_module,
    files_values, files_values_in, fixture, git_ok, idle_agent, layout_values, list_then_open,
    listed, module, notes, now_ms, one_tab, panel_layout, props, run_names, runs, saved_tabs,
    session_list, sessions_host, sessions_module, sessions_values, shown_tab_values, slow_core,
    started, stored_items, toasts, todo_element, todo_host, todo_policy, todo_values, updates,
    with_cloud, write_probe, ws_item, ws_on, ws_store,
};
use gpui::TestAppContext;
use gpui_shell::{
    Capabilities, HostModule, HostValue, ShellRuntime, plugin::DescriptionSession, policy::Policy,
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

// Runs inside the wrapper's init, after `const steps = [[id, on], ...];`. `on`: click, down (left press), down2
// (its second click), up (left release), right (right press), move, hover, unhover.
const CLICKER: &str = r#"
const view = this, queue = steps.slice(), done = [], errors = [], drawn = [];
let stops = 0;
const draw = view.render.bind(view);
view.render = (...args) => {
  drawn.length = 0;
  globalThis.__clickDrawn = drawn;
  const root = draw(...args);
  if (!globalThis.__clickPatched) {
    globalThis.__clickPatched = true;
    const proto = Object.getPrototypeOf(root);
    const id = proto.id;
    proto.id = function (name) { this.__clickId = name; return id.call(this, name); };
    const keep = (method, key) => {
      const real = proto[method];
      proto[method] = function (...a) {
        (this.__clickOn ??= {})[key(a)] = a[a.length - 1];
        globalThis.__clickDrawn?.push(this);
        return real.apply(this, a);
      };
    };
    keep("on_click", () => "click");
    keep("on_mouse_down", (a) => "down-" + a[0]);
    keep("on_mouse_up", (a) => "up-" + a[0]);
    keep("on_mouse_move", () => "move");
    keep("on_hover", () => "hover");
  }
  return root.child("clicks done=" + done.join(",") + " left=" + queue.map((s) => s[0] + ":" + s[1]).join(",") + " errors=" + errors.join(" | ") + " stops=" + stops);
};
const KEYS = { click: "click", down: "down-left", down2: "down-left", up: "up-left", right: "down-right", move: "move", hover: "hover", unhover: "hover" };
cx.timer.every(50, (cx) => {
  const step = queue[0];
  if (!step) return;
  const [id, on] = step, key = KEYS[on];
  const el = drawn.slice().reverse().find((e) => e.__clickId === id && e.__clickOn?.[key]);
  if (!el) return;
  queue.shift();
  drawn.length = 0;
  const ecx = Object.create(cx);
  ecx.stop_propagation = () => { stops += 1; try { cx.stop_propagation(); } catch {} };
  try {
    const handler = el.__clickOn[key];
    if (key === "hover") handler(on === "hover", ecx);
    else handler({ click_count: on === "down2" ? 2 : 1, button: on === "right" ? "right" : "left", position: { x: 4, y: 4 }, modifiers: { control: false, alt: false, shift: false, platform: false, function: false } }, ecx);
    done.push(id + ":" + on);
  } catch (e) { errors.push(id + ":" + on + " " + String(e?.message ?? e)); }
  cx.notify();
});
"#;

// A mod loaded with CLICKER pressing `steps`; each render describes it and then moves the clock.
struct Clicking {
    window: gpui::WindowHandle<Empty>,
    session: DescriptionSession,
}

impl Clicking {
    fn new(
        cx: &mut TestAppContext,
        staged: &Staged,
        entry: &str,
        policy: Policy,
        steps: &[(&str, &str)],
    ) -> Self {
        let setup = format!(
            "const steps = {}; {CLICKER}",
            serde_json::to_string(steps).unwrap()
        );
        // As `Staged::wrapper`, for mods with no init of their own too.
        std::fs::write(
            staged.0.join("main.js"),
            format!("import Real from './{entry}/main.js'; export default class Scenario extends Real {{ init(props, cx) {{ if (super.init) super.init(props, cx); {setup} }} }}"),
        )
        .unwrap();
        let root = staged.0.clone();
        let window = cx.add_window(|_, _| Empty);
        let session = window
            .update(cx, |_, window, cx| {
                DescriptionSession::load(
                    ShellRuntime::new_isolated().unwrap(),
                    root,
                    policy,
                    window,
                    cx,
                )
            })
            .unwrap()
            .unwrap();
        cx.run_until_parked();
        Self { window, session }
    }

    // `n` descriptions, each followed by `ms` of clock.
    fn renders(&mut self, cx: &mut TestAppContext, n: usize, ms: u64) -> Vec<String> {
        let mut trees = Vec::new();
        for _ in 0..n {
            let session = &mut self.session;
            trees.push(
                self.window
                    .update(cx, |_, window, cx| session.describe(window, cx))
                    .unwrap()
                    .unwrap(),
            );
            advance(cx, ms);
        }
        trees
    }

    // The last description; the window closes.
    fn finish(mut self, cx: &mut TestAppContext) -> String {
        let session = &mut self.session;
        let tree = self
            .window
            .update(cx, |_, window, cx| session.describe(window, cx))
            .unwrap()
            .unwrap();
        self.window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        tree
    }
}

fn policy(staged: &Staged, host: HostModule) -> Policy {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    Policy::new()
        .with_storage_path(staged.0.join(format!(
            "clicks-{}.json",
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
        .with_capabilities(
            Capabilities::new()
                .storage(true)
                .clipboard_write(true)
                .read_roots([staged.0.clone()]),
        )
        .with_host_module(host)
        .unwrap()
}

// Every description while `steps` are pressed (`ms` apart), the last one after all of them.
fn drive(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    policy: Policy,
    steps: &[(&str, &str)],
    ms: u64,
) -> Vec<String> {
    let mut clicking = Clicking::new(cx, staged, entry, policy, steps);
    let mut trees = clicking.renders(cx, steps.len() * 2 + 2, ms);
    trees.push(clicking.finish(cx));
    trees
}

// `entry` on the shared fixture host (`replies` answer core and exec, `shared` preset), pressed through `steps`.
fn press(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    replies: &[(&str, Value)],
    shared: &[(&str, Value)],
    steps: &[(&str, &str)],
) -> (Vec<String>, Rc<RefCell<Calls>>) {
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .replies
        .extend(replies.iter().map(|(k, v)| (k.to_string(), v.clone())));
    calls
        .borrow_mut()
        .shared
        .extend(shared.iter().map(|(k, v)| (k.to_string(), v.clone())));
    let policy = policy(staged, module(values, calls.clone()));
    let trees = drive(cx, staged, entry, policy, steps, 150);
    assert!(
        calls.borrow().unexpected.is_empty(),
        "{entry}: {:?}",
        calls.borrow().unexpected
    );
    (trees, calls)
}

// The root's click report.
fn report(tree: &str) -> String {
    let line = tree
        .lines()
        .map(str::trim_start)
        .find(|l| l.starts_with("text \"clicks done="))
        .unwrap_or_else(|| panic!("no click report: {tree}"));
    let text = line.trim_start_matches("text ");
    serde_json::from_str::<String>(text).unwrap_or_else(|_| text.to_owned())
}

// Asserts every step was found and pressed without an error; returns how often a handler stopped propagation.
fn pressed(tree: &str, steps: &[(&str, &str)]) -> usize {
    let report = report(tree);
    let done = steps
        .iter()
        .map(|(id, on)| format!("{id}:{on}"))
        .collect::<Vec<_>>()
        .join(",");
    let (head, stops) = report
        .rsplit_once(" stops=")
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(
        head,
        format!("clicks done={done} left= errors="),
        "every control is found and pressed"
    );
    stops.parse().unwrap()
}

// The named host calls as [name, [args]], in order.
fn picked(effects: &[(String, Vec<Value>)], names: &[&str]) -> Vec<Value> {
    effects
        .iter()
        .filter(|(n, _)| names.contains(&n.as_str()))
        .map(|(n, a)| json!([n, a]))
        .collect()
}

// The line of the element holding the text node `text`.
fn holder<'a>(tree: &'a str, text: &str) -> &'a str {
    let lines: Vec<&str> = tree.lines().collect();
    let want = format!("text {text:?}");
    let at = lines
        .iter()
        .position(|l| l.trim_start() == want)
        .unwrap_or_else(|| panic!("no {want}: {tree}"));
    lines[at - 1]
}

fn tab(id: &str, name: &str, active: bool) -> Value {
    json!({"id":id,"index":1,"name":name,"named":true,"active":active,"status":null,"panes":1,"zoomed":false,"settled":false,"settled_at":null,"changed_at":null,"working_since":null})
}

// The shipped layout with its sidebar `px` wide (under 160: the rail).
fn sidebar(values: &mut BTreeMap<String, Value>, px: f64) {
    fn walk(n: &mut Value, px: f64) {
        if n["id"] == "sidebar" {
            n["size"]["px"] = json!(px);
        }
        for c in n
            .get_mut("children")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            walk(c, px);
        }
    }
    walk(values.get_mut("layout").unwrap(), px);
}

// ---- tabs ----

#[gpui::test]
fn tab_bar_buttons_take_their_own_press_and_run_their_command_once(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "windows"] {
        for (id, want) in [
            (
                "tab-new",
                json!(["openOverlay", [{"mod":"new-menu","kind":"popup","width":250,"height":512}]]),
            ),
            (
                "workspaces",
                json!(["openOverlay", [{"mod":"workspaces","kind":"dialog","modal":true,"width":420}]]),
            ),
            ("minimize", json!(["run", ["window.minimize"]])),
            ("maximize", json!(["run", ["window.maximize"]])),
            ("close-window", json!(["run", ["window.close"]])),
        ] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.get_mut("window").unwrap()["platform"] = json!(platform);
            let steps = [(id, "down"), (id, "click")];
            let (trees, calls) = press(cx, &staged, "mods/tabs", values, &[], &[], &steps);
            // The bar drags the window: the press is the button's own.
            assert_eq!(pressed(trees.last().unwrap(), &steps), 1, "{platform}/{id}");
            assert_eq!(
                picked(&calls.borrow().effects, &["run", "openOverlay"]),
                [want],
                "{platform}/{id}"
            );
        }
    }
}

#[gpui::test]
fn tab_bar_tabs_select_move_rename_open_their_menu_and_close_on_press(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("spaces").unwrap()[0]["tabs"] = json!([
        tab("tab1", "One", true),
        tab("tab2", "Two", false),
        tab("tab3", "Three", false)
    ]);
    let steps = [
        ("tab-tab2", "down"),
        ("tab-tab2", "up"), // a click selects
        ("tab-tab3", "down"),
        ("tab-tab1", "up"),    // a drag onto the first moves it there
        ("tab-tab2", "down2"), // a double click renames
        ("tab-tab2", "right"), // a right press opens its menu
        ("close-tab1", "down"),
        ("close-tab1", "click"),
    ];
    let (trees, calls) = press(cx, &staged, "mods/tabs", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    assert_eq!(
        pressed(tree, &steps),
        6,
        "every press on a tab is its own, not the bar's"
    );
    assert_eq!(
        picked(&calls.borrow().effects, &["run", "openOverlay"]),
        [
            json!(["run", ["tab.select", {"id":"tab2"}]]),
            json!(["run", ["tab.move", {"id":"tab3", "index":1}]]),
            json!(["run", ["tab.rename", {"id":"tab2"}]]),
            json!(["openOverlay", [{"mod":"menu","kind":"popup","width":200,"props":{"tab":"tab","target":{"id":"tab2","space":"s1"}}}]]),
            json!(["run", ["tab.close", {"id":"tab1"}]]),
        ]
    );
    // Only the active tab has a close button.
    assert!(
        tree.contains("\"close-tab1\"")
            && !tree.contains("\"close-tab2\"")
            && !tree.contains("\"close-tab3\""),
        "{tree}"
    );
}

#[gpui::test]
fn tab_bar_closing_the_only_tab_twice_sends_one_close_for_it_per_press(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = fixture(true, props(), updates("current", "current"));
    let steps = [
        ("close-tab1", "down"),
        ("close-tab1", "click"),
        ("close-tab1", "down"),
        ("close-tab1", "click"),
    ];
    let (trees, calls) = press(cx, &staged, "mods/tabs", values, &[], &[], &steps);
    assert_eq!(pressed(trees.last().unwrap(), &steps), 4);
    // The app decides what closing a space's last tab means; the bar never selects or moves anything on the way.
    let close = json!(["run", ["tab.close", {"id":"tab1"}]]);
    assert_eq!(
        picked(&calls.borrow().effects, &["run", "openOverlay"]),
        [close.clone(), close]
    );
}

// Real presses where the bar draws its tabs, each on the bar as the last one left it: selecting a tab moves its
// close button under the pointer.
#[gpui::test]
fn tab_bar_a_double_click_that_selects_a_tab_renames_it_and_any_other_press_on_a_close_button_closes(
    cx: &mut TestAppContext,
) {
    use super::render_tests::{FilesMounted, files_wait, todo_press};
    use gpui::{Pixels, Point, VisualTestContext, point, px, size};
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    std::fs::write(
        staged.0.join("main.js"),
        "import Real from './mods/tabs/main.js'; export default class Live extends Real { init(props, cx) { super.init(props, cx); cx.timer.every(10, (cx) => cx.notify()); } }",
    )
    .unwrap();
    let values = fixture(true, props(), updates("current", "current"));
    let spaces = values["spaces"].clone();
    let calls = Rc::new(RefCell::new(Calls::default()));
    gpui_shell::policy::set_default(policy(&staged, module(values, calls.clone())));
    let runtime = ShellRuntime::new_isolated().unwrap();
    let window =
        cx.add_window(|window, cx| FilesMounted(runtime.try_load(&staged.0, window, cx).unwrap()));
    let mut visual = VisualTestContext::from_window(*window, cx);
    let visual = &mut visual;
    visual.simulate_resize(size(px(1400.), px(60.)));

    // Draws the bar with these tabs; returns each one's left and right edge and the middle of the active one's
    // close button (12 px, inside a 10 px padding and a 1 px border).
    let show = |visual: &mut VisualTestContext, ids: &[&str], active: &str| {
        let mut spaces = spaces.clone();
        spaces[0]["tabs"] = ids.iter().map(|id| tab(id, id, *id == active)).collect();
        calls
            .borrow_mut()
            .shared
            .insert("fixture.spaces".into(), spaces);
        for _ in 0..2 {
            files_wait(visual, 50);
            visual.update(|window, cx| window.draw(cx).clear(cx));
        }
        let mut tabs: Vec<(f32, f32, f32)> = visual.update(|window, _| {
            let scale = window.scale_factor();
            let quads = window.painted_quads().into_iter();
            quads
                .filter(|q| {
                    (q.bounds.size.height.0 / scale - 29.).abs() < 0.6
                        && (q.corner_radii.top_left.0 / scale - 7.).abs() < 0.1
                })
                .map(|q| {
                    let (x, y) = (q.bounds.origin.x.0 / scale, q.bounds.origin.y.0 / scale);
                    (x, x + q.bounds.size.width.0 / scale, y + 14.5)
                })
                .collect()
        });
        // Each is a background and a border.
        tabs.sort_by(|a, b| a.0.total_cmp(&b.0));
        tabs.dedup_by(|a, b| (a.0 - b.0).abs() < 1.);
        assert_eq!(tabs.len(), ids.len(), "{ids:?} are drawn: {tabs:?}");
        let (_, right, y) = tabs[ids.iter().position(|id| *id == active).unwrap()];
        let edges: Vec<(f32, f32)> = tabs.iter().map(|t| (t.0, t.1)).collect();
        (edges, point(px(right - 17.), px(y)))
    };
    // A press; the commands it ran.
    let press = |visual: &mut VisualTestContext, at: Point<Pixels>, count: usize| {
        calls.borrow_mut().effects.clear();
        todo_press(visual, at, count);
        visual.run_until_parked();
        picked(&calls.borrow().effects, &["run"])
    };
    let ran = |name: &str, id: &str| vec![json!(["run", [name, {"id": id}]])];

    for (from, to, index) in [("tab1", "tab2", 1), ("tab2", "tab1", 0)] {
        let ids = ["tab1", "tab2"];
        let (_, close) = show(visual, &ids, to);
        // On the button's left half, which the tab also covers before it is selected.
        let at = point(close.x - px(4.), close.y);
        let (edges, _) = show(visual, &ids, from);
        let (left, right) = edges[index];
        assert!(
            left < f32::from(at.x) && f32::from(at.x) < right,
            "{at:?} is on {to} before too: {edges:?}"
        );
        assert_eq!(press(visual, at, 1), ran("tab.select", to));
        show(visual, &ids, to);
        assert_eq!(
            press(visual, at, 2),
            ran("tab.rename", to),
            "the second click of a double click"
        );
        // The pointer was on the close button all along: one click there closes the active tab.
        assert_eq!(press(visual, at, 1), ran("tab.close", to));
    }

    // Two quick closes: a tab selected by a click a while ago, then the one that takes its place.
    let ids = ["tab1", "tab2", "tab3"];
    let (edges, close) = show(visual, &ids, "tab1");
    let name = |tab: (f32, f32)| point(px(tab.0 + 13.), close.y);
    assert_eq!(press(visual, name(edges[0]), 1), ran("tab.select", "tab1"));
    assert_eq!(press(visual, close, 1), ran("tab.close", "tab1"));
    let (_, next) = show(visual, &ids[1..], "tab2");
    assert_eq!(press(visual, next, 2), ran("tab.close", "tab2"));

    // A click selected another tab than the one whose button is pressed twice.
    let (edges, _) = show(visual, &ids, "tab3");
    assert_eq!(press(visual, name(edges[0]), 1), ran("tab.select", "tab1"));
    let (_, close) = show(visual, &ids, "tab2");
    assert_eq!(press(visual, close, 2), ran("tab.close", "tab2"));
}

#[gpui::test]
fn tab_bar_panel_buttons_open_switch_and_close_the_side_panel(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for id in ["files", "changes", "todo", "sessions"] {
        let other = if id == "files" { "changes" } else { "files" };
        let open = vec![
            json!(["run", ["layout.select", {"stack":"panel-body","child":id}]]),
            json!(["run", ["layout.show", {"id":"panel"}]]),
        ];
        for (state, hidden, active, want) in [
            ("closed", true, id, open.clone()),
            (
                "showing it",
                false,
                id,
                vec![json!(["run", ["layout.hide", {"id":"panel"}]])],
            ),
            ("showing another", false, other, open.clone()),
        ] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.insert("layout".into(), panel_layout(hidden, active));
            let button = format!("panel-{id}");
            let steps = [(button.as_str(), "down"), (button.as_str(), "click")];
            let (trees, calls) = press(cx, &staged, "mods/tabs", values, &[], &[], &steps);
            assert_eq!(pressed(trees.last().unwrap(), &steps), 1, "{id}/{state}");
            assert_eq!(
                picked(&calls.borrow().effects, &["run", "openOverlay"]),
                want,
                "{id}/{state}"
            );
        }
    }
}

#[gpui::test]
fn tab_bar_keeps_forty_long_tab_names_on_one_cut_line_and_its_buttons_in_view(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let names: Vec<String> = (1..=40)
        .map(|i| format!("{i} {}", "Ünïcødé 名前 🦀 ".repeat(20)))
        .collect();
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("spaces").unwrap()[0]["tabs"] = Value::Array(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| tab(&format!("t{}", i + 1), n, i == 39))
            .collect(),
    );
    let steps = [("tab-t1", "down"), ("tab-t1", "up")];
    let (trees, calls) = press(cx, &staged, "mods/tabs", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["tab.select", {"id":"t1"}]])]
    );
    for (i, name) in names.iter().enumerate() {
        assert!(
            tree.contains(&format!("\"tab-t{}\"", i + 1)),
            "tab {} is drawn: {tree}",
            i + 1
        );
        // The whole name goes to the text (never cut mid-character by the mod); the element cuts it with an ellipsis.
        let line = holder(tree, name);
        assert!(
            line.contains(".max_w[Number(170.0)]") && line.contains(".truncate"),
            "{line}"
        );
    }
    let scroll = todo_element(tree, "tab-scroll")[0].clone();
    assert!(
        scroll.contains(".flex_1")
            && scroll.contains(".min_w[Number(0.0)]")
            && scroll.contains("overflow_x_scrollbar"),
        "the tabs scroll, the buttons stay: {scroll}"
    );
    for id in [
        "tab-new",
        "workspaces",
        "panel-files",
        "panel-changes",
        "panel-todo",
        "panel-sessions",
        "minimize",
        "maximize",
        "close-window",
    ] {
        let line = todo_element(tree, id)[0].clone();
        assert!(line.contains(".flex_none"), "{id} must not shrink: {line}");
    }
}

// ---- terminals layout: bar and pane header ----

#[gpui::test]
fn terminals_bar_buttons_take_their_own_press_and_run_their_command(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for maximized in [false, true] {
        for (id, want) in [
            (
                "tm-space",
                json!(["openOverlay", [{"mod":"picker","kind":"popup","at":"top","offset":40,"width":640,"height":0.8}]]),
            ),
            ("tm-keys", json!(["run", ["app.palette"]])),
            ("tm-new", json!(["run", ["tab.new", {"space":"s1"}]])),
            ("tm-min", json!(["run", ["window.minimize"]])),
            ("tm-max", json!(["run", ["window.maximize"]])),
            ("tm-close", json!(["run", ["window.close"]])),
            ("tm-tab1", json!(["run", ["tab.select", {"id":"tab1"}]])),
        ] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.get_mut("window").unwrap()["maximized"] = json!(maximized);
            let steps = [(id, "down"), (id, "click")];
            let (trees, calls) = press(cx, &staged, "mods/terminals-bar", values, &[], &[], &steps);
            let tree = trees.last().unwrap();
            assert_eq!(
                pressed(tree, &steps),
                1,
                "{id}: the press is the control's, not the draggable bar's"
            );
            assert_eq!(
                picked(&calls.borrow().effects, &["run", "openOverlay"]),
                [want],
                "{id}"
            );
            assert!(
                tree.contains(if maximized {
                    "mods/terminals-bar/win-restore.svg"
                } else {
                    "mods/terminals-bar/win-max.svg"
                }),
                "{tree}"
            );
        }
    }
    let steps = [("tm-tab1", "right")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/terminals-bar",
        fixture(true, props(), updates("current", "current")),
        &[],
        &[],
        &steps,
    );
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run", "openOverlay"]),
        [
            json!(["openOverlay", [{"mod":"menu","kind":"popup","width":200,"props":{"tab":"tab","target":{"id":"tab1","space":"s1"}}}]])
        ]
    );
}

// A tab's name sits in a 260 px chip: a long one must end in an ellipsis like the space name and the folder do,
// not run under the chip's edge and push the folder out.
#[gpui::test]
fn terminals_bar_cuts_long_space_and_tab_names_with_an_ellipsis(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (space, name) = (
        "S".repeat(120) + " 🦀",
        "Build and deploy the whole monorepo to staging ".repeat(4),
    );
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("spaces").unwrap()[0]["name"] = json!(space);
    values.get_mut("spaces").unwrap()[0]["tabs"][0]["name"] = json!(name);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(format!("/fixture/{}", "deep/".repeat(40)));
    let steps = [("tm-tab1", "click")];
    let (trees, calls) = press(cx, &staged, "mods/terminals-bar", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["tab.select", {"id":"tab1"}]])]
    );
    let space_line = holder(tree, &space);
    assert!(
        space_line.contains(".max_w[Number(160.0)]") && space_line.contains(".truncate"),
        "{space_line}"
    );
    for id in ["tm-keys", "tm-new", "tm-min", "tm-max", "tm-close"] {
        assert!(
            todo_element(tree, id)[0].contains(".flex_none"),
            "{id} must not shrink"
        );
    }
    let tab_line = holder(tree, &name);
    assert!(
        !tab_line.contains(".flex_none") && tab_line.contains(".truncate"),
        "a long tab name must shrink and end in an ellipsis: {tab_line}"
    );
}

#[gpui::test]
fn terminals_pane_header_buttons_split_zoom_and_close_only_their_pane(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for zoomed in [false, true] {
        for (id, want) in [
            (
                "th-r-p1",
                json!(["pane.split", {"direction":"right","pane":"p1"}]),
            ),
            (
                "th-d-p1",
                json!(["pane.split", {"direction":"down","pane":"p1"}]),
            ),
            ("th-z-p1", json!(["pane.zoom", {"pane":"p1"}])),
            ("th-x-p1", json!(["pane.close", {"pane":"p1"}])),
        ] {
            let mut values = fixture(true, props(), updates("current", "current"));
            values.get_mut("panes").unwrap()[0]["zoomed"] = json!(zoomed);
            let steps = [(id, "click")];
            let (trees, calls) =
                press(cx, &staged, "mods/terminals-pane", values, &[], &[], &steps);
            let tree = trees.last().unwrap();
            // Stopped, so the header's own click (focus) does not run as well.
            assert_eq!(pressed(tree, &steps), 1, "{id}");
            assert_eq!(
                picked(&calls.borrow().effects, &["run"]),
                [json!(["run", want])],
                "{id}"
            );
            assert!(
                tree.contains(if zoomed {
                    "mods/pane/unzoom.svg"
                } else {
                    "mods/pane/zoom.svg"
                }),
                "{tree}"
            );
        }
    }
    let steps = [("tm-head-p1", "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/terminals-pane",
        fixture(true, props(), updates("current", "current")),
        &[],
        &[],
        &steps,
    );
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["pane.focus", {"pane":"p1"}]])]
    );
    // A header whose pane is gone draws no buttons, so a press finds nothing to run.
    let mut p = props();
    p["pane"] = json!("gone");
    let steps = [("th-x-gone", "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/terminals-pane",
        fixture(true, p, updates("current", "current")),
        &[],
        &[],
        &steps,
    );
    assert!(
        report(trees.last().unwrap()).contains("left=th-x-gone:click"),
        "{}",
        trees.last().unwrap()
    );
    assert!(picked(&calls.borrow().effects, &["run"]).is_empty());
}

#[gpui::test]
fn terminals_pane_header_cuts_a_long_title_and_folder_and_keeps_its_four_buttons(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (title, folder) = ("t".repeat(300), "x".repeat(200));
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("panes").unwrap()[0]["title"] = json!(title);
    values.get_mut("panes").unwrap()[0]["cwd"] = json!(format!("/fixture/{folder}"));
    let steps = [("th-x-p1", "click")];
    let (trees, calls) = press(cx, &staged, "mods/terminals-pane", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["pane.close", {"pane":"p1"}]])]
    );
    let line = holder(tree, &title);
    assert!(
        line.contains(".max_w[Number(320.0)]") && line.contains(".truncate"),
        "{line}"
    );
    let line = holder(tree, &format!("~/{folder}"));
    assert!(
        line.contains(".flex_1") && line.contains(".truncate"),
        "{line}"
    );
    for id in ["th-r-p1", "th-d-p1", "th-z-p1", "th-x-p1"] {
        assert!(tree.contains(&format!("\"{id}\"")), "{id}: {tree}");
    }
}

#[gpui::test]
fn pane_header_shows_its_buttons_on_hover_and_each_runs_for_its_pane(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, want) in [
        (
            "ph-r-p1",
            json!(["pane.split", {"direction":"right","pane":"p1"}]),
        ),
        (
            "ph-d-p1",
            json!(["pane.split", {"direction":"down","pane":"p1"}]),
        ),
        ("ph-z-p1", json!(["pane.zoom", {"pane":"p1"}])),
        ("ph-x-p1", json!(["pane.close", {"pane":"p1"}])),
    ] {
        let steps = [("pane-head-p1", "hover"), (id, "click")];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/pane",
            fixture(true, props(), updates("current", "current")),
            &[],
            &[],
            &steps,
        );
        assert!(
            !trees[0].contains(&format!("\"{id}\"")),
            "{id} shows only on hover: {}",
            trees[0]
        );
        assert_eq!(
            pressed(trees.last().unwrap(), &steps),
            1,
            "{id}: the header's focus click does not run too"
        );
        assert_eq!(
            picked(&calls.borrow().effects, &["run"]),
            [json!(["run", want])],
            "{id}"
        );
    }
    // The header itself focuses its pane; leaving it hides the buttons again.
    let steps = [
        ("pane-head-p1", "click"),
        ("pane-head-p1", "hover"),
        ("pane-head-p1", "unhover"),
    ];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/pane",
        fixture(true, props(), updates("current", "current")),
        &[],
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["pane.focus", {"pane":"p1"}]])]
    );
    assert!(
        trees.iter().any(|t| t.contains("\"ph-x-p1\"")) && !tree.contains("\"ph-x-p1\""),
        "{tree}"
    );
}

#[gpui::test]
fn pane_header_cuts_a_long_name_and_folder(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (title, folder) = ("名".repeat(200), "y".repeat(200));
    let mut values = fixture(true, props(), updates("current", "current"));
    let pane = &mut values.get_mut("panes").unwrap()[0];
    pane["program"] = Value::Null;
    pane["title"] = json!(title);
    pane["cwd"] = json!(format!("/fixture/{folder}"));
    let steps = [("pane-head-p1", "hover"), ("ph-z-p1", "click")];
    let (trees, calls) = press(cx, &staged, "mods/pane", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["pane.zoom", {"pane":"p1"}]])]
    );
    let line = holder(tree, &title);
    assert!(
        line.contains(".flex_none")
            && line.contains(".truncate")
            && line.contains(".max_w[Number(260.0)]"),
        "{line}"
    );
    let line = holder(tree, &format!("~/{folder}"));
    assert!(
        line.contains(".flex_1") && line.contains(".truncate"),
        "{line}"
    );
}

// ---- spaces ----

fn not_git() -> Value {
    json!({"code":128, "stdout":"", "stderr":"fatal: not a git repository"})
}

fn space(id: &str, name: &str, machine: Value, active: bool) -> Value {
    json!({"id":id,"index":1,"name":name,"folder":format!("/fixture/{id}"),"machine":machine,"branch":null,"active":active,"status":null,"tabs":[]})
}

fn machines(list: Value) -> Value {
    core_ok(json!({"machines": list}))
}

#[gpui::test]
fn spaces_rows_select_on_release_open_their_menu_and_plus_starts_a_space(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([
            space("s1", "Local", Value::Null, true),
            space("s2", "Other", Value::Null, false)
        ]),
    );
    let steps = [
        ("space-s2", "down"),
        ("space-s2", "up"),
        ("space-s1", "right"),
        ("space-new", "click"),
    ];
    let replies = [
        ("machine ls", machines(json!([]))),
        ("git rev-parse", not_git()),
    ];
    let (trees, calls) = press(cx, &staged, "mods/spaces", values, &replies, &[], &steps);
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run", "openOverlay"]),
        [
            json!(["run", ["space.select", {"id":"s2"}]]),
            json!(["openOverlay", [{"mod":"menu","kind":"popup","width":200,"height":260,"props":{"tab":"space","target":{"id":"s1"}}}]]),
            json!(["run", ["space.new"]]),
        ]
    );
}

#[gpui::test]
fn spaces_machine_headers_fold_and_their_plus_and_empty_row_start_a_space_there(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [
        (
            "machine ls",
            machines(json!([{"name":"cloud","state":"connected"}])),
        ),
        ("git rev-parse", not_git()),
    ];
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "machines".into(),
        json!([{"name":null,"layout":"ready"}, {"name":"cloud","layout":"ready"}]),
    );
    values.insert(
        "spaces".into(),
        json!([
            space("s1", "Local", Value::Null, true),
            space("s2", "Away", json!("cloud"), false)
        ]),
    );
    let steps = [
        ("machine-add-local", "click"),
        ("machine-add-cloud", "click"),
        ("machine-cloud", "click"),
        ("machine-cloud", "click"),
    ];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/spaces",
        values.clone(),
        &replies,
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    assert_eq!(
        pressed(tree, &steps),
        2,
        "the + is its own press, not the header's fold"
    );
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [
            json!(["run", ["space.new", {"machine":""}]]),
            json!(["run", ["space.new", {"machine":"cloud"}]]),
        ]
    );
    // The first header press folds cloud's spaces away, the second brings them back.
    assert!(
        trees.iter().any(|t| t.contains("\"machine-cloud\"")
            && !t.contains("\"space-s2\"")
            && t.contains("chevron-right.svg")),
        "folded once"
    );
    assert!(
        tree.contains("\"space-s2\"") && tree.contains("\"space-s1\""),
        "{tree}"
    );

    // A machine without spaces offers a row that starts one there.
    values.insert(
        "spaces".into(),
        json!([space("s1", "Local", Value::Null, true)]),
    );
    let steps = [("machine-new-cloud", "click")];
    let (trees, calls) = press(cx, &staged, "mods/spaces", values, &replies, &[], &steps);
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["space.new", {"machine":"cloud"}]])]
    );
}

#[gpui::test]
fn spaces_needs_login_copies_the_login_command_even_twice_and_the_rail_opens_machine_settings(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let name = format!("build-{}", "server-".repeat(12));
    let login = format!("h0x-core machine login {name}");
    let replies = [
        (
            "machine ls",
            machines(json!([{"name":name,"state":"needs_login"}])),
        ),
        ("git rev-parse", not_git()),
    ];
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "machines".into(),
        json!([{"name":null,"layout":"ready"}, {"name":name,"layout":"ready"}]),
    );
    values.insert(
        "spaces".into(),
        json!([space("s1", "Local", Value::Null, true)]),
    );
    let copy = format!("machine-login-copy-{name}");
    let steps = [(copy.as_str(), "click"), (copy.as_str(), "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/spaces",
        values.clone(),
        &replies,
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    assert_eq!(pressed(tree, &steps), 2);
    assert_eq!(
        cx.read_from_clipboard().and_then(|c| c.text()),
        Some(login.clone())
    );
    assert!(
        todo_element(tree, &copy)
            .iter()
            .any(|l| l.trim() == "text \"Copied\""),
        "{tree}"
    );
    assert!(picked(&calls.borrow().effects, &["run", "openOverlay"]).is_empty());
    // The long command and name are cut, the button keeps its size.
    let line = holder(tree, &login);
    assert!(
        line.contains(".min_w[Number(0.0)]") && line.contains(".truncate"),
        "{line}"
    );
    assert!(
        todo_element(tree, &copy)[0].contains(".flex_none"),
        "{tree}"
    );
    assert!(holder(tree, &name).contains(".truncate"), "{tree}");

    // On the rail the header says so in its tooltip; a press opens the Machines settings instead of folding.
    sidebar(&mut values, 44.0);
    let header = format!("machine-{name}");
    let steps = [(header.as_str(), "click")];
    let (trees, calls) = press(cx, &staged, "mods/spaces", values, &replies, &[], &steps);
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["app.settings", {"section":"machines"}]])]
    );
}

#[gpui::test]
fn spaces_rebuilt_machine_connect_replaces_it_and_a_failure_shows_why_and_is_retried_without_removing_again(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let rebuilt = json!([{"name":"cloud","state":"unreachable","why":"a different core answers there (\"new-id\")","target":"host"}]);
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([space("s1", "Local", Value::Null, true)]),
    );
    let refused = json!({"code":1, "stdout":json!({"error":{"message":"host key changed"}}).to_string(), "stderr":""});
    for (label, add, presses) in [("works", core_ok(json!({})), 1), ("refused", refused, 2)] {
        let replies = [
            ("machine ls", machines(rebuilt.clone())),
            ("machine rm", core_ok(json!({}))),
            ("machine add", add),
            ("git rev-parse", not_git()),
        ];
        let steps = vec![("machine-connect-cloud", "click"); presses];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/spaces",
            values.clone(),
            &replies,
            &[],
            &steps,
        );
        let tree = trees.last().unwrap();
        assert_eq!(pressed(tree, &steps), presses, "{label}");
        let cores: Vec<String> = calls
            .borrow()
            .cores
            .iter()
            .map(|a| a.join(" "))
            .filter(|a| !a.starts_with("machine ls"))
            .collect();
        let mut want = vec!["machine rm cloud --json".to_owned()];
        want.extend(std::iter::repeat_n(
            "machine add host --name cloud --json".to_owned(),
            presses,
        ));
        assert_eq!(cores, want, "{label}: removed once, added per press");
        assert_eq!(
            tree.contains("host key changed"),
            label == "refused",
            "{label}: {tree}"
        );
    }
}

#[gpui::test]
fn spaces_machines_refused_for_their_key_or_layer_offer_no_connect_and_no_removal(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // Each is one reason of h0x-core, message and hint joined.
    let whys = [
        "cloud has another key than before, so it was not connected; if h0x-core was reinstalled there: `h0x-core machine rm cloud`, then `h0x-core machine add host --name cloud`; otherwise someone may be in between",
        "cloud runs an older h0x-core without the encryption used before; update h0x-core there: `h0x-core machine update cloud`; if it is not older, someone may be in between",
    ];
    for (px, why) in whys.iter().flat_map(|w| [(268.0, w), (44.0, w)]) {
        let mut values = fixture(false, props(), updates("current", "current"));
        values.insert(
            "spaces".into(),
            json!([space("s1", "Local", Value::Null, true)]),
        );
        sidebar(&mut values, px);
        let replies = [
            (
                "machine ls",
                machines(
                    json!([{"name":"cloud","state":"unreachable","why":why,"target":"host"}]),
                ),
            ),
            ("git rev-parse", not_git()),
        ];
        // Folded and opened again.
        let steps = [("machine-cloud", "click"), ("machine-cloud", "click")];
        let (trees, calls) = press(cx, &staged, "mods/spaces", values, &replies, &[], &steps);
        pressed(trees.last().unwrap(), &steps);
        for tree in trees.iter().filter(|t| t.contains("\"machine-cloud\"")) {
            for offer in ["machine-connect-", "rebuilt", "\"Connect\""] {
                assert!(!tree.contains(offer), "{px}: {offer}: {tree}");
            }
        }
        assert!(
            trees.last().unwrap().contains("unreachable"),
            "{px}: {}",
            trees.last().unwrap()
        );
        let c = calls.borrow();
        assert!(
            c.cores.iter().all(|a| a.first().map(String::as_str) != Some("machine")
                || a.get(1).map(String::as_str) == Some("ls")),
            "{px}: only read: {:?}",
            c.cores
        );
    }
}

#[gpui::test]
fn spaces_keep_sixty_long_names_cut_in_a_scrolling_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = |i: usize| format!("{i} {}", "Very long space name 🦀 ".repeat(10));
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "spaces".into(),
        Value::Array(
            (1..=60)
                .map(|i| space(&format!("s{i}"), &long(i), Value::Null, i == 60))
                .collect(),
        ),
    );
    let steps = [("space-s60", "down"), ("space-s60", "up")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/spaces",
        values,
        &[
            ("machine ls", machines(json!([]))),
            ("git rev-parse", not_git()),
        ],
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["space.select", {"id":"s60"}]])]
    );
    for i in 1..=60 {
        let line = holder(tree, &long(i));
        assert!(
            line.contains(".truncate") && line.contains(".min_w[Number(48.0)]"),
            "{line}"
        );
    }
    assert!(
        todo_element(tree, "space-new")[0].contains(".flex_none"),
        "{tree}"
    );
}

// One render copies each host table once, however many rows it draws: here, on a machine, on the rail, mid-drag.
#[gpui::test]
fn spaces_read_the_colour_and_count_tables_once_per_render_however_many_rows(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // A render marks its start, so one retried on a slow computer isn't counted twice.
    write_probe(
        &staged,
        "mods/spaces",
        "import { shared } from 'h0x';\nexport default class Probe extends Real { render() { shared('test.render'); return super.render(); } }",
    );
    for (rows, rail) in [(0, false), (60, false), (60, true)] {
        let label = format!("{rows} rows, rail {rail}");
        let mut values = fixture(false, props(), updates("current", "current"));
        values.insert(
            "machines".into(),
            json!([{"name":null,"layout":"ready"}, {"name":"cloud","layout":"ready"}]),
        );
        let list = (1..=rows).map(|i| {
            let machine = if i % 2 == 0 {
                json!("cloud")
            } else {
                Value::Null
            };
            space(&format!("s{i}"), &format!("Space {i}"), machine, i == 1)
        });
        values.insert("spaces".into(), list.collect());
        if rail {
            sidebar(&mut values, 44.0);
        }
        let calls = Rc::new(RefCell::new(Calls::default()));
        calls.borrow_mut().replies.extend([
            ("machine ls".to_owned(), machines(json!([]))),
            ("git rev-parse".to_owned(), not_git()),
        ]);
        calls.borrow_mut().shared.extend([
            (
                "space.colors".to_owned(),
                json!({"s1":"#123456", "closed":"ansi3"}),
            ),
            (
                "sessions.count".to_owned(),
                json!({ json!(["cloud", "/fixture/s60"]).to_string(): 5 }),
            ),
        ]);
        let reads = Rc::new(RefCell::new(BTreeMap::<String, usize>::new()));
        let (counted, stored) = (reads.clone(), calls.clone());
        let host = module(values, calls.clone()).function("shared", move |a| {
            let key = a.string(0)?;
            if key == "test.render" {
                counted.borrow_mut().clear();
            } else {
                *counted.borrow_mut().entry(key.to_owned()).or_default() += 1;
            }
            Ok(stored
                .borrow()
                .shared
                .get(key)
                .map(super::to_host)
                .unwrap_or(HostValue::Null))
        });
        let steps: &[(&str, &str)] = if rows == 0 || rail {
            &[]
        } else {
            &[("space-s60", "down")]
        };
        let mut clicking = Clicking::new(cx, &staged, "probe", policy(&staged, host), steps);
        for render in 0..3 {
            let tree = clicking.renders(cx, 1, 0).remove(0);
            let seen = reads.borrow().clone();
            assert_eq!(
                seen.get("space.colors"),
                Some(&1),
                "{label}, render {render}: {seen:?}"
            );
            assert!(
                seen.get("sessions.count").is_none_or(|n| *n == 1),
                "{label}, render {render}: {seen:?}"
            );
            // The tables read are the ones the rows show.
            assert_eq!(
                tree.contains("space-sessions-s60") && tree.contains("#123456"),
                rows == 60 && !rail,
                "{label}: {tree}"
            );
            assert_eq!(
                tree.contains(":id[Str(\"space-s60\")]"),
                rows == 60,
                "{label}: {tree}"
            );
            advance(cx, 150);
        }
        pressed(&clicking.finish(cx), steps);
        assert!(
            calls.borrow().unexpected.is_empty(),
            "{:?}",
            calls.borrow().unexpected
        );
    }
}

#[gpui::test]
fn spaces_new_ones_get_the_least_used_colour_and_show_it_in_the_same_render(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [
        ("machine ls", machines(json!([]))),
        ("git rev-parse", not_git()),
    ];
    let hex = |color: &str| {
        match color {
            "ansi6" => "#22a99a",
            "ansi3" => "#e3814f",
            "ansi4" => "#5b8def",
            "ansi5" => "#8b7cf6",
            "ansi2" => "#3fae6a",
            "ansi1" => "#d9649a",
            custom => custom,
        }
        .to_owned()
    };
    let named = |n: usize| (1..=n).map(|i| format!("Space {i}")).collect::<Vec<_>>();
    let mut home = named(11);
    home[4] = "~".into();
    for (label, names, stored, want) in [
        ("no spaces, nothing stored", named(0), None, None),
        (
            "no spaces, a closed one's colour",
            named(0),
            Some(json!({"closed":"ansi6"})),
            Some(json!({})),
        ),
        (
            "more spaces than colours: the palette goes round, earlier colours first",
            named(14),
            None,
            Some(json!({
                "s1":"ansi6", "s2":"ansi3", "s3":"ansi4", "s4":"ansi5", "s5":"ansi2", "s6":"ansi1",
                "s7":"ansi6", "s8":"ansi3", "s9":"ansi4", "s10":"ansi5", "s11":"ansi2", "s12":"ansi1",
                "s13":"ansi6", "s14":"ansi3"
            })),
        ),
        (
            // ansi3 is used twice and ansi6 once; the custom colour and the closed space's ansi4 use none.
            "saved colours are kept, a closed space's is dropped and frees its colour, home gets none",
            home,
            Some(
                json!({"s1":"#123456", "s2":"ansi3", "s3":"ansi3", "s4":"ansi6", "closed":"ansi4"}),
            ),
            Some(json!({
                "s1":"#123456", "s2":"ansi3", "s3":"ansi3", "s4":"ansi6",
                "s6":"ansi4", "s7":"ansi5", "s8":"ansi2", "s9":"ansi1", "s10":"ansi6", "s11":"ansi4"
            })),
        ),
    ] {
        let list: Vec<Value> = names
            .iter()
            .enumerate()
            .map(|(i, name)| space(&format!("s{}", i + 1), name, Value::Null, i == 0))
            .collect();
        let mut values = fixture(false, props(), updates("current", "current"));
        values.insert("spaces".into(), Value::Array(list));
        let shared: Vec<(&str, Value)> = stored.map(|s| ("space.colors", s)).into_iter().collect();
        let (trees, calls) = press(cx, &staged, "mods/spaces", values, &replies, &shared, &[]);
        assert_eq!(
            calls.borrow().shared.get("space.colors"),
            want.as_ref(),
            "{label}"
        );
        // The very first render already draws them; a space without one gets the first colour.
        for i in 1..=names.len() {
            let id = format!("s{i}");
            let color = want
                .as_ref()
                .and_then(|w| w[&id].as_str())
                .unwrap_or("ansi6");
            let fill = format!(".bg[Str({:?})]", hex(color));
            let row = todo_element(&trees[0], &format!("space-{id}"));
            assert!(
                row.iter().any(|l| l.contains(&fill)),
                "{label}: {id} is {color}: {row:?}"
            );
        }
    }
}

// The line shows on which side of the hovered row the dragged one lands; the drop uses the order at that moment.
#[gpui::test]
fn spaces_drag_marks_the_landing_side_and_drops_by_the_order_at_release(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let list = |ids: [&str; 3]| -> Value {
        ids.iter()
            .map(|id| space(id, &format!("Space {id}"), Value::Null, *id == "s2"))
            .collect()
    };
    for (from, over, side, other, now) in [
        (
            "s1",
            "s3",
            ".bottom[Number(0.0)]",
            ".top[",
            ["s1", "s3", "s2"],
        ),
        (
            "s3",
            "s1",
            ".top[Number(0.0)]",
            ".bottom[",
            ["s2", "s1", "s3"],
        ),
    ] {
        let mut values = fixture(false, props(), updates("current", "current"));
        values.insert("spaces".into(), list(["s1", "s2", "s3"]));
        let calls = Rc::new(RefCell::new(Calls::default()));
        calls.borrow_mut().replies.extend([
            ("machine ls".to_owned(), machines(json!([]))),
            ("git rev-parse".to_owned(), not_git()),
        ]);
        let (from_row, over_row) = (format!("space-{from}"), format!("space-{over}"));
        let steps = [
            (from_row.as_str(), "down"),
            (over_row.as_str(), "move"),
            (over_row.as_str(), "up"),
        ];
        let host = policy(&staged, module(values, calls.clone()));
        let mut clicking = Clicking::new(cx, &staged, "mods/spaces", host, &steps);
        // The render after the move and before the release; the clock stands still from there until the list changes.
        let held =
            format!("clicks done={from_row}:down,{over_row}:move left={over_row}:up errors= ");
        let tree = (0..10)
            .find_map(|_| {
                let tree = clicking.renders(cx, 1, 0).remove(0);
                if report(&tree).starts_with(&held) {
                    return Some(tree);
                }
                advance(cx, 50);
                None
            })
            .unwrap_or_else(|| panic!("no render with {from} held over {over}"));
        for id in ["s1", "s2", "s3"] {
            let row = todo_element(&tree, &format!("space-{id}"));
            assert_eq!(
                row[0].contains(".opacity[Number(0.5)]"),
                id == from,
                "{from} is dimmed: {row:?}"
            );
            let line = row.iter().find(|l| l.contains(".absolute"));
            assert_eq!(
                line.is_some(),
                id == over,
                "only {over} has the line: {row:?}"
            );
            if let Some(line) = line {
                assert!(
                    line.contains(side) && !line.contains(other),
                    "{from} over {over}: {line}"
                );
            }
        }
        // Another window moves a space between this render and the release.
        calls
            .borrow_mut()
            .shared
            .insert("fixture.spaces".into(), list(now));
        advance(cx, 150);
        let tree = clicking.finish(cx);
        pressed(&tree, &steps);
        assert!(
            !tree.contains(".opacity[Number(0.5)]"),
            "the drag is over: {tree}"
        );
        assert_eq!(
            picked(&calls.borrow().effects, &["run"]),
            [json!(["run", ["space.move", {"id":from, "index":2}]])],
            "{from} over {over}"
        );
    }
}

// What JSON can't hold (a hand-edited 1e999 reads as infinite) and folders the table doesn't have.
#[gpui::test]
fn spaces_show_no_session_count_for_a_missing_folder_or_a_number_that_is_not_finite(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "machines".into(),
        json!([{"name":null,"layout":"ready"}, {"name":"cloud","layout":"ready"}]),
    );
    let mut windows = space("s6", "Windows", Value::Null, false);
    windows["folder"] = json!(r"C:\Users\me\my proj");
    values.insert(
        "spaces".into(),
        json!([
            space("s1", "Nan", Value::Null, true),
            space("s2", "Infinite", Value::Null, false),
            space("s3", "Minus infinite", Value::Null, false),
            space("s4", "Missing", Value::Null, false),
            space("s5", "Away", json!("cloud"), false),
            windows,
        ]),
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies.extend([
        ("machine ls".to_owned(), machines(json!([]))),
        ("git rev-parse".to_owned(), not_git()),
    ]);
    let host = module(values, calls.clone()).function("shared", |a| {
        if a.string(0)? != "sessions.count" {
            return Ok(HostValue::Null);
        }
        let at = |machine: Value, folder: &str| json!([machine, folder]).to_string();
        Ok(HostValue::Object(
            [
                (at(Value::Null, "/fixture/s1"), f64::NAN),
                (at(Value::Null, "/fixture/s2"), f64::INFINITY),
                (at(Value::Null, "/fixture/s3"), f64::NEG_INFINITY),
                // s4's folder, but on the machine.
                (at(json!("cloud"), "/fixture/s4"), 8.0),
                (at(json!("cloud"), "/fixture/s5"), 4.0),
                (at(Value::Null, r"C:\Users\me\my proj"), 7.0),
            ]
            .into_iter()
            .map(|(at, n)| (at, HostValue::Number(n)))
            .collect(),
        ))
    });
    let trees = drive(cx, &staged, "mods/spaces", policy(&staged, host), &[], 150);
    let tree = trees.last().unwrap();
    for (id, count) in [
        ("s1", None),
        ("s2", None),
        ("s3", None),
        ("s4", None),
        ("s5", Some("4")),
        ("s6", Some("7")),
    ] {
        let row = todo_element(tree, &format!("space-{id}"));
        let badge = row.iter().position(|l| l.contains("space-sessions-"));
        assert_eq!(badge.is_some(), count.is_some(), "{id}: {row:?}");
        if let (Some(at), Some(count)) = (badge, count) {
            assert_eq!(
                row[at + 1].trim(),
                format!("text {count:?}"),
                "{id}: {row:?}"
            );
        }
    }
    assert!(
        calls.borrow().unexpected.is_empty(),
        "{:?}",
        calls.borrow().unexpected
    );
}

// ---- sessions ----

fn sessions(n: usize, title: &str) -> Value {
    let now = now_ms();
    let list: Vec<Value> = (0..n)
        .map(|i| json!({"agent":"claude", "id":format!("x{i}"), "title":format!("{i} {title}"), "last_used":now - (i as u64 + 1) * MINUTE, "path":format!("/p/x{i}.jsonl")}))
        .collect();
    core_ok(json!({"sessions": list}))
}

fn press_sessions(
    cx: &mut TestAppContext,
    staged: &Staged,
    entry: &str,
    values: BTreeMap<String, Value>,
    host: &Rc<RefCell<super::render_tests::SessionsHost>>,
    steps: &[(&str, &str)],
    ms: u64,
) -> Vec<String> {
    drive(
        cx,
        staged,
        entry,
        policy(staged, sessions_module(values, host.clone())),
        steps,
        ms,
    )
}

#[gpui::test]
fn sessions_row_menu_opens_from_its_dots_or_a_right_press_here_and_on_a_machine(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (machine, local) in [(Value::Null, true), (json!("cloud"), false)] {
        let host = sessions_host(&[("list", session_list())], &[]);
        let steps = [("session-more-1", "click"), ("session-0", "right")];
        let trees = press_sessions(
            cx,
            &staged,
            "mods/sessions",
            sessions_values(machine.clone(), "/fixture/project", "linux"),
            &host,
            &steps,
            150,
        );
        assert_eq!(
            pressed(trees.last().unwrap(), &steps),
            2,
            "{machine}: the row's press stops there"
        );
        let menu = json!(["openOverlay", [{"mod":"menu","kind":"popup","width":220,"height":300,"props":{"tab":"session","target":{"pinned":false,"local":local}}}]]);
        assert_eq!(
            picked(&host.borrow().effects, &["run", "openOverlay"]),
            [menu.clone(), menu],
            "{machine}"
        );
    }
}

#[gpui::test]
fn sessions_show_more_lists_the_rest_once_long_titles_are_cut_and_an_empty_folder_says_so(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let title = "Refactor the session restore path so it never loses a pane ".repeat(5);
    let host = sessions_host(&[("list", sessions(53, &title))], &[]);
    let steps = [("sessions-show-more", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/sessions",
        sessions_values(Value::Null, "/fixture/project", "linux"),
        &host,
        &steps,
        150,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert!(
        trees
            .iter()
            .any(|t| t.contains("Show 3 more") && t.matches("\"session-more-").count() == 50),
        "fifty first"
    );
    assert_eq!(tree.matches("\"session-more-").count(), 53, "{tree}");
    assert!(!tree.contains("\"sessions-show-more\""), "{tree}");
    let line = holder(tree, &format!("52 {title}"));
    assert!(
        line.contains(".flex_1")
            && line.contains(".min_w[Number(0.0)]")
            && line.contains(".truncate"),
        "{line}"
    );
    assert!(
        todo_element(tree, "session-more-52")[0].contains(".flex_none"),
        "{tree}"
    );

    let host = sessions_host(&[("list", core_ok(json!({"sessions":[]})))], &[]);
    let steps = [("session-more-0", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/sessions",
        sessions_values(Value::Null, "/fixture/project", "linux"),
        &host,
        &steps,
        150,
    );
    let tree = trees.last().unwrap();
    assert!(
        tree.contains("No agent sessions in this folder yet")
            && report(tree).contains("left=session-more-0:click"),
        "{tree}"
    );
    assert!(picked(&host.borrow().effects, &["openOverlay"]).is_empty());
}

#[gpui::test]
fn sessions_resume_all_button_replaces_each_stopped_agent_pane_once_and_a_refused_resume_starts_it_fresh(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let shell = json!({"key":"shell", "agent":false, "shell":true});
    let agent = json!({"key":"claude", "agent":true, "shell":false});
    let mut values = sessions_values(Value::Null, "C:\\Users\\me\\proj", "windows");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":"C:\\Users\\me\\proj","machine":null,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}]}]));
    values.insert(
        "panes".into(),
        json!([
            {"pane":"p1", "terminal":"t1", "tab":"tb1", "cwd":"C:\\Users\\me\\proj"},
            {"pane":"p2", "terminal":"t2", "tab":"tb1", "cwd":"C:\\Users\\me\\proj"},
            {"pane":"p3", "terminal":"t3", "tab":"tb1", "cwd":null}
        ]),
    );
    values.insert("terminals".into(), json!([
        {"address":"t1", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "foreground":{"argv":["pwsh"]}, "program":shell},
        {"address":"t2", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"live", "program":agent},
        {"address":"t3", "argv":["claude"], "labels":{"h0x.agent":"claude"}, "state":"exited", "program":agent}
    ]));
    let argv = json!(["claude", "--resume", "x"]);
    let host = sessions_host(
        &[
            ("list", session_list()),
            ("resume", core_ok(json!({"argv":argv}))),
        ],
        &[],
    );
    let steps = [("sessions-resume-all", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/sessions",
        values.clone(),
        &host,
        &steps,
        150,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        runs(&host),
        vec![
            json!(["pane.split", {"direction":"right", "pane":"p1", "argv":argv}]),
            json!(["pane.close", {"pane":"p1"}]),
            json!(["pane.split", {"direction":"right", "pane":"p3", "argv":argv}]),
            json!(["pane.close", {"pane":"p3"}]),
        ]
    );
    // (The fixture's new terminals report no program, so it would offer the button again: not asserted.)
    assert!(
        !picked(&host.borrow().effects, &["notify"])
            .iter()
            .any(|n| n[1][0]["level"] == "error"),
        "{:?}",
        host.borrow().effects
    );

    // The core refuses every resume: each stopped pane still gives way, to its agent started fresh, once.
    let host = sessions_host(
        &[
            ("list", session_list()),
            ("resume", core_error("unsupported")),
        ],
        &[],
    );
    let steps = [("sessions-resume-all", "click")];
    let trees = press_sessions(cx, &staged, "mods/sessions", values, &host, &steps, 150);
    pressed(trees.last().unwrap(), &steps);
    let fresh = json!(["claude"]);
    assert_eq!(
        runs(&host),
        vec![
            json!(["pane.split", {"direction":"right", "pane":"p1", "argv":fresh}]),
            json!(["pane.close", {"pane":"p1"}]),
            json!(["pane.split", {"direction":"right", "pane":"p3", "argv":fresh}]),
            json!(["pane.close", {"pane":"p3"}]),
        ]
    );
}

// ---- workspaces ----

#[gpui::test]
fn workspaces_delete_and_save_over_ask_a_second_click_and_another_question_resets_the_first(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let items = [
        ws_item("w1", "Alpha", "/fixture/project", one_tab("/x")),
        ws_item("w2", "Beta", "/fixture/project", one_tab("/x")),
    ];
    let host = sessions_host(
        &[("list", session_list())],
        &[("workspaces", ws_store(&items))],
    );
    let steps = [
        ("ws-del-w1", "click"),
        ("ws-over-w1", "click"), // the second question replaces the first: nothing deleted
        ("ws-del-w2", "click"),
        ("ws-del-w2", "click"), // asked and confirmed: w2 goes
        ("ws-over-w1", "click"),
        ("ws-over-w1", "click"), // asked and confirmed: w1 is saved over
    ];
    let values = layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
    let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
    let tree = trees.last().unwrap();
    assert_eq!(
        pressed(tree, &steps),
        6,
        "every link press is its own, not the row's restore"
    );
    assert!(
        trees.iter().any(|t| t.contains("Delete?")) && trees.iter().any(|t| t.contains("Replace?")),
        "each asks first"
    );
    let ids: Vec<Value> = stored_items(&host)
        .iter()
        .map(|w| w["id"].clone())
        .collect();
    assert_eq!(ids, [json!("w1")], "only the confirmed delete happened");
    assert_eq!(toasts(&host), vec![json!("Saved “Alpha”")]);
    assert!(!closed(&host), "the dialog stays open");
    assert!(
        !run_names(&host).contains(&"space.new".to_owned()),
        "no restore ran"
    );
}

#[gpui::test]
fn workspaces_new_asks_a_name_cancel_goes_back_and_save_uses_the_space_name_or_says_nothing_to_save(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let steps = [
        ("ws-new", "click"),
        ("ws-name-cancel", "click"),
        ("ws-new", "click"),
        ("ws-name-save", "click"),
    ];
    let host = sessions_host(&[("list", session_list())], &[]);
    let values = layout_values(Value::Null, "/fixture/project", "linux", "/fixture/project");
    let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
    let tree = trees.last().unwrap();
    assert_eq!(pressed(tree, &steps), 4);
    assert!(
        trees.iter().any(|t| t.contains("\"ws-name-save\"")
            && t.contains("\"ws-name-cancel\"")
            && !t.contains("\"ws-new\"")),
        "New… asks for a name"
    );
    let items = stored_items(&host);
    assert_eq!(
        items.iter().map(|w| w["name"].clone()).collect::<Vec<_>>(),
        [json!("Here")],
        "an empty name takes the space's"
    );
    assert_eq!(toasts(&host), vec![json!("Saved “Here”")]);
    assert!(
        tree.contains("\"ws-new\"") && !tree.contains("\"ws-name-save\""),
        "{tree}"
    );

    // No space has a terminal: nothing is saved, and the toast says why.
    let host = sessions_host(&[("list", session_list())], &[]);
    let steps = [("ws-new", "click"), ("ws-name-save", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/workspaces",
        sessions_values(Value::Null, "/fixture/project", "linux"),
        &host,
        &steps,
        150,
    );
    pressed(trees.last().unwrap(), &steps);
    assert!(stored_items(&host).is_empty());
    assert_eq!(toasts(&host), vec![json!("Nothing to save")]);
}

#[gpui::test]
fn workspaces_a_row_click_restores_it_and_closes_the_dialog_and_a_machine_away_is_said(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let away = ws_on(
        "w1",
        "Away",
        json!("gone"),
        "Remote",
        "/srv/x",
        one_tab("/srv/x"),
    );
    let host = sessions_host(
        &[("list", session_list())],
        &[("workspaces", ws_store(&[away]))],
    );
    let steps = [("ws-row-w1", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/workspaces",
        sessions_values(Value::Null, "/fixture/project", "linux"),
        &host,
        &steps,
        500,
    );
    pressed(trees.last().unwrap(), &steps);
    let said = notes(&host);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["title"],
        json!("Couldn't restore “Away”"),
        "{said:?}"
    );
    assert!(
        said[0]["body"]
            .as_str()
            .unwrap_or_default()
            .contains("gone isn't connected: 1 space skipped"),
        "{said:?}"
    );
    assert!(closed(&host), "the dialog closes when it is done");
    assert!(!run_names(&host).contains(&"space.new".to_owned()));

    let mine = ws_item("w2", "Mine", "/fixture/other", one_tab("/fixture/other"));
    let host = sessions_host(
        &[("list", session_list())],
        &[("workspaces", ws_store(&[mine]))],
    );
    let steps = [("ws-row-w2", "click")];
    let trees = press_sessions(
        cx,
        &staged,
        "mods/workspaces",
        sessions_values(Value::Null, "/fixture/project", "linux"),
        &host,
        &steps,
        2500,
    );
    pressed(trees.last().unwrap(), &steps);
    assert!(
        run_names(&host).contains(&"space.new".to_owned()),
        "{:?}",
        runs(&host)
    );
    let said = toasts(&host);
    assert!(
        said.len() == 1
            && said[0]
                .as_str()
                .is_some_and(|t| t.starts_with("Restored “Mine”")),
        "{said:?}"
    );
    assert!(closed(&host));
}

#[gpui::test]
fn workspaces_a_row_click_lists_what_can_start_in_full_and_only_open_starts_it(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long: Vec<String> = (0..60).map(|i| format!("--option-{i}=value")).collect();
    let program = [vec!["serve".to_owned()], long].concat();
    let wrapper = ["zsh", "-ic", "\"$@\"; exec \"$0\" -i", "zsh"].map(str::to_owned);
    let wrapped = [&wrapper[..], &program[..]].concat();
    let resume = json!(["claude", "--resume", "a1"]);
    let mut item = ws_item(
        "w1",
        "Work",
        "/fixture/other",
        json!([
            {"name":"", "root":{"agent":"claude", "session":"a1", "argv":["claude"], "cwd":"/fixture/other"}},
            {"name":"", "root":{"cwd":"/fixture/other"}}
        ]),
    );
    let far = ws_on(
        "w2",
        "Far",
        json!("cloud"),
        "Far",
        "/srv/my app",
        json!([{"name":"", "root":{"cwd":"/srv/my app", "argv":wrapped, "shell":false}}]),
    );
    item["spaces"]
        .as_array_mut()
        .unwrap()
        .push(far["spaces"][0].clone());
    let store = ws_store(&[item]);
    let shown = [
        "This computer · /fixture/other · claude".to_owned(),
        "claude --resume a1".to_owned(),
        "cloud · /srv/my app".to_owned(),
        program.join(" "),
    ];
    let cases: [(&[(&str, &str)], bool); 3] = [
        (&[("ws-row-w1", "click")], false),
        (&[("ws-row-w1", "click"), ("ws-cancel", "click")], false),
        (&[("ws-row-w1", "click"), ("ws-start", "click")], true),
    ];
    for (steps, starts) in cases {
        let mut values = sessions_values(Value::Null, "/fixture/project", "linux");
        with_cloud(&mut values);
        let host = sessions_host(
            &[("resume", core_ok(json!({"argv":resume})))],
            &[("workspaces", store.clone())],
        );
        let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, steps, 500);
        let last = trees.last().unwrap();
        pressed(last, steps);
        let list = trees
            .iter()
            .find(|t| !listed(t).is_empty())
            .expect("the list is shown");
        assert_eq!(listed(list), shown, "{steps:?}");
        assert!(
            list.contains("\"ws-start\"") && !list.contains("\"ws-row-w1\""),
            "{list}"
        );
        for text in &shown {
            let line = holder(list, text);
            assert!(
                [".truncate", ".line_clamp", "nowrap", ".overflow_hidden"]
                    .iter()
                    .all(|cut| !line.contains(cut)),
                "nothing is cut: {line}"
            );
        }
        let asked = |host: &Rc<RefCell<super::render_tests::SessionsHost>>| {
            let h = host.borrow();
            h.cores.iter().filter(|a| a[1] == "resume").count()
        };
        assert_eq!(asked(&host), 1, "{steps:?}: asked once, not again on Open");
        if starts {
            assert_eq!(started(&host), [resume.clone(), json!(program)]);
            assert_eq!(toasts(&host), vec![json!("Restored “Work”")]);
            assert!(closed(&host));
        } else {
            let h = host.borrow();
            assert!(h.effects.is_empty(), "{steps:?}: {:?}", h.effects);
            assert_eq!(h.shared["workspaces"], store, "{steps:?}");
            assert_eq!(
                last.contains("\"ws-row-w1\""),
                steps.len() == 2,
                "{steps:?}: Cancel goes back to the rows"
            );
        }
    }
}

#[gpui::test]
fn workspaces_cancel_leaves_looking_and_a_late_answer_shows_no_list(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let agent = json!([{"name":"", "root":{"agent":"claude", "session":"a1", "argv":["claude"], "cwd":"/a"}}]);
    let store = ws_store(&[ws_item("w1", "Work", "/a", agent)]);
    let host = sessions_host(&[], &[("workspaces", store.clone())]);
    let reply = core_ok(json!({"argv":["claude", "--resume", "a1"]}));
    let values = sessions_values(Value::Null, "/a", "linux");
    let (module, open) = slow_core(values, &host, reply);
    let steps = [("ws-row-w1", "click"), ("ws-cancel", "click")];
    let policy = policy(&staged, module);
    let mut clicking = Clicking::new(cx, &staged, "mods/workspaces", policy, &steps);
    let before = clicking.renders(cx, 6, 150);
    assert!(
        before.iter().any(|t| t.contains("Looking\u{2026}")),
        "it says what it waits for"
    );
    pressed(before.last().unwrap(), &steps);
    open.close();
    clicking.renders(cx, 4, 150);
    let last = clicking.finish(cx);
    assert!(
        listed(&last).is_empty()
            && last.contains("\"ws-row-w1\"")
            && !last.contains("Looking\u{2026}"),
        "{last}"
    );
    let h = host.borrow();
    assert!(h.effects.is_empty(), "{:?}", h.effects);
    assert_eq!(h.shared["workspaces"], store);
}

#[gpui::test]
fn workspaces_save_this_tab_keeps_only_the_shown_tab_and_opens_again_through_the_list(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let steps = [("ws-new-tab", "click"), ("ws-name-save", "click")];
    let tabs = saved_tabs("/fixture/project");
    // An empty name is the tab's; a tab without one is called after its space.
    for (machine, shown, name, tab) in [
        (Value::Null, "tb1", "Agents", &tabs[0]),
        (json!("cloud"), "tb2", "Here", &tabs[1]),
    ] {
        let host = sessions_host(&[("list", session_list())], &[]);
        let values = shown_tab_values(machine.clone(), shown);
        let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
        pressed(trees.last().unwrap(), &steps);
        assert_eq!(host.borrow().shared["workspaces"]["version"], json!(2));
        assert_eq!(toasts(&host), vec![json!(format!("Saved “{name}”"))]);
        let items = stored_items(&host);
        assert_eq!(items.len(), 1, "{shown}");
        let mut item = items[0].clone();
        for key in ["id", "created", "saved"] {
            assert!(item.as_object_mut().unwrap().remove(key).is_some(), "{key}");
        }
        let space = json!({"name":"Here", "machine":machine, "folder":"/fixture/project", "activeTab":0, "tabs":[tab]});
        assert_eq!(
            item,
            json!({"name":name, "active":0, "spaces":[space]}),
            "{shown}: one space, one tab, no other field"
        );
        if shown == "tb1" {
            let resume = json!(["claude", "--resume", "a2"]);
            let host = sessions_host(&[("resume", core_ok(json!({"argv":resume})))], &[]);
            let values = sessions_values(Value::Null, "/fixture/project", "linux");
            let (list, _) = list_then_open(cx, &staged, values, &host, &items[0], |_| {});
            let agent = [
                "This computer · /fixture/project · claude",
                "claude --resume a2",
            ];
            assert_eq!(list, [agent, agent].concat());
            assert_eq!(
                run_names(&host),
                [
                    "tab.new",
                    "pane.split",
                    "pane.split",
                    "tab.select",
                    "space.select"
                ]
            );
        }
    }

    // Only a mod is in the tab.
    let host = sessions_host(&[("list", session_list())], &[]);
    let values = shown_tab_values(Value::Null, "tb3");
    let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
    pressed(trees.last().unwrap(), &steps);
    assert_eq!(toasts(&host), vec![json!("Nothing to save")]);
    assert!(stored_items(&host).is_empty());

    // Cancelled, then New…: the whole window.
    let steps = [
        ("ws-new-tab", "click"),
        ("ws-name-cancel", "click"),
        ("ws-new", "click"),
        ("ws-name-save", "click"),
    ];
    let host = sessions_host(&[("list", session_list())], &[]);
    let values = shown_tab_values(Value::Null, "tb1");
    let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
    pressed(trees.last().unwrap(), &steps);
    let spaces = stored_items(&host)[0]["spaces"].clone();
    assert_eq!(
        (spaces[0]["name"].clone(), spaces[1]["tabs"].clone()),
        (json!("Other"), tabs)
    );
    assert_eq!(toasts(&host), vec![json!("Saved “Here”")]);
}

#[gpui::test]
fn workspaces_save_over_says_the_whole_window_replaces_the_row_while_it_asks(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let says = "Replaces it with the whole window";
    let items = [
        ws_item("w1", "A tab", "/fixture/project", one_tab("/x")),
        ws_item("w2", "Other", "/fixture/project", one_tab("/x")),
    ];
    let host = sessions_host(
        &[("list", session_list())],
        &[("workspaces", ws_store(&items))],
    );
    let steps = [("ws-over-w1", "click"), ("ws-over-w1", "click")];
    let values = shown_tab_values(Value::Null, "tb1");
    let trees = press_sessions(cx, &staged, "mods/workspaces", values, &host, &steps, 150);
    let last = trees.last().unwrap();
    pressed(last, &steps);
    assert!(!trees[0].contains(says) && !last.contains(says), "{last}");
    let asking = trees.iter().find(|t| t.contains("Replace?")).unwrap();
    assert_eq!(asking.matches(says).count(), 1, "only that row: {asking}");
    let saved = stored_items(&host);
    assert_eq!(
        (
            saved[0]["name"].clone(),
            saved[0]["spaces"].as_array().unwrap().len()
        ),
        (json!("A tab"), 2)
    );
    assert_eq!(saved[1], items[1]);
}

// ---- chrome and status bar ----

#[gpui::test]
fn workspace_chrome_header_opens_the_account_menu_and_picker_and_folds_the_sidebar_both_ways(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, want) in [
        (
            "brand",
            json!(["openOverlay", [{"mod":"frame-account","kind":"popup","width":250}]]),
        ),
        ("search", json!(["run", ["mod.open", {"name":"picker"}]])),
    ] {
        let steps = [(id, "down"), (id, "click")];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/workspace-chrome",
            fixture(true, props(), updates("current", "current")),
            &[],
            &[],
            &steps,
        );
        assert_eq!(pressed(trees.last().unwrap(), &steps), 1, "{id}");
        assert_eq!(
            picked(&calls.borrow().effects, &["run", "openOverlay"]),
            [want],
            "{id}"
        );
    }
    for (platform, px, rail) in [
        ("linux", 268.0, 44),
        ("macos", 268.0, 76),
        ("linux", 44.0, 300),
    ] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.get_mut("window").unwrap()["platform"] = json!(platform);
        sidebar(&mut values, px);
        let steps = [("sidebar-toggle", "down"), ("sidebar-toggle", "click")];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/workspace-chrome",
            values,
            &[],
            &[("sidebar.width", json!(300))],
            &steps,
        );
        assert_eq!(pressed(trees.last().unwrap(), &steps), 1, "{platform}/{px}");
        assert_eq!(
            picked(&calls.borrow().effects, &["run"]),
            [json!(["run", ["layout.resize", {"id":"sidebar","px":rail}]])],
            "{platform}/{px}"
        );
        let c = calls.borrow();
        assert_eq!(
            c.shared.get("sidebar.collapsed"),
            Some(&json!(px >= 160.0)),
            "{platform}/{px}"
        );
        if px >= 160.0 {
            assert_eq!(
                c.shared.get("sidebar.width"),
                Some(&json!(px as i64)),
                "the width to come back to"
            );
        }
    }
    // On the macOS rail the traffic lights fill the row: nothing to press there.
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("window").unwrap()["platform"] = json!("macos");
    sidebar(&mut values, 76.0);
    let steps = [("sidebar-toggle", "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/workspace-chrome",
        values,
        &[],
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    assert!(
        !tree.contains("\"sidebar-toggle\"")
            && !tree.contains("\"brand\"")
            && !tree.contains("\"search\""),
        "{tree}"
    );
    assert!(picked(&calls.borrow().effects, &["run", "openOverlay"]).is_empty());
}

// A person's own layout keeps the footer at 69 px: real presses find all three, none cut off.
#[gpui::test]
fn workspace_chrome_footer_shows_report_bug_whole_in_69_px_at_every_width(cx: &mut TestAppContext) {
    use super::render_tests::{FilesMounted, files_wait, todo_press};
    use gpui::{VisualTestContext, point, px, size};
    cx.update(gpui_shell::init);
    for width in [268.0_f32, 200., 160., 76., 44.] {
        let staged = Staged::new();
        std::fs::write(
            staged.0.join("main.js"),
            "import Real from './mods/workspace-chrome/main.js'; export default class Live extends Real {}",
        )
        .unwrap();
        let mut values = fixture(true, json!({"footer":true}), updates("current", "current"));
        sidebar(&mut values, f64::from(width));
        let calls = Rc::new(RefCell::new(Calls::default()));
        gpui_shell::policy::set_default(policy(&staged, module(values, calls.clone())));
        let runtime = ShellRuntime::new_isolated().unwrap();
        let window = cx.add_window(|window, cx| FilesMounted(runtime.try_load(&staged.0, window, cx).unwrap()));
        let mut visual = VisualTestContext::from_window(*window, cx);
        let visual = &mut visual;
        visual.simulate_resize(size(px(width), px(69.)));
        files_wait(visual, 50);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        // For each command: the top, bottom, left and right of the presses that ran it.
        let mut hit: BTreeMap<String, [f32; 4]> = BTreeMap::new();
        for row in 0..23 {
            for column in 0..(width as usize / 4) {
                let (x, y) = (column as f32 * 4. + 2., row as f32 * 3. + 1.);
                calls.borrow_mut().effects.clear();
                todo_press(visual, point(px(x), px(y)), 1);
                visual.run_until_parked();
                if let Some(run) = picked(&calls.borrow().effects, &["run"]).first() {
                    let edge = hit.entry(run[1][0].as_str().unwrap().into()).or_insert([y, y, x, x]);
                    *edge = [edge[0].min(y), edge[1].max(y), edge[2].min(x), edge[3].max(x)];
                }
            }
        }
        let tall = |name: &str| hit.get(name).map_or(0., |e| e[1] - e[0]);
        assert!(tall("app.settings") >= 24. && tall("mod.open") >= 24. && tall("app.feedback") >= 18., "{width}: {hit:?}");
        let (machine, bug) = (hit["mod.open"], hit["app.feedback"]);
        assert!(bug[2] > machine[3], "{width}: right of Add machine: {hit:?}");
        assert!(bug[3] - bug[2] >= if width >= 230. { 60. } else { 12. }, "{width}: {hit:?}");
    }
}

#[gpui::test]
fn workspace_chrome_footer_rows_open_settings_and_add_machine_wide_and_on_the_rail(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (px, app) in [(268.0, "current"), (44.0, "ready")] {
        for (id, want) in [
            ("settings", json!(["run", ["app.settings"]])),
            (
                "machine",
                json!(["run", ["mod.open", {"name":"machine-add"}]]),
            ),
            ("report-bug", json!(["run", ["app.feedback"]])),
        ] {
            let mut values = fixture(true, json!({"footer":true}), updates(app, "current"));
            sidebar(&mut values, px);
            let steps = [(id, "click")];
            let (trees, calls) = press(
                cx,
                &staged,
                "mods/workspace-chrome",
                values,
                &[],
                &[],
                &steps,
            );
            pressed(trees.last().unwrap(), &steps);
            assert_eq!(
                picked(&calls.borrow().effects, &["run", "openOverlay"]),
                [want],
                "{id}/{px}"
            );
        }
    }
}

#[gpui::test]
fn status_bar_palette_hint_opens_the_palette(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for platform in ["linux", "macos", "windows"] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.get_mut("window").unwrap()["platform"] = json!(platform);
        let steps = [("palette", "click"), ("palette", "click")];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/workspace-status",
            values,
            &[],
            &[],
            &steps,
        );
        pressed(trees.last().unwrap(), &steps);
        assert_eq!(
            picked(&calls.borrow().effects, &["run"]),
            [
                json!(["run", ["app.palette"]]),
                json!(["run", ["app.palette"]])
            ],
            "{platform}"
        );
    }
}

// A long branch (agents name theirs after the task) and machine name share the bar with the palette hint: they must
// give way with an ellipsis, and the hint must not be pushed out.
#[gpui::test]
fn status_bar_cuts_a_long_branch_and_machine_and_keeps_the_palette_hint(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let branch = format!(
        "claude/{}",
        "fix-the-restore-of-split-panes-after-a-reboot-".repeat(3)
    );
    let machine = format!("build-{}", "box-".repeat(10));
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("spaces").unwrap()[0]["branch"] = json!(branch);
    values.get_mut("spaces").unwrap()[0]["machine"] = json!(machine);
    let steps = [("palette", "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/workspace-status",
        values,
        &[],
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(
        picked(&calls.borrow().effects, &["run"]),
        [json!(["run", ["app.palette"]])]
    );
    assert!(
        todo_element(tree, "palette")[0].contains(".flex_none"),
        "the hint must not shrink: {tree}"
    );
    for text in [&branch, &machine] {
        let line = holder(tree, text);
        assert!(
            line.contains(".min_w[Number(0.0)]") && line.contains(".truncate"),
            "{text} must give way with an ellipsis: {line}"
        );
    }
}

// ---- files ----

fn files_policy(
    staged: &Staged,
    values: BTreeMap<String, Value>,
    disk: &Rc<RefCell<super::render_tests::FilesDisk>>,
) -> Policy {
    policy(staged, files_module(values, disk.clone()))
}

#[gpui::test]
fn files_panel_rows_open_a_folder_and_a_file_and_back_returns_to_the_open_tree(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[("/fixture/project/src/a.txt", "hello\n")]);
    disk.borrow_mut().listing.insert(
        "/fixture/project".into(),
        vec![('d', "src".into()), ('f', "README.md".into())],
    );
    disk.borrow_mut()
        .listing
        .insert("/fixture/project/src".into(), vec![('f', "a.txt".into())]);
    let steps = [
        ("file-src", "click"),
        ("file-src/a.txt", "click"),
        ("files-back", "click"),
    ];
    let trees = drive(
        cx,
        &staged,
        "mods/files",
        files_policy(&staged, files_values(idle_agent()), &disk),
        &steps,
        150,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    let reads: Vec<Value> = disk.borrow().reads.iter().map(|r| r[0].clone()).collect();
    assert_eq!(
        reads,
        [json!("/fixture/project/src/a.txt")],
        "the file is read once, as text"
    );
    assert!(
        disk.borrow().opens.is_empty(),
        "a text file never goes to the system"
    );
    assert!(
        trees
            .iter()
            .any(|t| t.contains("\"files-back\"") && t.contains("Editor")),
        "the file opened in the editor"
    );
    assert!(
        tree.contains("\"file-src/a.txt\"") && !tree.contains("\"files-back\""),
        "back to the tree, src still open: {tree}"
    );
    assert!(
        todo_element(tree, "file-src")
            .iter()
            .any(|l| l.contains("chevron-down.svg")),
        "{tree}"
    );
}

// Windows root with a space in its name: New Folder lands in the selected folder, the root's name deselects it so
// New File lands in the root, and Collapse All closes every folder and the name row.
#[gpui::test]
fn files_panel_header_tools_create_where_the_selection_is_and_collapse_on_windows(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let root = "C:\\Users\\me\\My Project";
    let disk = files_disk(&[]);
    disk.borrow_mut()
        .listing
        .insert(root.into(), vec![('d', "src".into())]);
    disk.borrow_mut()
        .listing
        .insert(format!("{root}/src"), vec![('f', "a.txt".into())]);
    let steps = [
        ("file-src", "click"),
        ("files-new-folder", "click"),
        ("files-root", "click"),
        ("files-new-file", "click"),
        ("files-collapse", "click"),
    ];
    let trees = drive(
        cx,
        &staged,
        "mods/files",
        files_policy(&staged, files_values_in(root, true), &disk),
        &steps,
        150,
    );
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    let row = |t: &str, pl: &str, kind: &str| {
        t.contains("\"files-new\"")
            && todo_element(t, "files-new")[0].contains(pl)
            && todo_element(t, "files-new")
                .iter()
                .any(|l| l.contains(kind))
    };
    let folder = trees
        .iter()
        .position(|t| row(t, ".pl[Number(26.0)]", "mods/files/folder.svg"))
        .expect("New Folder opens a row inside src");
    let file = trees
        .iter()
        .position(|t| row(t, ".pl[Number(8.0)]", "mods/files/file.svg"))
        .expect("New File opens a row in the root");
    assert!(folder < file, "{folder} < {file}");
    assert!(
        tree.contains("text \"My Project\""),
        "the root's own name: {tree}"
    );
    assert!(
        !tree.contains("\"files-new\"") && !tree.contains("\"file-src/a.txt\""),
        "{tree}"
    );
    assert!(
        files_creates(&disk).is_empty(),
        "nothing is made before a name is given: {:?}",
        files_creates(&disk)
    );
}

#[gpui::test]
fn files_panel_refresh_lists_what_appeared_on_disk(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let disk = files_disk(&[]);
    disk.borrow_mut()
        .listing
        .insert("/fixture/project".into(), vec![('f', "a.txt".into())]);
    let steps = [("files-refresh", "click")];
    let mut clicking = Clicking::new(
        cx,
        &staged,
        "mods/files",
        files_policy(&staged, files_values(idle_agent()), &disk),
        &steps,
    );
    let before = clicking.renders(cx, 1, 150);
    disk.borrow_mut()
        .listing
        .get_mut("/fixture/project")
        .unwrap()
        .push(('f', "b.txt".into()));
    clicking.renders(cx, 3, 150);
    let tree = clicking.finish(cx);
    pressed(&tree, &steps);
    assert!(
        before[0].contains("\"file-a.txt\"") && !before[0].contains("\"file-b.txt\""),
        "{}",
        before[0]
    );
    assert!(tree.contains("\"file-b.txt\""), "{tree}");
}

// The open file vanished from disk: "Keep mine" writes the editor's text back over nothing; "Reload" takes the disk's
// answer and writes nothing.
#[gpui::test]
fn files_panel_conflict_keep_mine_writes_the_editor_text_and_reload_takes_the_disk(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for button in ["files-keep", "files-reload"] {
        let disk = files_disk(&[("/fixture/project/a.txt", "hello\n")]);
        disk.borrow_mut()
            .listing
            .insert("/fixture/project".into(), vec![('f', "a.txt".into())]);
        let mut values = files_values(idle_agent());
        values.insert("layout".into(), panel_layout(false, "files"));
        let steps = [("file-a.txt", "click"), (button, "click")];
        let mut clicking = Clicking::new(
            cx,
            &staged,
            "mods/files",
            files_policy(&staged, values, &disk),
            &steps,
        );
        clicking.renders(cx, 4, 150);
        disk.borrow_mut().files.remove("/fixture/project/a.txt");
        // The panel looks at the disk again on its 10 s tick.
        let trees = clicking.renders(cx, 14, 1000);
        let tree = clicking.finish(cx);
        pressed(&tree, &steps);
        assert!(
            trees.iter().any(|t| t.contains("Changed on disk")
                && t.contains("\"files-keep\"")
                && t.contains("\"files-reload\"")),
            "{button}: the conflict bar"
        );
        assert!(!tree.contains("Changed on disk"), "{button}: {tree}");
        let writes = disk.borrow().writes.clone();
        if button == "files-keep" {
            assert_eq!(
                writes,
                [(
                    "/fixture/project/a.txt".to_owned(),
                    "hello\n".to_owned(),
                    Value::Null
                )],
                "over what the disk has: nothing"
            );
        } else {
            assert!(writes.is_empty(), "{writes:?}");
            assert!(tree.contains("This file is no longer available"), "{tree}");
        }
    }
}

// ---- changes ----

#[gpui::test]
fn changes_rows_open_and_close_their_diff_and_the_message_box_keeps_its_press(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let deep = format!(
        "{}/name-{}.rs",
        "very-long-folder".repeat(8),
        "x".repeat(60)
    );
    let status = format!(" M a.txt\0 M src/b.txt\0 M {deep}\0");
    let replies = [
        (
            "git rev-parse --show-toplevel",
            git_ok("/fixture/project\n"),
        ),
        ("git status", git_ok(&status)),
        ("git rev-parse --verify HEAD", git_ok("abc\n")),
        ("git symbolic-ref", git_ok("main\n")),
        ("git rev-parse -q --verify MERGE_HEAD", git_ok("")),
        ("git remote", git_ok("")),
        ("git diff", git_ok("1\t2\ta.txt\0")),
        (
            "git diff HEAD --no-ext-diff --no-textconv --no-color -- src/b.txt",
            git_ok("@@ -1 +1 @@\n-old\n+new\n"),
        ),
    ];
    let steps = [
        ("change-src/b.txt", "click"),
        ("change-src/b.txt", "click"),
        ("commit-message", "down"),
    ];
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/changes",
        fixture(true, props(), updates("current", "current")),
        &replies,
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    assert_eq!(pressed(tree, &steps), 1, "the message box keeps its press");
    let execs: Vec<String> = calls.borrow().execs.iter().map(|a| a.join(" ")).collect();
    assert_eq!(
        execs.iter().filter(|a| a.ends_with("-- src/b.txt")).count(),
        1,
        "picked once, diffed once: {execs:?}"
    );
    // Nothing was committed, so every git call was a background read.
    let options = calls.borrow().exec_options.clone();
    assert_eq!(options.len(), execs.len());
    assert!(
        options.iter().all(|o| o["readOnly"] == json!(true)),
        "{execs:?} {options:?}"
    );
    let unpicked = todo_element(&trees[0], "change-src/b.txt")[0].clone();
    assert!(
        trees
            .iter()
            .any(|t| todo_element(t, "change-src/b.txt")[0] != unpicked),
        "the picked row is marked"
    );
    assert!(
        tree.contains("Select a file to view its changes"),
        "a second press closes it: {tree}"
    );
    assert!(
        !execs
            .iter()
            .any(|a| a.contains(" add ") || a.contains(" commit ")),
        "{execs:?}"
    );
    // The long path: its folder is cut first, the name keeps up to 260 px, both with an ellipsis.
    let (folder, name) = deep.rsplit_once('/').unwrap();
    assert!(
        holder(tree, &format!("{folder}/")).contains(".truncate"),
        "{tree}"
    );
    let line = holder(tree, name);
    assert!(
        line.contains(".max_w[Number(260.0)]")
            && line.contains(".min_w[Number(0.0)]")
            && line.contains(".truncate"),
        "{line}"
    );
}

// The Commit button is the person's own act: plain git, with the project's hooks and filters.
#[gpui::test]
fn changes_commit_runs_plain_git_and_only_the_reads_around_it_are_read_only(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(
        &staged,
        "mods/changes",
        "export default class Probe extends Real { commit(cx) { this.message = ' fix it '; super.commit(cx); } }",
    );
    let replies = [
        ("git rev-parse --show-toplevel", git_ok("/r\n")),
        ("git rev-parse --verify HEAD", git_ok("abc\n")),
        ("git status", git_ok(" M a.txt\0")),
        ("git symbolic-ref", git_ok("main\n")),
        ("git rev-parse -q --verify MERGE_HEAD", git_ok("")),
        ("git remote", git_ok("")),
        ("git diff", git_ok("1\t2\ta.txt\0")),
        ("git add", git_ok("")),
        ("git commit", git_ok("")),
    ];
    let steps = [("commit", "click")];
    let (trees, calls) = press(
        cx,
        &staged,
        "probe",
        fixture(true, props(), updates("current", "current")),
        &replies,
        &[],
        &steps,
    );
    pressed(trees.last().unwrap(), &steps);
    let c = calls.borrow();
    assert_eq!(c.execs.len(), c.exec_options.len());
    let (reads, writes): (Vec<_>, Vec<_>) = c
        .execs
        .iter()
        .zip(&c.exec_options)
        .partition(|(_, options)| options["readOnly"] == json!(true));
    let writes: Vec<(String, &Value)> = writes
        .into_iter()
        .map(|(args, options)| (args.join(" "), &options["cwd"]))
        .collect();
    let root = json!("/r");
    assert_eq!(
        writes,
        [
            ("git add -A".to_owned(), &root),
            ("git commit -m fix it".to_owned(), &root)
        ]
    );
    assert!(
        reads.iter().filter(|(args, _)| args[1] == "status").count() >= 2,
        "read before and after: {reads:?}"
    );
}

#[gpui::test]
fn files_and_spaces_panels_ask_git_only_with_read_only(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let replies = [
        (
            "git rev-parse --path-format=absolute --show-toplevel",
            git_ok("/fixture/project\n"),
        ),
        (
            "git rev-parse --path-format=absolute --git-common-dir",
            git_ok("/fixture/project/.git\n"),
        ),
        ("git symbolic-ref", git_ok("refs/heads/main\n")),
        ("git rev-list", git_ok("1\t2\n")),
    ];
    let mut values = fixture(false, props(), updates("current", "current"));
    values.insert(
        "spaces".into(),
        json!([
            space("s1", "Local", Value::Null, true),
            space("s2", "Remote", json!("remote"), false)
        ]),
    );
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls
        .borrow_mut()
        .replies
        .extend(replies.map(|(k, v)| (k.to_owned(), v)));
    let policy_spaces = policy(&staged, module(values, calls.clone()));
    // The list first looks at its spaces' git half a second after it starts.
    drive(cx, &staged, "mods/spaces", policy_spaces, &[], 600);
    let c = calls.borrow();
    assert!(c.unexpected.is_empty(), "{:?}", c.unexpected);
    assert_eq!(c.execs.len(), c.exec_options.len());
    for on in [Value::Null, json!("remote")] {
        for sub in ["rev-parse", "symbolic-ref", "rev-list"] {
            assert!(
                c.execs
                    .iter()
                    .zip(&c.exec_options)
                    .any(|(args, options)| args[1] == sub && options["on"] == on),
                "{sub} on {on}: {:?} {:?}",
                c.execs,
                c.exec_options
            );
        }
    }
    for (args, options) in c.execs.iter().zip(&c.exec_options) {
        assert_eq!(options["readOnly"], json!(true), "{args:?}");
    }

    for on in [Value::Null, json!("remote")] {
        let disk = files_disk(&[]);
        let mut values = files_values(idle_agent());
        values.insert("layout".into(), panel_layout(false, "files"));
        values.get_mut("spaces").unwrap()[0]["machine"] = on.clone();
        let policy = files_policy(&staged, values, &disk);
        drive(cx, &staged, "mods/files", policy, &[], 150);
        let disk = disk.borrow();
        let git: Vec<_> = disk.execs.iter().filter(|e| e.0 == "git").collect();
        for sub in ["rev-parse", "status"] {
            assert!(
                git.iter().any(|e| e.1[0] == sub && e.2["on"] == on),
                "{sub} on {on}: {git:?}"
            );
        }
        for call in git {
            assert_eq!(call.2["readOnly"], json!(true), "{call:?}");
        }
    }
}

// A repository on `main` with nothing changed, then `more`.
fn git_replies(more: &[(&'static str, Value)]) -> Vec<(&'static str, Value)> {
    let mut replies = vec![
        ("git rev-parse --show-toplevel", git_ok("/fixture/project\n")),
        ("git rev-parse --verify HEAD", git_ok("abc\n")),
        ("git status", git_ok("")),
        ("git symbolic-ref", git_ok("main\n")),
        ("git rev-parse -q --verify MERGE_HEAD", git_ok("")),
        ("git remote", git_ok("")),
        ("git diff", git_ok("")),
        ("git for-each-ref", git_ok("refs/heads/main\0\0\0/fixture/project\02\0\nrefs/heads/topic\0\0\0\01\0\n")),
    ];
    replies.extend_from_slice(more);
    replies
}

// The panel pressed through `steps`: the last tree, and every git call with whether it was a background read.
fn press_changes(cx: &mut TestAppContext, replies: &[(&str, Value)], steps: &[(&str, &str)]) -> (String, Vec<(String, bool)>) {
    let staged = Staged::new();
    let (trees, calls) = press(cx, &staged, "mods/changes", fixture(true, props(), updates("current", "current")), replies, &[], steps);
    let tree = trees.last().unwrap().clone();
    pressed(&tree, steps);
    let c = calls.borrow();
    let execs = c.execs.iter().zip(&c.exec_options).map(|(a, o)| (a.join(" "), o["readOnly"] == json!(true))).collect();
    (tree, execs)
}

#[gpui::test]
fn changes_branch_list_switches_with_plain_git(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[("git checkout", git_ok(""))]);
    let (_, execs) = press_changes(cx, &replies, &[("branch-button", "click"), ("branch-topic", "click")]);
    let writes: Vec<&str> = execs.iter().filter(|(_, read)| !read).map(|(a, _)| a.as_str()).collect();
    assert_eq!(writes, ["git checkout topic --"]);
}

#[gpui::test]
fn changes_unmerged_delete_asks_twice_and_says_why_git_refused(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[("git branch -d", json!({"code":1, "stdout":"", "stderr":"error: the branch 'topic' is not fully merged\nhint: If you are sure you want to delete it, run 'git branch -D topic'\n"}))]);
    let steps = [("branch-button", "click"), ("branch-more-topic", "click"), ("branch-delete", "click"), ("branch-delete", "click")];
    let (tree, execs) = press_changes(cx, &replies, &steps);
    let writes: Vec<&str> = execs.iter().filter(|(_, read)| !read).map(|(a, _)| a.as_str()).collect();
    assert_eq!(writes, ["git branch -d -- topic"]);
    assert!(tree.contains("was not deleted") && !tree.contains("branch -D"), "{tree}");
}

#[gpui::test]
fn changes_folder_without_git_offers_to_start_it(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let none = json!({"code":128, "stdout":"", "stderr":"fatal: not a git repository (or any of the parent directories): .git\n"});
    let replies = [("git rev-parse --show-toplevel", none), ("git init", git_ok(""))];
    let (tree, execs) = press_changes(cx, &replies, &[("start-version-control", "click")]);
    assert!(tree.contains("This folder has no version history yet."), "{tree}");
    let writes: Vec<&str> = execs.iter().filter(|(_, read)| !read).map(|(a, _)| a.as_str()).collect();
    assert_eq!(writes, ["git init"]);
}

#[gpui::test]
fn changes_history_row_shows_its_commit_and_loads_its_diff(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[
        ("git log -n51", git_ok("abc123\0Ann\01700000000\0HEAD -> main, tag: v1\0p1\0Fix the thing\0\n")),
        ("git for-each-ref --count=1 --contains", git_ok("")),
        ("git log -1", git_ok("diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1 +1 @@\n-a\n+b\n")),
    ]);
    let (tree, execs) = press_changes(cx, &replies, &[("tab-history", "click"), ("commit-abc123", "click")]);
    assert!(tree.contains("Fix the thing") && tree.contains("v1") && !tree.contains("Select a commit"), "{tree}");
    assert!(execs.contains(&("git log -1 -p -m --first-parent --format= --no-color abc123 --".to_owned(), true)), "{execs:?}");
    assert!(execs.iter().all(|(_, read)| *read), "{execs:?}");
}

fn writes(execs: &[(String, bool)]) -> Vec<&str> {
    execs.iter().filter(|(_, read)| !read).map(|(a, _)| a.as_str()).collect()
}

#[gpui::test]
fn changes_commit_of_ticked_files_names_only_those(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(
        &staged,
        "mods/changes",
        "export default class Probe extends Real { commit(cx) { this.message = 'fix it'; super.commit(cx); } }",
    );
    let replies = git_replies(&[("git status", git_ok(" M a.txt\0 M b.txt\0")), ("git --literal-pathspecs", git_ok(""))]);
    let steps = [("tick-b.txt", "click"), ("commit", "click")];
    let (trees, calls) = press(cx, &staged, "probe", fixture(true, props(), updates("current", "current")), &replies, &[], &steps);
    pressed(trees.last().unwrap(), &steps);
    let c = calls.borrow();
    let sent: Vec<String> = c.execs.iter().zip(&c.exec_options).filter(|(_, o)| o["readOnly"] != json!(true)).map(|(a, _)| a.join(" ")).collect();
    assert_eq!(sent, ["git --literal-pathspecs add -A -- a.txt", "git --literal-pathspecs commit -m fix it --only -- a.txt"]);
    assert!(trees.iter().any(|t| t.contains("Commit 1")), "the count is on the button");
}

#[gpui::test]
fn changes_discard_asks_first_and_names_the_file(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[("git status", git_ok(" M a.txt\0?? new.txt\0")), ("git --literal-pathspecs", git_ok(""))]);
    let (tree, execs) = press_changes(cx, &replies, &[("discard-a.txt", "click")]);
    assert!(tree.contains("Throw away your changes in a.txt?") && !tree.contains("discard-new.txt"), "{tree}");
    assert!(writes(&execs).is_empty(), "{execs:?}");
    let (_, execs) = press_changes(cx, &replies, &[("discard-a.txt", "click"), ("ask-yes", "click")]);
    assert_eq!(writes(&execs), ["git --literal-pathspecs checkout HEAD -- a.txt"]);
}

#[gpui::test]
fn changes_send_is_a_plain_push_that_cannot_wait_in_a_terminal(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[
        ("git remote", git_ok("origin\n")),
        ("git for-each-ref --format=%(upstream:short)", git_ok("origin/main\0origin\0[ahead 2]\n")),
        ("git -c alias.h0x-quiet=", git_ok("")),
    ]);
    let (tree, execs) = press_changes(cx, &replies, &[("send", "click")]);
    assert!(tree.contains("2 to send"), "{tree}");
    let sent = writes(&execs);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].contains("GIT_TERMINAL_PROMPT=0") && sent[0].ends_with(" h0x-quiet push origin refs/heads/main:refs/heads/main") && !sent[0].contains("--force"), "{sent:?}");
}

#[gpui::test]
fn changes_unfinished_merge_is_cancelled_only_after_asking(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let replies = git_replies(&[("git rev-parse -q --verify MERGE_HEAD", git_ok("abc\n")), ("git merge", git_ok(""))]);
    let (tree, execs) = press_changes(cx, &replies, &[("cancel-merge", "click")]);
    assert!(tree.contains("A merge is not finished") && writes(&execs).is_empty(), "{tree} {execs:?}");
    let (_, execs) = press_changes(cx, &replies, &[("cancel-merge", "click"), ("ask-yes", "click")]);
    assert_eq!(writes(&execs), ["git merge --abort"]);
}

// Each case ends with no git write: answered with Keep, or refused with a reason.
#[gpui::test]
fn changes_refusals_and_keep_write_nothing(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let marked = git_ok("a.txt\0");
    let cases: [(&str, Value, &[(&str, &str)], &str); 5] = [
        (" M a.txt\0", Value::Null, &[("discard-a.txt", "click"), ("ask-no", "click")], "Commit 1"),
        (" M a.txt\0 M b.txt\0", Value::Null, &[("tick-all", "click"), ("commit", "click")], "Tick at least one file to commit."),
        ("UU a.txt\0", marked.clone(), &[("commit", "click")], "a.txt still has conflict marks"),
        ("DU a.txt\0", marked, &[("commit", "click")], "a.txt still has conflict marks"),
        ("UU a.txt\0", json!({"code":128, "stdout":"", "stderr":"fatal: no grep\n"}), &[("commit", "click")], "Could not look for conflict marks: fatal: no grep"),
    ];
    for (status, grep, steps, want) in cases {
        let staged = Staged::new();
        write_probe(&staged, "mods/changes", "export default class Probe extends Real { commit(cx) { this.message = 'x'; super.commit(cx); } }");
        let replies = git_replies(&[("git status", git_ok(status)), ("git --literal-pathspecs grep", grep)]);
        let (trees, calls) = press(cx, &staged, "probe", fixture(true, props(), updates("current", "current")), &replies, &[], steps);
        let tree = trees.last().unwrap();
        pressed(tree, steps);
        assert!(tree.contains(want) && !tree.contains("ask-yes"), "{steps:?} {tree}");
        for (args, options) in calls.borrow().execs.iter().zip(&calls.borrow().exec_options) {
            assert!(options["readOnly"] == json!(true) || args.contains(&"grep".to_owned()), "{steps:?}: {args:?}");
        }
    }
}

// A link the panel does not use reaches no git call, and its secret is not shown.
#[gpui::test]
fn changes_connect_refuses_a_link_with_a_secret_or_another_program(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    for link in ["https://me:hunter2@host/p", "https://ghp_hunter2@github.com/p", "ext::sh -c hunter2", "file:///hunter2", "-hunter2", "https://host/a hunter2", r"C:\hunter2"] {
        let staged = Staged::new();
        write_probe(&staged, "mods/changes", &format!("export default class Probe extends Real {{ connect(cx) {{ this.link.set_value({}); super.connect(cx); this.link.set_value(''); }} }}", json!(link)));
        let steps = [("connect", "click"), ("link-save", "click")];
        let (trees, calls) = press(cx, &staged, "probe", fixture(true, props(), updates("current", "current")), &git_replies(&[]), &[], &steps);
        let tree = trees.last().unwrap();
        pressed(tree, &steps);
        assert!(tree.contains("Paste") && !tree.contains("hunter2"), "{link}: {tree}");
        assert!(calls.borrow().exec_options.iter().all(|o| o["readOnly"] == json!(true)), "{link}: {:?}", calls.borrow().execs);
    }
}

// The space on "remote": its home folder is asked from it, and no call runs on this computer.
#[gpui::test]
fn changes_on_another_computer_asks_it_for_its_home_and_starts_git_there(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let none = json!({"code":128, "stdout":"", "stderr":"fatal: not a git repository (or any of the parent directories): .git\n"});
    for (folder, start) in [(r"C:\Users\Me", false), (r"c:\users\me\", false), (r"D:\", false), (r"C:\Users\Me\project", true)] {
        let staged = Staged::new();
        let mut values = fixture(true, props(), updates("current", "current"));
        values.get_mut("spaces").unwrap()[0]["machine"] = json!("remote");
        values.get_mut("panes").unwrap()[0]["cwd"] = json!(folder);
        let replies = [("git rev-parse --show-toplevel", none.clone()), ("git config --type=path", git_ok("C:/Users/Me/\n")), ("git init", git_ok(""))];
        let steps: &[(&str, &str)] = if start { &[("start-version-control", "click")] } else { &[] };
        let (trees, calls) = press(cx, &staged, "mods/changes", values, &replies, &[], steps);
        let tree = trees.last().unwrap();
        pressed(tree, steps);
        assert_eq!(tree.contains("Start version control"), start, "{folder}: {tree}");
        let c = calls.borrow();
        assert_eq!(c.execs.iter().any(|a| a[1] == "init"), start, "{folder}: {:?}", c.execs);
        assert!(c.exec_options.iter().all(|o| o["on"] == json!("remote") && o["cwd"] == json!(folder)), "{folder}: {:?}", c.exec_options);
    }
}

// ---- todo ----

fn press_todo(
    cx: &mut TestAppContext,
    staged: &Staged,
    values: BTreeMap<String, Value>,
    files: &[(&str, &str)],
    steps: &[(&str, &str)],
) -> (Vec<String>, Rc<RefCell<super::render_tests::TodoHost>>) {
    let host = todo_host(files, &[]);
    let trees = drive(
        cx,
        staged,
        "mods/todo",
        todo_policy(staged, values, &host),
        steps,
        150,
    );
    (trees, host)
}

#[gpui::test]
fn todo_list_switcher_opens_switches_closes_and_its_actions_ask_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let files = [
        (TODO_LISTS, TODO_TWO_LISTS),
        (TODO_TASKS, "# Tasks\n- [ ] a\n"),
        (TODO_WORK, TODO_WORK_TEXT),
    ];
    let steps = [("todo-switch", "click"), ("list-work", "click")];
    let (trees, host) = press_todo(cx, &staged, todo_values(), &files, &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert!(
        trees.iter().any(|t| [
            "list-tasks",
            "list-work",
            "list-new",
            "list-rename",
            "list-delete"
        ]
        .iter()
        .all(|id| t.contains(&format!("\"{id}\"")))),
        "the menu"
    );
    assert!(
        todo_element(tree, "todo-switch")
            .iter()
            .any(|l| l.trim() == "text \"Work\""),
        "{tree}"
    );
    assert!(
        tree.contains("text \"ship\"") && !tree.contains("\"list-new\""),
        "{tree}"
    );
    assert!(host.borrow().writes.is_empty() && host.borrow().removes.is_empty());

    for (action, bar) in [("list-new", "New list"), ("list-rename", "Rename")] {
        let steps = [("todo-switch", "click"), (action, "click")];
        let (trees, host) = press_todo(cx, &staged, todo_values(), &files, &steps);
        let tree = trees.last().unwrap();
        pressed(tree, &steps);
        assert!(
            !tree.contains("\"list-new\"") && tree.contains(&format!("text \"{bar}\"")),
            "{action}: {tree}"
        );
        assert!(
            tree.lines().any(|l| l.trim_start().starts_with("Input")),
            "{action}: a name box: {tree}"
        );
        assert!(
            host.borrow().writes.is_empty(),
            "{action}: nothing is written before a name"
        );
    }

    // Delete asks; Cancel keeps everything. Pressing the switcher twice closes the menu.
    let steps = [
        ("todo-switch", "click"),
        ("list-delete", "click"),
        ("todo-del-no", "click"),
        ("todo-switch", "click"),
        ("todo-switch", "click"),
    ];
    let (trees, host) = press_todo(cx, &staged, todo_values(), &files, &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert!(
        trees
            .iter()
            .any(|t| t.contains("Delete “Tasks” and its tasks?")),
        "it asks"
    );
    assert!(
        !tree.contains("Delete “Tasks” and its tasks?") && !tree.contains("\"list-new\""),
        "{tree}"
    );
    let h = host.borrow();
    assert!(
        h.removes.is_empty() && h.writes.is_empty(),
        "{:?} {:?}",
        h.removes,
        h.writes
    );
}

#[gpui::test]
fn todo_completed_head_shows_and_hides_done_tasks_and_add_step_opens_a_step_box(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let files = [
        (TODO_LISTS, "- [Tasks](tasks.md)\n"),
        (TODO_TASKS, "# Tasks\n- [ ] one\n- [x] old\n"),
    ];
    let steps = [("todo-done", "click"), ("todo-done", "click")];
    let (trees, host) = press_todo(cx, &staged, todo_values(), &files, &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert!(
        trees.iter().any(|t| t.contains("\"todo-row-1.\"")
            && todo_element(t, "todo-done")
                .iter()
                .any(|l| l.contains("chevron-down.svg"))),
        "shown once"
    );
    assert!(!tree.contains("\"todo-row-1.\""), "hidden again: {tree}");
    assert!(
        host.borrow().writes.is_empty(),
        "showing done tasks writes nothing"
    );

    let steps = [("todo-fold-0.", "click"), ("todo-addstep-0", "click")];
    let (trees, _) = press_todo(cx, &staged, todo_values(), &files, &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert!(
        todo_element(tree, "todo-addstep-0")
            .iter()
            .any(|l| l.trim_start().starts_with("Input")),
        "a step box: {tree}"
    );
}

#[gpui::test]
fn todo_congratulations_close_closes_and_celebrate_opens_the_confetti_only_when_visible(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let confetti = json!(["openOverlay", [{"mod":"todo","kind":"dialog","frame":"none","modal":true,"width":1,"height":1,"props":{"confetti":true}}]]);
    let close = json!(["closeOverlay", ["o1"]]);
    for (id, visible, want) in [
        ("todo-close", true, vec![close.clone()]),
        ("todo-celebrate", true, vec![close.clone(), confetti]),
        ("todo-celebrate", false, vec![close.clone()]),
    ] {
        let mut values = todo_values();
        values.insert(
            "props".into(),
            json!({"overlay":"o1", "celebrate":"Groceries"}),
        );
        values.insert("windowVisible".into(), json!(visible));
        let steps = [(id, "click")];
        let (trees, host) = press_todo(
            cx,
            &staged,
            values,
            &[
                (TODO_LISTS, "- [Groceries](tasks.md)\n"),
                (TODO_TASKS, "# Groceries\n- [x] a\n"),
            ],
            &steps,
        );
        let tree = trees.last().unwrap();
        pressed(tree, &steps);
        assert!(
            tree.contains("You finished every task in Groceries."),
            "{tree}"
        );
        assert_eq!(
            picked(&host.borrow().effects, &["openOverlay", "closeOverlay"]),
            want,
            "{id}/{visible}"
        );
    }
}

// ---- worktree ----

fn worktrees(list: Value) -> Value {
    core_ok(json!({"default_branch":"main", "worktrees":list}))
}

fn checkout(path: &str, branch: &str, main: bool, dirty: bool) -> Value {
    json!({"path":path,"branch":branch,"main":main,"dirty":dirty,"ahead":2,"behind":0,"integrated":null,"at":0})
}

#[gpui::test]
fn worktree_rows_open_their_space_or_a_new_one_here_and_on_a_windows_machine(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = format!("feature/{}", "a-very-long-branch-name-".repeat(8));
    let local = (
        "s1",
        "worktree list --json -- /fixture/project".to_owned(),
        worktrees(json!([
            checkout("/fixture/project", "main", true, false),
            checkout("/fixture/wt/x", &long, false, false)
        ])),
        json!({"id":"s1"}),
        json!({"folder":"/fixture/wt/x","machine":""}),
    );
    let windows = (
        "s2",
        "worktree list --json --on remote -- C:\\Users\\me\\proj".to_owned(),
        worktrees(json!([
            checkout("C:/Users/me/proj", "main", true, false),
            checkout("C:/Users/me/proj-wt/x", &long, false, false)
        ])),
        json!({"id":"s2"}),
        json!({"folder":"C:/Users/me/proj-wt/x","machine":"remote"}),
    );
    for (space, key, reply, select, new) in [local, windows] {
        for (id, want) in [
            ("wt-0", json!(["run", ["space.select", select.clone()]])),
            ("wt-1", json!(["run", ["space.new", new.clone()]])),
        ] {
            let mut values = fixture(
                true,
                json!({"overlay":"o1","action":"open","space":space}),
                updates("current", "current"),
            );
            values.get_mut("spaces").unwrap()[1]["folder"] = json!("C:\\Users\\me\\proj");
            values.get_mut("panes").unwrap()[1]["cwd"] = json!("C:\\Users\\me\\proj");
            let steps = [(id, "click")];
            let (trees, calls) = press(
                cx,
                &staged,
                "mods/worktree",
                values,
                &[(key.as_str(), reply.clone())],
                &[],
                &steps,
            );
            let tree = trees.last().unwrap();
            pressed(tree, &steps);
            assert_eq!(
                picked(&calls.borrow().effects, &["run", "closeOverlay"]),
                [json!(["closeOverlay", ["o1"]]), want],
                "{space}/{id}"
            );
            let line = holder(tree, &long);
            assert!(
                line.contains(".min_w[Number(0.0)]") && line.contains(".truncate"),
                "{line}"
            );
            assert!(
                !tree.contains("\"wt-merge-0\"") && tree.contains("\"wt-merge-1\""),
                "the main checkout has nothing to merge: {tree}"
            );
        }
    }
}

#[gpui::test]
fn worktree_merge_asks_first_and_outside_git_there_is_nothing_to_press(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let reply = worktrees(json!([
        checkout("/fixture/project", "main", true, false),
        checkout("/fixture/wt/x", "topic", false, true)
    ]));
    let steps = [("wt-merge-1", "click")];
    let values = fixture(
        true,
        json!({"overlay":"o1","action":"open","space":"s1"}),
        updates("current", "current"),
    );
    let (trees, calls) = press(
        cx,
        &staged,
        "mods/worktree",
        values.clone(),
        &[("worktree list --json -- /fixture/project", reply)],
        &[],
        &steps,
    );
    let tree = trees.last().unwrap();
    assert_eq!(pressed(tree, &steps), 1, "the row does not open as well");
    assert!(
        tree.contains("Merge topic into main?")
            && tree.contains("It has uncommitted changes. Commit or stash them first."),
        "{tree}"
    );
    assert!(
        picked(&calls.borrow().effects, &["run", "closeOverlay"]).is_empty(),
        "nothing merged or closed before Enter"
    );
    assert!(
        !calls
            .borrow()
            .cores
            .iter()
            .any(|a| a.get(1).map(String::as_str) == Some("merge"))
    );

    // Not in git (the fixture's answer): no rows to press.
    let steps = [("wt-0", "click")];
    let (trees, calls) = press(cx, &staged, "mods/worktree", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    assert!(
        tree.contains("is not in a git repository") && report(tree).contains("left=wt-0:click"),
        "{tree}"
    );
    assert!(picked(&calls.borrow().effects, &["run", "closeOverlay"]).is_empty());
}

// ---- agents ----

#[gpui::test]
fn agents_sort_menu_rows_store_the_order_and_close_the_menu(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (id, before) in [("priority", "grouped"), ("grouped", "priority")] {
        let values = fixture(
            true,
            json!({"overlay":"o1","sortMenu":true}),
            updates("current", "current"),
        );
        let row = format!("sort-{id}");
        let steps = [(row.as_str(), "click")];
        let (trees, calls) = press(
            cx,
            &staged,
            "mods/agents",
            values,
            &[],
            &[("agents.sort", json!(before))],
            &steps,
        );
        let tree = trees.last().unwrap();
        pressed(tree, &steps);
        assert!(
            todo_element(&trees[0], &format!("sort-{before}"))
                .iter()
                .any(|l| l.contains("check.svg")),
            "the current order is checked"
        );
        assert_eq!(calls.borrow().shared.get("agents.sort"), Some(&json!(id)));
        assert_eq!(
            picked(&calls.borrow().effects, &["closeOverlay"]),
            [json!(["closeOverlay", ["o1"]])]
        );
    }
}

#[gpui::test]
fn agents_panel_rows_focus_pin_fold_peek_sort_and_fold_their_section(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    let long = format!("Remote {}", "space with a very long name ".repeat(8));
    for a in values.get_mut("agents").unwrap().as_array_mut().unwrap() {
        a["program"]["icon"] = json!("icons/pi.svg");
    }
    let name = "a session with a very long name ".repeat(8);
    values.get_mut("agents").unwrap()[1]["space_name"] = json!(long);
    values.get_mut("terminals").unwrap()[1]["name"] = json!(name);
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(
        json!({"address":"k1","name":"helper","title":"helper","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","program":null,"cwd":"/fixture/project"}),
    );
    let steps = [
        ("ag-t1", "click"),
        ("ag-t2", "hover"),
        ("pin-t2", "click"),
        ("fold-t1", "click"),
        ("agent-fold-t1", "click"),
        ("sub-k1", "click"),
        ("ag-sort", "click"),
        ("sec-2", "click"),
    ];
    let (trees, calls) = press(cx, &staged, "mods/agents", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    assert_eq!(
        pressed(tree, &steps),
        3,
        "pin and both folds keep their press from the row"
    );
    assert_eq!(
        picked(&calls.borrow().effects, &["run", "openOverlay"]),
        [
            json!(["run", ["pane.focus", {"pane":"p1"}]]),
            json!(["run", ["terminal.pin", {"terminal":"t2","pinned":true}]]),
            json!(["run", ["terminal.peek", {"terminal":"k1"}]]),
            json!(["openOverlay", [{"mod":"agents","kind":"popup","width":200,"height":140,"props":{"sortMenu":true}}]]),
        ]
    );
    assert!(
        trees
            .iter()
            .any(|t| t.contains("\"ag-t1\"") && !t.contains("\"sub-k1\"")),
        "the fold hid the sub-agent once"
    );
    assert!(
        !tree.contains("\"ag-t1\"") && tree.contains("\"ag-t2\""),
        "the Working section folded: {tree}"
    );
    // The name leads, then the space: both are cut, and the space, which only gets the room left, first.
    let space = format!("\u{b7} {long}");
    assert_eq!(agent_texts(tree, "ag-t2")[..2], [name.as_str(), space.as_str()]);
    for (text, takes_what_is_left) in [(&name, false), (&space, true)] {
        let line = holder(tree, text);
        assert!(
            line.contains(".min_w[Number(0.0)]") && line.contains(".truncate"),
            "{line}"
        );
        assert_eq!(line.contains(".flex_1"), takes_what_is_left, "{line}");
    }
}

#[gpui::test]
fn agents_rail_rows_focus_and_the_unfold_button_brings_the_sidebar_back(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (stored, px) in [(Some(320), 320), (None, 268)] {
        let mut values = fixture(true, props(), updates("current", "current"));
        sidebar(&mut values, 44.0);
        let shared: Vec<(&str, Value)> = stored
            .map(|w| ("sidebar.width", json!(w)))
            .into_iter()
            .collect();
        let steps = [("ag-t2", "click"), ("collapse", "click")];
        let (trees, calls) = press(cx, &staged, "mods/agents", values, &[], &shared, &steps);
        pressed(trees.last().unwrap(), &steps);
        assert_eq!(
            picked(&calls.borrow().effects, &["run"]),
            [
                json!(["run", ["pane.focus", {"pane":"p2"}]]),
                json!(["run", ["layout.resize", {"id":"sidebar","px":px}]]),
            ],
            "{stored:?}"
        );
        assert_eq!(
            calls.borrow().shared.get("sidebar.collapsed"),
            Some(&json!(false))
        );
    }
}

// The lines of the row with `id`, up to the next row of the agents list.
fn agent_row(tree: &str, id: &str) -> String {
    let lines: Vec<&str> = tree.lines().collect();
    let row = |l: &str| l.contains(":id[Str(\"ag-") || l.contains(":id[Str(\"sub-");
    let at = lines
        .iter()
        .position(|l| l.contains(&format!(":id[Str(\"{id}\")]")))
        .unwrap_or_else(|| panic!("no {id}: {tree}"));
    let end = lines[at + 1..].iter().position(|l| row(l)).map_or(lines.len(), |n| at + 1 + n);
    lines[at..end].join("\n")
}

#[gpui::test]
fn agents_rows_show_the_given_name_another_branch_and_the_last_report(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = fixture(true, props(), updates("current", "current"));
    let program = values["agents"][0]["program"].clone();
    let long = "feature/".repeat(40);
    let terminals = values.get_mut("terminals").unwrap().as_array_mut().unwrap();
    terminals[0]["branch"] = json!("main");
    terminals[0]["labels"] = json!({"h0x.name":"My main"});
    let kid = |address: &str, patch: Value| {
        let mut kid = json!({"address":address,"name":"started","title":"own title","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"idle","program":program,"branch":"main"});
        kid.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        kid
    };
    terminals.extend([
        kid("k1", json!({"labels":{"h0x.name":"Given"},"branch":"docs","last_report":{"turn":1,"text":"All 12 tests pass\nnext: docs"}})),
        kid("k2", json!({"labels":{"h0x.name":""},"last_report":{"turn":1,"text":""}})),
        kid("k3", json!({"name":null,"branch":null,"last_report":null})),
        kid("k4", json!({"name":long,"branch":long})),
        kid("k5", json!({"status":null})),
        kid("k6", json!({"status":""})),
    ]);
    terminals.last_mut().unwrap().as_object_mut().unwrap().remove("branch");
    let steps = [("ag-t1", "right"), ("sub-k1", "right")];
    let (trees, calls) = press(cx, &staged, "mods/agents", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    assert_eq!(pressed(tree, &steps), 2);
    let menu = |terminal: &str| json!(["openOverlay", [{"mod":"menu","kind":"popup","width":220,"props":{"tab":"agent","target":{"terminal":terminal}}}]]);
    assert_eq!(picked(&calls.borrow().effects, &["openOverlay", "run"]), [menu("t1"), menu("k1")]);

    assert!(agent_row(tree, "ag-t1").contains("My main"), "{tree}");
    let k1 = agent_row(tree, "sub-k1");
    assert!(k1.contains("text \"Given\"") && !k1.contains("started") && k1.contains("text \"docs\""), "{k1}");
    assert!(k1.lines().next().unwrap().contains(":tooltip[Str(\"All 12 tests pass"), "{k1}");
    // The main session's branch goes without saying; so does one that isn't known.
    let k2 = agent_row(tree, "sub-k2");
    assert!(k2.contains("text \"started\"") && !k2.contains("text \"main\"") && !k2.contains(":tooltip"), "{k2}");
    let k3 = agent_row(tree, "sub-k3");
    assert!(k3.contains("text \"Pi\"") && !k3.contains("text \"main\"") && !k3.contains("text \"null\"") && !k3.contains(":tooltip"), "{k3}");
    let k4 = agent_row(tree, "sub-k4");
    let cut: Vec<&str> = k4.lines().collect();
    let texts: Vec<usize> = (1..cut.len()).filter(|i| cut[*i].contains(&format!("text {long:?}"))).collect();
    assert_eq!(texts.len(), 2, "the name and the branch: {k4}");
    assert!(texts.iter().all(|i| cut[i - 1].contains(".truncate") && cut[i - 1].contains(".min_w[Number(0.0)]")), "{k4}");
    // No state is not the ring of one that has finished.
    for (id, runs) in [("sub-k2", false), ("sub-k5", true), ("sub-k6", true)] {
        assert_eq!(agent_row(tree, id).contains("spinner.svg"), runs, "{id}: {tree}");
    }
}

// The texts of the row with `id`, in order.
fn agent_texts(tree: &str, id: &str) -> Vec<String> {
    agent_row(tree, id)
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("text "))
        .map(|t| serde_json::from_str(t).unwrap_or_else(|_| t.to_owned()))
        .collect()
}

#[gpui::test]
fn agents_main_rows_lead_with_the_given_name_and_the_space_follows(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Payments review ".repeat(20);
    let long = long.trim();
    // t1 is in the space "Local" and t2 in "Remote". `None`: no name was given, the row is as it always was.
    // The first texts of both rows under each order; under a space's header the space goes without saying.
    for (t1, t2, priority, grouped) in [
        (None, None, [["Local", "\u{b7} Build"], ["Remote", "\u{b7} Remote task"]], ["Build", "Remote task"]),
        (Some("My main"), None, [["My main", "\u{b7} Local"], ["Remote", "\u{b7} Remote task"]], ["My main", "Remote task"]),
        (Some("42"), None, [["42", "\u{b7} Local"], ["Remote", "\u{b7} Remote task"]], ["42", "Remote task"]),
        (Some(long), None, [[long, "\u{b7} Local"], ["Remote", "\u{b7} Remote task"]], [long, "Remote task"]),
        (Some("docs"), Some("docs"), [["docs", "\u{b7} Local"], ["docs", "\u{b7} Remote"]], ["docs", "docs"]),
    ] {
        let mut values = fixture(true, props(), updates("current", "current"));
        for (i, name) in [t1, t2].into_iter().enumerate() {
            let terminal = &mut values.get_mut("terminals").unwrap()[i];
            terminal["name"] = Value::Null;
            terminal["labels"] = name.map_or(json!({}), |n| json!({"h0x.name":n}));
        }
        for sort in ["priority", "grouped"] {
            let (trees, _) = press(cx, &staged, "mods/agents", values.clone(), &[], &[("agents.sort", json!(sort))], &[]);
            let tree = trees.last().unwrap();
            for (i, (id, name)) in [("ag-t1", t1), ("ag-t2", t2)].into_iter().enumerate() {
                let texts = agent_texts(tree, id);
                let row = agent_row(tree, id);
                let lead = holder(&row, &texts[0]);
                assert!(lead.contains(".truncate") && lead.contains(".min_w[Number(0.0)]"), "{lead}");
                // A given name has no width of its own to stop at.
                assert_eq!(lead.contains(".max_w["), name.is_none(), "{sort} {id}: {lead}");
                if sort == "priority" {
                    assert_eq!(texts[..2], priority[i], "{id}: {tree}");
                    assert!(holder(&row, &texts[1]).contains(".truncate"), "{row}");
                } else {
                    assert_eq!(texts[0], grouped[i], "{id}: {tree}");
                    assert!(!texts.iter().any(|t| t.starts_with('\u{b7}')), "{id}: {texts:?}");
                }
            }
        }
    }
    // Pinned, it has no space header above it: both, under either order.
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("terminals").unwrap()[0]["labels"] = json!({"h0x.name":"My main"});
    values.get_mut("agents").unwrap()[0]["pinned"] = json!(true);
    for sort in ["priority", "grouped"] {
        let (trees, _) = press(cx, &staged, "mods/agents", values.clone(), &[], &[("agents.sort", json!(sort))], &[]);
        assert_eq!(agent_texts(trees.last().unwrap(), "ag-t1")[..2], ["My main", "\u{b7} Local"], "{sort}");
    }
    // Named like its space: said once.
    values.get_mut("terminals").unwrap()[0]["labels"] = json!({"h0x.name":"Local"});
    for sort in ["priority", "grouped"] {
        let (trees, _) = press(cx, &staged, "mods/agents", values.clone(), &[], &[("agents.sort", json!(sort))], &[]);
        let texts = agent_texts(trees.last().unwrap(), "ag-t1");
        assert!(texts[0] == "Local" && !texts.iter().any(|t| t.starts_with('\u{b7}')), "{sort}: {texts:?}");
    }
}

#[gpui::test]
fn agents_rows_lose_the_activity_word_only_while_they_have_sub_sessions(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    // The words end in an ellipsis; nothing else in the fixture does.
    let words = |tree: &str, id: &str| agent_texts(tree, id).iter().filter(|t| t.ends_with('\u{2026}')).count();
    for sort in ["priority", "grouped"] {
        for status in ["working", "idle"] {
            let mut values = fixture(true, props(), updates("current", "current"));
            let alone = values["terminals"].clone();
            values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"k1","name":"helper","title":"","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":status,"program":null}));
            // The sub-session ends after the first description.
            write_probe(&staged, "mods/agents", &format!(
                "export default class Probe extends Real {{ init(p, cx) {{ super.init(p, cx); cx.timer.after(20, (cx) => {{ setShared('fixture.terminals', {alone}); cx.notify(); }}); }} }}"
            ));
            let (trees, _) = press(cx, &staged, "probe", values, &[], &[("agents.sort", json!(sort))], &[]);
            let (before, after) = (&trees[0], trees.last().unwrap());
            assert_eq!((words(before, "ag-t1"), words(before, "sub-k1")), (0, 0), "{sort} {status}: {before}");
            assert_eq!(agent_row(before, "sub-k1").contains("spinner.svg"), status == "working", "{sort}: {before}");
            assert!(agent_row(before, "ag-t1").contains("spinner.svg"), "{sort}: {before}");
            assert!(!after.contains("\"sub-k1\""), "{after}");
            assert_eq!(words(after, "ag-t1"), 1, "{sort} {status}: alone again, the word is back: {after}");
        }
    }
    // A folded row has its sub-sessions all the same.
    let mut values = fixture(true, props(), updates("current", "current"));
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":"k1","name":"helper","title":"","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","program":null}));
    let steps = [("fold-t1", "click")];
    let (trees, _) = press(cx, &staged, "mods/agents", values, &[], &[], &steps);
    let tree = trees.last().unwrap();
    pressed(tree, &steps);
    assert_eq!(words(tree, "ag-t1"), 0, "{tree}");
}

#[gpui::test]
fn agents_rows_list_no_one_and_fifty_sessions_and_the_fold_counts_them(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for n in [0, 1, 50] {
        let mut values = fixture(true, props(), updates("current", "current"));
        values.get_mut("terminals").unwrap().as_array_mut().unwrap().extend((0..n).map(|i| {
            json!({"address":format!("k{i}"),"name":format!("kid {i}"),"title":"","argv":["pi"],"parent":"t1","labels":{},"state":"live","status":"working","program":null,"branch":format!("b{i}")})
        }));
        let steps: &[(&str, &str)] = if n == 0 { &[] } else { &[("fold-t1", "click")] };
        let (trees, _) = press(cx, &staged, "mods/agents", values, &[], &[], steps);
        let rows = |tree: &str| tree.matches(":id[Str(\"sub-k").count();
        assert_eq!(rows(&trees[0]), n);
        let tree = trees.last().unwrap();
        pressed(tree, steps);
        assert_eq!(rows(tree), 0, "folded: {tree}");
        assert_eq!(tree.contains(":id[Str(\"fold-t1\")]"), n > 0, "{tree}");
        assert!(n == 0 || agent_row(tree, "ag-t1").contains(&format!("text \"{n}\"")), "{tree}");
    }
}

// ---- New session from here ----

// The dialog under `terminal`, on a fixture where Claude, Codex, OpenCode, Gemini and Aider are installed.
// `setup` runs before the first press: `press(key, alt)` is a key, `submit(field, secondary)` Enter in "name" or
// "task". The clipboard starts with "before".
fn session_dialog(
    cx: &mut TestAppContext,
    staged: &Staged,
    terminal: &str,
    edit: impl FnOnce(&mut BTreeMap<String, Value>),
    replies: &[(&str, Value)],
    setup: &str,
    steps: &[(&str, &str)],
) -> (String, Rc<RefCell<Calls>>) {
    let folder = staged.0.join("session-probe");
    std::fs::create_dir_all(&folder).unwrap();
    let js = r#"import Real from '../mods/session/main.js';
import { InputState, TextareaState } from 'gpui-base';
export default class Probe extends Real {
  init(p, cx) {
    const heard = {}, real = [["name", InputState], ["task", TextareaState]].map(([k, K]) => [k, K, K.new]);
    for (const [k, K, make] of real) K.new = (o) => {
      const s = make(o), on = s.on;
      s.on = (n, f) => { if (n === "submit") heard[k] = f; return on.call(s, n, f); };
      return s;
    };
    super.init(p, cx);
    for (const [, K, make] of real) K.new = make;
    cx.timer.after(20, (cx) => {
      const press = (key, alt = false) => this.key({ key, modifiers: { alt } }, { stop_propagation() {}, notify() {} });
      const submit = (field, secondary = false) => heard[field]({ secondary }, cx);
      SETUP;
      cx.notify();
    });
  }
}
"#;
    std::fs::write(folder.join("main.js"), js.replace("SETUP", setup)).unwrap();
    let mut p = props();
    p["terminal"] = json!(terminal);
    let mut values = fixture(true, p, updates("current", "current"));
    let agent = |key: &str, name: &str, run: Value, installed: bool| json!({"key":key,"name":name,"icon":null,"tint":true,"run":run,"slot":null,"custom":false,"installed":installed});
    values.insert("knownAgentsList".into(), json!([
        agent("claude", "Claude Code", json!(["claude"]), true),
        agent("goose", "Goose", json!(["goose"]), false),
        agent("codex", "Codex", json!(["codex"]), true),
        agent("opencode", "OpenCode", json!(["opencode"]), true),
        agent("gemini", "Gemini", json!(["gemini"]), true),
        agent("aider", "Aider", json!(["aider","--model","gpt 5"]), true),
    ]));
    edit(&mut values);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    let (mut trees, calls) = press(cx, staged, "session-probe", values, replies, &[], steps);
    let tree = trees.pop().unwrap();
    pressed(&tree, steps);
    (tree, calls)
}

// What it did, without the arguments it left out.
fn session_effects(calls: &Rc<RefCell<Calls>>) -> Vec<Value> {
    let mut done = picked(&calls.borrow().effects, &["run", "closeOverlay", "openOverlay"]);
    for args in done.iter_mut().filter_map(|e| e[1].get_mut(1)?.as_object_mut()) {
        args.retain(|_, v| !v.is_null());
    }
    done
}

fn git_top(top: &str) -> (&'static str, Value) {
    ("git rev-parse --show-toplevel", json!({"code":0,"stdout":format!("{top}\n"),"stderr":""}))
}

#[gpui::test]
fn new_session_dialog_gives_each_installed_agent_its_task_the_way_it_takes_one(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let long = "Read every file. ".repeat(2000);
    for task in ["Fix \"it\", it's $HOME\nand `x` in C:\\src %PATH%", long.trim(), "", " \n "] {
        let typed = !task.trim().is_empty();
        for (key, argv, first) in [
            ("claude", json!(["claude"]), Some(task)),
            ("codex", json!(["codex"]), Some(task)),
            ("opencode", if typed { json!(["opencode", "--prompt", task]) } else { json!(["opencode"]) }, None),
            ("gemini", if typed { json!(["gemini", "-i", task]) } else { json!(["gemini"]) }, None),
            ("aider", json!(["aider", "--model", "gpt 5"]), None),
        ] {
            let id = format!("ns-agent-{key}");
            let steps = [(id.as_str(), "click"), ("ns-start", "click")];
            let setup = format!("this.task.set_value({})", json!(task));
            let (tree, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[], &setup, &steps);
            let mut args = json!({"terminal":"t1","argv":argv});
            if let Some(first) = first.filter(|_| typed) { args["task"] = json!(first); }
            assert_eq!(session_effects(&calls), [json!(["closeOverlay", ["o1"]]), json!(["run", ["session.new", args]])], "{key}");
            let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
            assert_eq!(copied, if key == "aider" && typed { task } else { "before" }, "{key}");
            assert_eq!(tree.contains("Aider can't be given a first task"), key == "aider", "{tree}");
            assert!(!tree.contains("ns-agent-goose"), "not installed: {tree}");
            assert!(tree.contains("This folder is not in a git repository.") && calls.borrow().cores.is_empty(), "{tree}");
        }
    }
    // Nothing installed: nothing to start.
    let none = |v: &mut BTreeMap<String, Value>| { v.insert("knownAgentsList".into(), json!([])); };
    let (tree, calls) = session_dialog(cx, &staged, "t1", none, &[], "", &[("ns-start", "click")]);
    assert!(tree.contains("No agent is installed there.") && session_effects(&calls).is_empty(), "{tree}");
}

#[gpui::test]
fn new_session_dialog_starts_nothing_when_its_own_copy_of_the_files_fails(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let start = [("ns-start", "click")];
    let made = |path: &str| ("worktree create", json!({"code":0,"stdout":json!({"path":path}).to_string(),"stderr":""}));
    // In a git project the copy is on, here and on another machine.
    for (terminal, top, path, on) in [("t1", "/fixture/project", "/fixture/wt/docs", None), ("remote/t5", "C:/Users/Jane Doe/app", "C:\\Users\\Jane Doe\\wt\\docs", Some("remote"))] {
        let edit = |v: &mut BTreeMap<String, Value>| {
            v.get_mut("panes").unwrap()[0]["terminal"] = json!(terminal);
            v.get_mut("terminals").unwrap()[0]["address"] = json!(terminal);
        };
        let (_, calls) = session_dialog(cx, &staged, terminal, edit, &[git_top(top), made(path)], "this.name.set_value('docs')", &start);
        assert_eq!(session_effects(&calls), [json!(["closeOverlay", ["o1"]]), json!(["run", ["session.new", {"terminal":terminal,"argv":["claude"],"name":"docs","folder":path}]])]);
        let folder = format!("--folder={top}");
        let want: Vec<&str> = ["worktree", "create", "--json"].into_iter().chain(on.map(|m| ["--on", m]).into_iter().flatten()).chain([folder.as_str(), "--", "docs"]).collect();
        let c = calls.borrow();
        assert_eq!(c.cores, [want]);
        assert_eq!(c.exec_options[0]["on"].as_str(), on, "git is asked there: {:?}", c.exec_options);
    }
    // Without a name the branch is named after the agent.
    let (_, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[git_top("/fixture/project"), made("/wt/x")], "", &start);
    assert!(calls.borrow().cores[0].last().unwrap().starts_with("claude-"), "{:?}", calls.borrow().cores);
    // Switched off: no copy, the parent's folder.
    let (_, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[git_top("/fixture/project")], "", &[("ns-own", "click"), ("ns-start", "click")]);
    assert!(calls.borrow().cores.is_empty());
    assert_eq!(session_effects(&calls)[1], json!(["run", ["session.new", {"terminal":"t1","argv":["claude"]}]]));
    // It can't be made: say why, keep the dialog and what was typed.
    for (code, stdout, stderr, says) in [
        (1, "", r#"{"error":{"kind":"exists","message":"branch docs already exists"}}"#, "branch docs already exists"),
        (1, "", "", ""),
        (127, "", "sh: h0x-core: not found", ""),
        (0, "", "", ""),
        (0, "{}", "", "h0x-core did not say where the worktree is."),
        (0, r#"{"path":""}"#, "", "h0x-core did not say where the worktree is."),
        (0, r#"{"path":7}"#, "", "h0x-core did not say where the worktree is."),
        (0, "null", "", "h0x-core did not say where the worktree is."),
    ] {
        let reply = ("worktree create", json!({"code":code,"stdout":stdout,"stderr":stderr}));
        let steps = [("ns-agent-aider", "click"), ("ns-start", "click"), ("ns-start", "click")];
        let (tree, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[git_top("/fixture/project"), reply], "this.task.set_value('go')", &steps);
        assert!(session_effects(&calls).is_empty(), "{code} {stdout:?} {stderr:?}: {:?}", calls.borrow().effects);
        assert!(tree.contains(says) && tree.contains("text \"Start\""), "{code} {stdout:?} {stderr:?}: {tree}");
        assert_eq!(calls.borrow().cores.len(), 2, "it can be tried again");
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()).as_deref(), Some("before"));
    }
}

#[gpui::test]
fn new_session_dialog_refuses_a_name_that_is_taken_or_not_allowed_before_making_anything(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let (longest, too_long) = ("a".repeat(32), "a".repeat(33));
    let rule = "A name is 1 to 32 of a-z 0-9 - _ .";
    let made = ("worktree create", json!({"code":0,"stdout":r#"{"path":"/wt/x"}"#,"stderr":""}));
    for (name, taken, says) in [
        ("docs", "t7", "A session named docs is already running."),
        (" docs ", "t7", "A session named docs is already running."),
        // The same name on another machine is another session.
        ("docs", "remote/t7", ""),
        (longest.as_str(), "t7", ""),
        ("a.b_c-9", "t7", ""),
        (too_long.as_str(), "t7", rule),
        ("Docs", "t7", rule),
        ("my docs", "t7", rule),
        ("d\u{f6}cs", "t7", rule),
        ("a/b", "t7", rule),
    ] {
        let edit = |v: &mut BTreeMap<String, Value>| {
            v.get_mut("terminals").unwrap().as_array_mut().unwrap().push(json!({"address":taken,"name":"docs","argv":["pi"],"parent":null,"labels":{},"state":"live"}));
        };
        let setup = format!("this.name.set_value({})", json!(name));
        let (tree, calls) = session_dialog(cx, &staged, "t1", edit, &[git_top("/fixture/project"), made.clone()], &setup, &[("ns-start", "click")]);
        let starts = says.is_empty();
        assert_eq!((session_effects(&calls).len(), calls.borrow().cores.len()), if starts { (2, 1) } else { (0, 0) }, "{name:?}");
        assert!(tree.contains(says), "{name:?}: {tree}");
        if starts { assert_eq!(session_effects(&calls)[1][1][1]["name"], json!(name)); }
    }
}

#[gpui::test]
fn new_session_dialog_works_with_the_keyboard_alone(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let made = ("worktree create", json!({"code":0,"stdout":r#"{"path":"/wt/x"}"#,"stderr":""}));
    for (keys, argv, copies) in [
        ("submit('name')", json!(["claude"]), 1),
        // Installed ones only, around both ends; without Alt the arrows are the text field's.
        ("press('down', true); press('down'); submit('name')", json!(["codex"]), 1),
        ("press('up', true); submit('name')", json!(["aider", "--model", "gpt 5"]), 1),
        ("press('up', true); press('down', true); submit('name')", json!(["claude"]), 1),
        ("press('w', true); submit('task', true)", json!(["claude"]), 0),
        ("press('w', true); press('w', true); press('w'); submit('task', true)", json!(["claude"]), 1),
        // Twice at once starts one.
        ("submit('name'); submit('task', true)", json!(["claude"]), 1),
    ] {
        let (_, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[git_top("/fixture/project"), made.clone()], keys, &[]);
        let done = session_effects(&calls);
        assert_eq!((done.len(), &done[0]), (2, &json!(["closeOverlay", ["o1"]])), "{keys}: {done:?}");
        assert_eq!(done[1][1][1]["argv"], argv, "{keys}");
        assert_eq!(calls.borrow().cores.len(), copies, "{keys}");
    }
    // Enter in the task is a new line; Escape closes and starts nothing.
    for (keys, closes) in [("submit('task')", 0), ("press('enter'); press('x')", 0), ("this.task.set_value('go'); press('escape')", 1)] {
        let (_, calls) = session_dialog(cx, &staged, "t1", |_| {}, &[git_top("/fixture/project"), made.clone()], keys, &[]);
        assert_eq!(session_effects(&calls), vec![json!(["closeOverlay", ["o1"]]); closes], "{keys}");
        assert!(calls.borrow().cores.is_empty(), "{keys}");
    }
}
