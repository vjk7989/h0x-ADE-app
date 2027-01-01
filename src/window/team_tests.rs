// Agents that agents start get a pane beside their parent (TEAM-1): the listing is
// fed to the window, the core is a stand-in that keeps labels and can refuse or stay silent.

/// What the stand-in core was asked, the labels it holds, and how it treats a terminal.
#[derive(Default)]
struct TeamCore {
    /// `label <addr> <space> <tab>`, `keep <addr> <bool>`, `kill <addr>`, in order.
    calls: Vec<String>,
    labels: std::collections::BTreeMap<String, serde_json::Map<String, serde_json::Value>>,
    /// `(terminal, call)` it answers with an error, or not at all.
    refuses: Vec<(&'static str, &'static str)>,
    silent: Option<&'static str>,
    /// Whose program has ended.
    ended: Option<&'static str>,
    /// The parameters of each `terminal.run` it started.
    runs: Vec<serde_json::Value>,
}

type Team = std::sync::Arc<std::sync::Mutex<TeamCore>>;
type TeamView = gpui::Entity<super::AppWindow>;

fn team_core(team: &Team) -> std::sync::Arc<crate::core_link::Core> {
    use serde_json::{Value, json};
    let team = team.clone();
    crate::core_link::answering(move |method, params| {
        let mut team = team.lock().unwrap();
        let addr = params["terminal"].as_str().unwrap_or_default().to_owned();
        let placing = params["labels"].get("h0x.space").is_some();
        let call = match method {
            "terminal.label" if placing => format!("label {addr} {} {}", params["labels"]["h0x.space"].as_str().unwrap(), params["labels"]["h0x.tab"].as_str().unwrap()),
            "terminal.label" if params["labels"].get("h0x.name").is_some() => format!("name {addr} {}", params["labels"]["h0x.name"].as_str().unwrap()),
            "terminal.label" => return Some(Ok(Value::Null)),
            "terminal.run" if team.refuses.iter().any(|(_, c)| *c == "run") => return Some(Err(json!({"message": "the name is taken"}))),
            "terminal.run" => {
                team.runs.push(params.clone());
                let machine = params["on"].as_str().map(|m| format!("{m}/")).unwrap_or_default();
                return Some(Ok(json!({"address": format!("{machine}t{}", team.runs.len() + 1)})));
            }
            "terminal.keep" => format!("keep {addr} {}", params["keep"]),
            "terminal.kill" => format!("kill {addr}"),
            "terminal.get" if team.ended == Some(addr.as_str()) => return Some(Ok(json!({"state": "finished", "reason": "exited"}))),
            _ => return Some(Err(json!({"message": "not here"}))),
        };
        team.calls.push(call);
        if team.silent == Some(addr.as_str()) {
            return None;
        }
        if team.refuses.iter().any(|(a, c)| *a == addr && method.ends_with(c)) {
            return Some(Err(json!({"message": "refused"})));
        }
        if placing {
            // An empty label is no label.
            let labels = team.labels.entry(addr).or_default();
            for (k, v) in params["labels"].as_object().unwrap() {
                if v == "" { labels.remove(k); } else { labels.insert(k.clone(), v.clone()); }
            }
        }
        Some(Ok(Value::Null))
    })
}

/// The window at `width` x `height` with only the tabs in it, space `sp1` with `t1`
/// in pane `p1`, which has the keyboard; `t1` is listed already.
fn open_team<'a>(cx: &'a mut gpui::TestAppContext, width: f32, height: f32) -> (TeamView, &'a mut gpui::VisualTestContext, Team) {
    open_team_in(cx, serde_json::json!({"id": "context", "type": "block", "content": {"tab": "active"}}), width, height)
}

fn open_team_in<'a>(cx: &'a mut gpui::TestAppContext, layout: serde_json::Value, width: f32, height: f32) -> (TeamView, &'a mut gpui::VisualTestContext, Team) {
    open_team_mod(cx, "unused", "", layout, width, height)
}

fn open_team_mod<'a>(cx: &'a mut gpui::TestAppContext, name: &str, main_js: &str, layout: serde_json::Value, width: f32, height: f32) -> (TeamView, &'a mut gpui::VisualTestContext, Team) {
    let (view, cx) = open_window(cx, name, main_js, layout);
    cx.run_until_parked();
    if !main_js.is_empty() {
        // The mod loads while the core is still the one that is never there.
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    }
    let team = Team::default();
    view.update(cx, |this, _| this.core = team_core(&team));
    team_size(width, height, cx);
    team_reset(&view, &team, cx);
    (view, cx, team)
}

fn team_size(width: f32, height: f32, cx: &mut gpui::VisualTestContext) {
    cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(height)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// `t1` alone again, as after a start.
fn team_reset(view: &TeamView, team: &Team, cx: &mut gpui::VisualTestContext) {
    *team.lock().unwrap() = TeamCore::default();
    view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        this.model.add_space("sp1", "", "/tmp", super::Tab::new("tb1", "", "p1", "t1"));
        this.live.clear();
        this.new_children.clear();
        this.auto_panes.clear();
        this.sync(window, cx);
    });
    team_open_machine(view, "", cx);
    team_list(view, team, &[team_rec("t1", None)], cx);
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |this, cx| this.terms["p1"].focus.focus(window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The layout of `machine` (empty: this one) can be changed.
fn team_open_machine(view: &TeamView, machine: &str, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |this, _| {
        let slot = this.documents.entry(machine.to_owned()).or_default();
        (slot.connected, slot.available, slot.read_attempted) = (true, true, true);
    });
}

/// A running Claude, as a core lists it.
fn team_rec(addr: &str, parent: Option<&str>) -> serde_json::Value {
    serde_json::json!({"address": addr, "parent": parent, "state": "live", "argv": ["claude"], "name": format!("agent {addr}"), "labels": {}})
}

/// One listing, with the labels the core holds. Its replies come when the test lets things settle.
fn team_list(view: &TeamView, team: &Team, recs: &[serde_json::Value], cx: &mut gpui::VisualTestContext) {
    let mut recs = recs.to_vec();
    for rec in &mut recs {
        if let Some(labels) = team.lock().unwrap().labels.get(rec["address"].as_str().unwrap()) {
            rec["labels"] = labels.clone().into();
        }
    }
    view.update_in(cx, |this, window, cx| this.terminals_listed(serde_json::json!({"terminals": recs}), window, cx));
}

/// The replies come, then `n` ticks, each with its replies.
fn team_ticks(view: &TeamView, n: usize, cx: &mut gpui::VisualTestContext) {
    cx.run_until_parked();
    for _ in 0..n {
        view.update_in(cx, |this, window, cx| this.tend_terminals(false, window, cx));
        cx.run_until_parked();
    }
}

/// `t1` with these children, listed, and every reply in.
fn team_children(view: &TeamView, team: &Team, children: &[&str], cx: &mut gpui::VisualTestContext) {
    let recs: Vec<_> = [team_rec("t1", None)].into_iter().chain(children.iter().map(|c| team_rec(c, Some("t1")))).collect();
    team_list(view, team, &recs, cx);
    team_ticks(view, children.len() + 1, cx);
}

/// A tab as its terminals: `a | b` side by side, `a / b` below each other.
fn team_shape(node: &crate::layout::Node) -> String {
    match node.axis() {
        None => node.terminal().unwrap_or("?").to_owned(),
        Some(axis) => {
            let parts: Vec<String> = node.children().iter().map(team_shape).collect();
            let shape = parts.join(if axis == super::Axis::Row { " | " } else { " / " });
            if parts.len() > 1 { format!("({shape})") } else { shape }
        }
    }
}

/// Every tab as `space: shape`.
fn team_tabs(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.update(cx, |this, _| this.model.spaces.iter().flat_map(|s| s.tabs.iter().map(move |t| format!("{}: {}", s.id, team_shape(&t.root)))).collect())
}

/// Everything about the screen that is the person's: the workspace, each one's tab, each tab's
/// focused pane, the ones focused before and the zoom, and the pane with the keyboard.
fn team_screen(view: &TeamView, tabs: &[&str], cx: &mut gpui::VisualTestContext) -> String {
    view.update_in(cx, |this, window, _| {
        let spaces: Vec<_> = this.model.spaces.iter().map(|s| (&s.id, &s.active)).collect();
        let tabs: Vec<_> = tabs.iter().map(|t| this.model.tab(t).map(|t| (&t.focused, &t.before, &t.zoomed))).collect();
        let keys: Vec<_> = this.terms.iter().filter(|(_, t)| t.focus.is_focused(window)).map(|(id, _)| id).collect();
        format!("{:?} {spaces:?} {tabs:?} {keys:?}", this.model.active)
    })
}

/// The grid `addr`'s pane has when its tab is shown and nothing is zoomed.
fn team_grid(view: &TeamView, addr: &str, cx: &mut gpui::VisualTestContext) -> (u16, u16) {
    view.update_in(cx, |this, window, _| {
        let pane = this.model.pane_of(addr).unwrap_or_else(|| panic!("{addr} has no pane"));
        let mut tab = this.model.tab_of(&pane).unwrap().clone();
        tab.zoomed = None;
        this.shown_size(&tab, &pane, window).unwrap()
    })
}

fn team_toasts(view: &TeamView, cx: &mut gpui::VisualTestContext) -> usize {
    view.update(cx, |this, _| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).count())
}

fn team_calls(team: &Team) -> Vec<String> {
    team.lock().unwrap().calls.clone()
}

/// The placement of `addr` is asked of the core and not answered yet.
fn team_waits(view: &TeamView, addr: &str, cx: &mut gpui::VisualTestContext) -> bool {
    view.update(cx, |this, _| this.pending_terminals.get(addr).is_some_and(|p| matches!(p.change, super::TerminalChange::Beside { .. })))
}

/// The answer to `addr`'s placement stays away until `team_answer`; the window goes on waiting for it.
fn team_hold(view: &TeamView, addr: &str, cx: &mut gpui::VisualTestContext) {
    assert!(team_waits(view, addr, cx), "{addr} is not being placed");
    let held = view.update(cx, |this, _| this.pending_terminals.remove(addr).unwrap());
    cx.run_until_parked();
    view.update(cx, |this, _| this.pending_terminals.insert(addr.to_owned(), held));
}

fn team_answer(view: &TeamView, addr: &str, cx: &mut gpui::VisualTestContext) {
    view.update_in(cx, |this, window, cx| {
        let held = this.pending_terminals.remove(addr).unwrap();
        let result = held.reply.try_recv().expect("the core has answered");
        this.apply_terminal_change(addr.to_owned(), held.change, result, window, cx);
    });
}

fn team_run(view: &TeamView, name: &str, args: serde_json::Value, cx: &mut gpui::VisualTestContext) -> serde_json::Value {
    let reply = view.update_in(cx, |this, window, cx| this.run_as(name, args, true, window, cx));
    cx.run_until_parked();
    reply
}

/// Turns back the clock of a child that waits for its pane.
fn team_age(view: &TeamView, addr: &str, secs: u64, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |this, _| {
        let since = this.new_children.get_mut(addr).unwrap_or_else(|| panic!("{addr} is not waiting"));
        *since = since.checked_sub(std::time::Duration::from_secs(secs)).unwrap();
    });
}

#[test]
fn an_agents_first_child_opens_right_of_it_and_typing_goes_on_in_the_parent() {
    in_own_process("team_first_child");
}

#[gpui::test]
fn team_first_child(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_first_child") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let typed = |pane: &str, cx: &mut gpui::VisualTestContext| view.update(cx, |this, cx| String::from_utf8(this.terms[pane].view.read(cx).sent.borrow().concat()).unwrap());
    let plug = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, cx| for term in this.terms.values() { term.view.update(cx, |v, _| v.plug_in()); });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    plug(cx);
    let screen = team_screen(&view, &["tb1"], cx);
    let toasts = team_toasts(&view, cx);

    team_list(&view, &team, &[team_rec("t1", None), team_rec("t2", Some("t1"))], cx);
    team_hold(&view, "t2", cx);
    cx.simulate_keystrokes("a");
    assert_eq!(typed("p1", cx), "a", "while the core is asked");
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "no pane before the core keeps it");
    team_answer(&view, "t2", cx);
    cx.run_until_parked();
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"]);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    plug(cx);
    cx.simulate_keystrokes("b");
    assert_eq!(typed("p1", cx), "ab", "after the split");
    let child = view.update(cx, |this, _| this.model.pane_of("t2").unwrap());
    assert_eq!(typed(&child, cx), "");
    // The core keeps it where it is, as the Keep button would.
    assert_eq!(team_calls(&team), ["label t2 sp1 tb1", "keep t2 true"]);
    assert_eq!(team_toasts(&view, cx), toasts);
    // Listed again and again: one pane.
    for _ in 0..3 { team_children(&view, &team, &["t2"], cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"]);
}

#[test]
fn a_second_and_third_child_share_the_column_evenly_and_later_ones_get_tabs() {
    in_own_process("team_column");
}

#[gpui::test]
fn team_column(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_column") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let screen = team_screen(&view, &["tb1"], cx);
    team_children(&view, &team, &["t2"], cx);
    let parent = team_grid(&view, "t1", cx);
    let wants = [
        vec!["sp1: (t1 | (t2 / t3))"],
        vec!["sp1: (t1 | (t2 / t3 / t4))"],
        vec!["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5"],
    ];
    let all = ["t2", "t3", "t4", "t5"];
    for (i, want) in wants.iter().enumerate() {
        team_children(&view, &team, &all[..i + 2], cx);
        assert_eq!(&team_tabs(&view, cx), want);
        assert_eq!(team_grid(&view, "t1", cx), parent, "the parent keeps its size");
        let rows: Vec<u16> = all[..(i + 2).min(3)].iter().map(|a| team_grid(&view, a, cx).1).collect();
        assert!(rows.iter().max().unwrap() - rows.iter().min().unwrap() <= 1, "equal heights: {rows:?}");
        assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    }
    // One of the column closes: the next child takes its place, not a tab.
    let gone = view.update(cx, |this, _| this.model.pane_of("t3").unwrap());
    team_run(&view, "pane.close", serde_json::json!({"pane": gone}), cx);
    team_children(&view, &team, &["t2", "t4", "t5", "t7"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t4 / t7))", "sp1: t5"]);
}

#[test]
fn the_tabs_of_later_children_stand_in_the_order_they_started() {
    in_own_process("team_tab_order");
}

/// Cases 3 and 7: five children, the fourth's tab before the fifth's.
#[gpui::test]
fn team_tab_order(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_tab_order") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_children(&view, &team, &["t2", "t3", "t4", "t5", "t6"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6"]);
    // Each in a listing of its own.
    team_reset(&view, &team, cx);
    for n in 1..=5 { team_children(&view, &team, &["t2", "t3", "t4", "t5", "t6"][..n], cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6"]);
}

#[test]
fn children_in_one_listing_are_all_placed_once_in_the_order_they_started() {
    in_own_process("team_one_listing");
}

#[gpui::test]
fn team_one_listing(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_one_listing") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let screen = team_screen(&view, &["tb1"], cx);
    // Started 8, 9, 10; listed in another order. t10 is not before t9.
    team_children(&view, &team, &["t10", "t8", "t9"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t8 / t9 / t10))"]);
    team_children(&view, &team, &["t9", "t10", "t8"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t8 / t9 / t10))"]);
    assert_eq!(team_calls(&team).iter().filter(|c| c.starts_with("label")).count(), 3, "none twice: {:?}", team_calls(&team));
    team_reset(&view, &team, cx);
    // Three listings in a row, each before the core has answered the one before.
    for n in 2..=4 {
        let recs: Vec<_> = [team_rec("t1", None)].into_iter().chain((2..=n).map(|i| team_rec(&format!("t{i}"), Some("t1")))).collect();
        team_list(&view, &team, &recs, cx);
    }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"]);
    team_ticks(&view, 4, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))"]);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
}

/// The smallest window side where `measure` reaches `want`.
fn team_side(want: u16, cx: &mut gpui::VisualTestContext, measure: &dyn Fn(f32, &mut gpui::VisualTestContext) -> u16) -> f32 {
    let (mut low, mut high) = (100, 4000);
    while low < high {
        let mid = (low + high) / 2;
        if measure(mid as f32, cx) >= want { high = mid; } else { low = mid + 1; }
    }
    assert_eq!((measure(low as f32 - 1.0, cx), measure(low as f32, cx)), (want - 1, want));
    low as f32
}

#[test]
fn a_pane_needs_50_columns_and_10_rows_else_the_child_opens_as_a_tab() {
    in_own_process("team_room");
}

#[gpui::test]
fn team_room(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_room") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_children(&view, &team, &["t2"], cx);
    let wide = team_side(50, cx, &|w, cx| {
        team_size(w, 900.0, cx);
        team_grid(&view, "t2", cx).0
    });
    for (width, want) in [(wide - 1.0, vec!["sp1: t1", "sp1: t2"]), (wide, vec!["sp1: (t1 | t2)"])] {
        team_size(width, 900.0, cx);
        team_reset(&view, &team, cx);
        let screen = team_screen(&view, &["tb1"], cx);
        team_children(&view, &team, &["t2"], cx);
        assert_eq!(team_tabs(&view, cx), want, "a window {width} wide");
        assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    }
    // Alone, then two and three below each other: the lowest of them decides.
    for (children, full, tab) in [
        (&["t2"][..], "sp1: (t1 | t2)", vec!["sp1: t1", "sp1: t2"]),
        (&["t2", "t3"][..], "sp1: (t1 | (t2 / t3))", vec!["sp1: (t1 | t2)", "sp1: t3"]),
        (&["t2", "t3", "t4"][..], "sp1: (t1 | (t2 / t3 / t4))", vec!["sp1: (t1 | (t2 / t3))", "sp1: t4"]),
    ] {
        team_size(1800.0, 1200.0, cx);
        team_reset(&view, &team, cx);
        team_children(&view, &team, children, cx);
        assert_eq!(team_tabs(&view, cx), [full]);
        let high = team_side(10, cx, &|h, cx| {
            team_size(1800.0, h, cx);
            children.iter().map(|c| team_grid(&view, c, cx).1).min().unwrap()
        });
        for (height, want) in [(high - 1.0, tab), (high, vec![full])] {
            team_size(1800.0, height, cx);
            team_reset(&view, &team, cx);
            team_children(&view, &team, children, cx);
            assert_eq!(team_tabs(&view, cx), want, "a window {height} high");
        }
    }
}

#[test]
fn a_1440_by_900_window_with_the_left_list_open_splits_for_three_children() {
    in_own_process("team_usual_window");
}

/// The shipped layout, its mods replaced by an empty one.
fn team_shipped_layout() -> serde_json::Value {
    fn empty_mods(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => for (key, value) in map {
                if key == "mod" { *value = "unused".into(); } else { empty_mods(value); }
            },
            serde_json::Value::Array(list) => list.iter_mut().for_each(empty_mods),
            _ => {}
        }
    }
    let mut layout = serde_json::from_str(include_str!("../../defaults/layouts/main.json")).unwrap();
    empty_mods(&mut layout);
    layout
}

#[gpui::test]
fn team_usual_window(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_usual_window") { return; }
    let (view, cx, team) = open_team_in(cx, team_shipped_layout(), 1440.0, 900.0);
    let list = view.update(cx, |this, _| this.bounds.borrow()["sidebar"].size.width);
    assert!((f32::from(list) - 268.0 * super::settings::zoom()).abs() <= 1.0, "the left list is open: {list:?}");
    let alone = team_grid(&view, "t1", cx);
    let screen = team_screen(&view, &["tb1"], cx);
    for (children, want) in [(&["t2"][..], "sp1: (t1 | t2)"), (&["t2", "t3"], "sp1: (t1 | (t2 / t3))"), (&["t2", "t3", "t4"], "sp1: (t1 | (t2 / t3 / t4))")] {
        team_children(&view, &team, children, cx);
        let cell = cx.update(|window, _| crate::terminal::cell_size(window));
        assert_eq!(team_tabs(&view, cx), [want], "alone the parent has {alone:?} cells of {cell:?}");
        for child in children {
            let (cols, rows) = team_grid(&view, child, cx);
            assert!(cols >= super::MIN_SESSION_COLS && rows >= 10, "{child}: {cols} x {rows}");
        }
    }
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
}

#[test]
fn in_the_window_of_a_first_start_the_first_child_opens_beside_its_parent() {
    in_own_process("team_first_window");
}

#[gpui::test]
fn team_first_window(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_first_window") { return; }
    // No window was saved in this home: the size the app opens with.
    let first = cx.update(|cx| crate::place::initial(cx).0.get_bounds().size);
    let (view, cx, team) = open_team_in(cx, team_shipped_layout(), first.width.into(), first.height.into());
    let list = view.update(cx, |this, _| this.bounds.borrow()["sidebar"].size.width);
    assert!((f32::from(list) - 268.0 * super::settings::zoom()).abs() <= 1.0, "the left list is open: {list:?}");
    let alone = team_grid(&view, "t1", cx);
    team_children(&view, &team, &["t2"], cx);
    let cell = cx.update(|window, _| crate::terminal::cell_size(window));
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"], "{first:?}: alone the parent has {alone:?} cells of {cell:?}");
}

#[test]
fn a_child_of_a_zoomed_or_hidden_parent_is_placed_there_and_the_screen_stays() {
    in_own_process("team_hidden_parent");
}

#[gpui::test]
fn team_hidden_parent(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_hidden_parent") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 1400.0);
    for (case, want) in [
        ("zoomed", vec!["sp1: ((t1 | (t2 / t3)) / u1)"]),
        ("another pane zoomed", vec!["sp1: ((t1 | (t2 / t3)) / u1)"]),
        ("another tab", vec!["sp1: (t1 | (t2 / t3))", "sp1: u1"]),
        ("another workspace", vec!["sp1: (t1 | (t2 / t3))", "sp2: u1"]),
    ] {
        team_reset(&view, &team, cx);
        view.update_in(cx, |this, window, cx| {
            match case {
                "another tab" => assert!(this.model.add_tab("sp1", super::Tab::new("tb2", "", "q1", "u1"))),
                "another workspace" => this.model.add_space("sp2", "", "/tmp", super::Tab::new("tb2", "", "q1", "u1")),
                _ => {
                    assert!(this.model.split("p1", super::Axis::Column, "q1", "u1"));
                    let tab = this.model.tab_mut("tb1").unwrap();
                    if case == "zoomed" { tab.focus("p1"); }
                    tab.zoomed = Some(if case == "zoomed" { "p1" } else { "q1" }.into());
                }
            }
            this.sync(window, cx);
        });
        let base = [team_rec("t1", None), team_rec("u1", None)];
        team_list(&view, &team, &base, cx);
        cx.run_until_parked();
        let screen = team_screen(&view, &["tb1", "tb2"], cx);
        for children in [&["t2"][..], &["t2", "t3"]] {
            let recs: Vec<_> = base.iter().cloned().chain(children.iter().map(|c| team_rec(c, Some("t1")))).collect();
            team_list(&view, &team, &recs, cx);
            team_ticks(&view, 2, cx);
            assert_eq!(team_screen(&view, &["tb1", "tb2"], cx), screen, "{case}");
        }
        assert_eq!(team_tabs(&view, cx), want, "{case}");
    }
}

#[test]
fn a_child_whose_program_is_known_late_is_placed_within_30_seconds_only() {
    in_own_process("team_late_program");
}

#[gpui::test]
fn team_late_program(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_late_program") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for (age, placed) in [(2, true), (29, true), (30, false), (31, false)] {
        team_reset(&view, &team, cx);
        let mut child = team_rec("t2", Some("t1"));
        child["argv"] = serde_json::json!(["zsh"]);
        team_list(&view, &team, &[team_rec("t1", None), child.clone()], cx);
        team_ticks(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "a shell so far");
        team_age(&view, "t2", age, cx);
        // Its shell runs Claude now.
        child["foreground"] = serde_json::json!({"argv": ["claude"]});
        for _ in 0..2 {
            team_list(&view, &team, &[team_rec("t1", None), child.clone()], cx);
            team_ticks(&view, 1, cx);
        }
        assert_eq!(team_tabs(&view, cx), [if placed { "sp1: (t1 | t2)" } else { "sp1: t1" }], "after {age} s");
    }
}

#[test]
fn an_agent_that_waits_its_turn_behind_a_slow_core_is_placed_however_long_that_takes() {
    in_own_process("team_long_wait");
}

/// The 30 seconds are for a child whose program isn't known. A known agent listed with others
/// waits only because they go one after the other: all of one listing are placed (case 7).
#[gpui::test]
fn team_long_wait(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_long_wait") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_list(&view, &team, &[team_rec("t1", None), team_rec("t2", Some("t1")), team_rec("t3", Some("t1"))], cx);
    team_hold(&view, "t2", cx);
    team_age(&view, "t3", 31, cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "the core is still slow");
    team_answer(&view, "t2", cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3))"]);
}

#[test]
fn builds_servers_and_shells_never_split_the_screen_even_with_a_status() {
    in_own_process("team_no_agent");
}

#[gpui::test]
fn team_no_agent(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_no_agent") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let children: Vec<_> = [
        (json!(["cargo", "build"]), json!(null)),
        (json!(["npm", "run", "dev"]), json!({"state": "working", "app": "npm"})),
        (json!(["make"]), json!({"state": "blocked", "app": "a build"})),
        (json!(["cargo", "test"]), json!({"state": "done"})),
        (json!(["make"]), json!("working")),
        (json!(["zsh"]), json!(null)),
        (json!([r"C:\Windows\System32\cmd.exe"]), json!(null)),
        (json!([]), json!({"state": "working", "app": ""})),
        (json!(null), json!(null)),
    ].into_iter().enumerate().map(|(i, (argv, status))| {
        let mut rec = team_rec(&format!("t{}", i + 2), Some("t1"));
        (rec["argv"], rec["status"]) = (argv, status);
        rec
    }).collect();
    let recs: Vec<_> = [team_rec("t1", None)].into_iter().chain(children).collect();
    for _ in 0..3 {
        team_list(&view, &team, &recs, cx);
        team_ticks(&view, 1, cx);
    }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"]);
    assert_eq!(team_calls(&team), Vec::<String>::new());
    // An agent started by its full path, with options, or only known by its own report, is one.
    for (argv, status) in [
        (json!([r"C:\Users\me\AppData\Roaming\npm\claude.exe", "fix it"]), json!(null)),
        (json!(["/opt/homebrew/bin/codex", "exec", "fix it"]), json!(null)),
        (json!(["zsh"]), json!({"state": "working", "app": "claude"})),
    ] {
        team_reset(&view, &team, cx);
        let mut child = team_rec("t2", Some("t1"));
        (child["argv"], child["status"]) = (argv.clone(), status);
        team_list(&view, &team, &[team_rec("t1", None), child], cx);
        team_ticks(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"], "{argv}");
    }
}

#[test]
fn a_childs_child_joins_the_same_column_and_one_whose_parent_has_no_pane_stays_in_the_list() {
    in_own_process("team_grandchild");
}

#[gpui::test]
fn team_grandchild(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_grandchild") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let mut recs = vec![team_rec("t1", None)];
    for (addr, parent, want) in [
        ("t2", "t1", vec!["sp1: (t1 | t2)"]),
        ("t3", "t2", vec!["sp1: (t1 | (t2 / t3))"]),
        ("t4", "t3", vec!["sp1: (t1 | (t2 / t3 / t4))"]),
        ("t5", "t4", vec!["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5"]),
    ] {
        recs.push(team_rec(addr, Some(parent)));
        team_list(&view, &team, &recs, cx);
        team_ticks(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), want);
    }
    team_reset(&view, &team, cx);
    // t2 is a build with no pane; the agent it started stays in the list with it.
    let mut build = team_rec("t2", Some("t1"));
    build["argv"] = serde_json::json!(["make"]);
    team_list(&view, &team, &[team_rec("t1", None), build.clone()], cx);
    team_ticks(&view, 1, cx);
    for _ in 0..2 {
        team_list(&view, &team, &[team_rec("t1", None), build.clone(), team_rec("t3", Some("t2"))], cx);
        team_ticks(&view, 2, cx);
    }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"]);
    // A parent that names itself or a circle of parents ends.
    team_reset(&view, &team, cx);
    let circle = [team_rec("t1", Some("t2")), team_rec("t2", Some("t1")), team_rec("t3", Some("t3"))];
    for _ in 0..2 {
        team_list(&view, &team, &circle, cx);
        team_ticks(&view, 2, cx);
    }
    assert!(view.update(cx, |this, _| this.model.pane_of("t3").is_none()));
}

#[test]
fn a_child_of_an_agent_that_has_its_own_tab_gets_a_pane_in_that_workspace() {
    in_own_process("team_child_of_a_tab");
}

/// The fourth child has a pane, in a tab of its own: what it starts is a child whose parent
/// has a pane, in another tab (Decisions, case 6), so it is shown too.
#[gpui::test]
fn team_child_of_a_tab(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_child_of_a_tab") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_children(&view, &team, &["t2", "t3", "t4", "t5"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5"]);
    let screen = team_screen(&view, &["tb1"], cx);
    let mut recs: Vec<_> = [team_rec("t1", None)].into_iter().chain(["t2", "t3", "t4", "t5"].map(|c| team_rec(c, Some("t1")))).collect();
    recs.push(team_rec("t6", Some("t5")));
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 3, cx);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    let space = view.update(cx, |this, _| this.model.pane_of("t6").and_then(|p| this.model.space_of(&p)).map(|s| s.id.clone()));
    assert_eq!(space.as_deref(), Some("sp1"), "{:?}", team_tabs(&view, cx));
}

#[test]
fn nothing_is_placed_when_the_parent_or_child_is_gone_before_the_core_answers() {
    in_own_process("team_gone");
}

#[gpui::test]
fn team_gone(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_gone") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for case in ["parent closed", "parent's program ended", "child ended", "both ended"] {
        team_reset(&view, &team, cx);
        view.update_in(cx, |this, window, cx| {
            this.model.split("p1", super::Axis::Column, "q1", "u1");
            this.sync(window, cx);
        });
        let (parent, other) = (team_rec("t1", None), team_rec("u1", None));
        team_list(&view, &team, &[parent.clone(), other.clone()], cx);
        cx.run_until_parked();
        let toasts = team_toasts(&view, cx);
        team_list(&view, &team, &[parent.clone(), other.clone(), team_rec("t2", Some("t1"))], cx);
        team_hold(&view, "t2", cx);
        match case {
            "parent closed" => { team_run(&view, "pane.close", json!({"pane": "p1"}), cx); }
            "parent's program ended" => {
                view.update_in(cx, |this, window, cx| { this.model.remove_pane("p1"); this.sync(window, cx); });
                team_list(&view, &team, &[other.clone(), team_rec("t2", Some("t1"))], cx);
            }
            "child ended" => team_list(&view, &team, &[parent.clone(), other.clone()], cx),
            _ => {
                view.update_in(cx, |this, window, cx| { this.model.remove_pane("p1"); this.sync(window, cx); });
                team_list(&view, &team, std::slice::from_ref(&other), cx);
            }
        }
        cx.run_until_parked();
        team_answer(&view, "t2", cx);
        team_ticks(&view, 3, cx);
        assert_eq!(team_tabs(&view, cx), [if case == "child ended" { "sp1: (t1 / u1)" } else { "sp1: u1" }], "{case}");
        let calls: Vec<_> = team_calls(&team).into_iter().filter(|c| !c.starts_with("kill")).collect();
        assert_eq!(calls, ["label t2 sp1 tb1", "keep t2 true", "label t2  ", "keep t2 false"], "taken back, once: {case}");
        assert_eq!(team_toasts(&view, cx), toasts, "{case}");
        assert!(view.update(cx, |this, _| this.pending_terminals.is_empty() && this.changing_terminals.is_empty()), "{case}");
    }
}

#[test]
fn a_child_the_core_refuses_stays_in_the_list_quietly_and_the_others_are_placed() {
    in_own_process("team_refused");
}

#[gpui::test]
fn team_refused(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_refused") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let toasts = team_toasts(&view, cx);
    // Refused: the label; only keep; the label, keep and taking them back. Last: no answer at all.
    for case in ["label", "keep", "both", "silent"] {
        team_reset(&view, &team, cx);
        {
            let mut team = team.lock().unwrap();
            match case {
                "both" => team.refuses = vec![("t2", "label"), ("t2", "keep")],
                "silent" => team.silent = Some("t2"),
                _ => team.refuses = vec![("t2", case)],
            }
        }
        team_children(&view, &team, &["t2", "t3", "t4"], cx);
        let calls = team_calls(&team).iter().filter(|c| c.contains(" t2 ")).count();
        for _ in 0..5 { team_children(&view, &team, &["t2", "t3", "t4"], cx); }
        assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t3 / t4))"], "{case}");
        assert_eq!(team_calls(&team).iter().filter(|c| c.contains(" t2 ")).count(), calls, "{case}: asked again: {:?}", team_calls(&team));
        assert!(!team.lock().unwrap().labels.get("t2").is_some_and(|l| l.contains_key("h0x.space")), "{case}: the core still has its label");
        assert_eq!(team_toasts(&view, cx), toasts, "{case}: no message");
    }
}

#[test]
fn a_child_the_person_parks_stays_hidden_and_keep_brings_it_back() {
    in_own_process("team_parked");
}

#[gpui::test]
fn team_parked(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_parked") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let toasts = team_toasts(&view, cx);
    team_children(&view, &team, &["t2"], cx);
    assert_eq!(team_run(&view, "terminal.park", json!({"terminal": "t2"}), cx)["error"], json!(null));
    for _ in 0..3 { team_children(&view, &team, &["t2"], cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"]);
    // The next child is the first of the column again, and the parked one stays away.
    team_children(&view, &team, &["t2", "t3"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t3)"]);
    // Keep, as before: a tab of its own with the focus.
    team_run(&view, "terminal.keep", json!({"terminal": "t2", "place": "tab"}), cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t3)", "sp1: t2"]);
    assert!(view.update(cx, |this, _| this.model.focused_pane() == this.model.pane_of("t2")));
    assert_eq!(team_toasts(&view, cx), toasts);
    // A Park or Keep the core refuses still says so.
    team.lock().unwrap().refuses = vec![("t2", "keep")];
    team_run(&view, "terminal.park", json!({"terminal": "t2"}), cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t3)", "sp1: t2"]);
    assert_eq!(team_toasts(&view, cx), toasts + 1);
}

#[test]
fn children_already_running_at_start_or_reconnect_get_no_pane() {
    in_own_process("team_start");
}

#[gpui::test]
fn team_start(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_start") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    view.update(cx, |this, _| this.live.clear());
    team_children(&view, &team, &["t2", "t3"], cx);
    team_children(&view, &team, &["t2", "t3"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "the first list after a start");
    team_children(&view, &team, &["t2", "t3", "t4"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t4)"]);
    // The core is lost with t5 waiting for its program; t6 starts meanwhile.
    let mut shell = team_rec("t5", Some("t1"));
    shell["argv"] = serde_json::json!(["zsh"]);
    let base: Vec<_> = [team_rec("t1", None)].into_iter().chain(["t2", "t3", "t4"].map(|c| team_rec(c, Some("t1")))).collect();
    team_list(&view, &team, &[base.clone(), vec![shell]].concat(), cx);
    cx.run_until_parked();
    view.update(cx, |this, cx| this.reconnected(team_core(&team), cx));
    team_open_machine(&view, "", cx);
    for _ in 0..2 { team_children(&view, &team, &["t2", "t3", "t4", "t5", "t6"], cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t4)"], "the first list after a reconnect");
    team_children(&view, &team, &["t2", "t3", "t4", "t5", "t6", "t7"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t4 / t7))"], "and the next one that starts");
}

/// `sp1` here with `t1`, and `m/sp1` on machine `m` with its own `t1`.
fn team_with_remote(view: &TeamView, team: &Team, cx: &mut gpui::VisualTestContext) {
    team_reset(view, team, cx);
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("m/sp1", "", "/tmp", super::Tab::new("m/tb1", "", "m/p1", "m/t1"));
        this.model.space_mut("m/sp1").unwrap().machine = Some("m".into());
        this.model.active = Some("sp1".into());
        this.away.clear();
        this.sync(window, cx);
    });
    team_open_machine(view, "m", cx);
    team_list(view, team, &[team_rec("t1", None), team_rec("m/t1", None)], cx);
    cx.run_until_parked();
}

#[test]
fn a_remote_agents_child_opens_on_its_machine_and_equal_numbers_stay_apart() {
    in_own_process("team_remote");
}

#[gpui::test]
fn team_remote(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_remote") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    let screen = team_screen(&view, &["tb1", "m/tb1"], cx);
    let base = [team_rec("t1", None), team_rec("m/t1", None)];
    let first = [&base[..], &[team_rec("m/t2", Some("m/t1"))]].concat();
    team_list(&view, &team, &first, cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "m/sp1: (m/t1 | m/t2)"]);
    // Its core knows its own ids, without the machine.
    assert_eq!(team_calls(&team), ["label m/t2 sp1 tb1", "keep m/t2 true"]);
    let both = [&first[..], &[team_rec("t2", Some("t1")), team_rec("m/t3", Some("m/t1"))]].concat();
    team_list(&view, &team, &both, cx);
    team_ticks(&view, 1, cx);
    let want = ["sp1: (t1 | t2)", "m/sp1: (m/t1 | (m/t2 / m/t3))"];
    assert_eq!(team_tabs(&view, cx), want);
    // A parent on another machine, either way round: the list only.
    let crossed = [&both[..], &[team_rec("m/t4", Some("t1")), team_rec("t3", Some("m/t1"))]].concat();
    for _ in 0..2 {
        team_list(&view, &team, &crossed, cx);
        team_ticks(&view, 2, cx);
    }
    assert_eq!(team_tabs(&view, cx), want);
    assert_eq!(team_screen(&view, &["tb1", "m/tb1"], cx), screen);
}

#[test]
fn nothing_is_placed_within_10_seconds_after_a_machine_came_back() {
    in_own_process("team_machine_back");
}

#[gpui::test]
fn team_machine_back(cx: &mut gpui::TestAppContext) {
    use std::time::{Duration, Instant};
    if !running_alone("team_machine_back") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let machine = |state: &str, cx: &mut gpui::VisualTestContext| {
        let list = serde_json::json!({"machines": [{"name": "m", "state": state, "since_ms": 1}]});
        view.update_in(cx, |this, window, cx| { this.documents_updated(Some(list), vec![], window, cx); });
    };
    for (secs, placed) in [(0, false), (9, false), (11, true)] {
        team_with_remote(&view, &team, cx);
        let base = [team_rec("t1", None), team_rec("m/t1", None)];
        machine("connecting", cx);
        team_list(&view, &team, &base, cx);
        machine("connected", cx);
        team_open_machine(&view, "m", cx);
        view.update(cx, |this, _| *this.away.get_mut("m").expect("seen away") = Instant::now().checked_sub(Duration::from_secs(secs)).unwrap());
        let back = [&base[..], &[team_rec("m/t2", Some("m/t1")), team_rec("t2", Some("t1"))]].concat();
        for _ in 0..2 {
            team_list(&view, &team, &back, cx);
            team_ticks(&view, 1, cx);
        }
        // The local one is never held up by it.
        let remote = if placed { "m/sp1: (m/t1 | m/t2)" } else { "m/sp1: m/t1" };
        assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)", remote], "{secs} s after");
    }
}

#[test]
fn the_10_seconds_begin_when_the_machine_is_back_not_when_it_was_last_seen_away() {
    in_own_process("team_machine_seen_back");
}

/// Machines are asked every few seconds: 4 s after it was last seen away it is found back,
/// and 7 s after that its cached list may still be replaced.
#[gpui::test]
fn team_machine_seen_back(cx: &mut gpui::TestAppContext) {
    use std::time::Duration;
    if !running_alone("team_machine_seen_back") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    for (state, secs) in [("connecting", 4), ("connected", 7)] {
        let list = serde_json::json!({"machines": [{"name": "m", "state": state, "since_ms": 1}]});
        view.update_in(cx, |this, window, cx| {
            this.documents_updated(Some(list), vec![], window, cx);
            let away = this.away.get_mut("m").expect("seen away");
            *away = away.checked_sub(Duration::from_secs(secs)).unwrap();
        });
    }
    team_open_machine(&view, "m", cx);
    team_list(&view, &team, &[team_rec("t1", None), team_rec("m/t1", None), team_rec("m/t2", Some("m/t1"))], cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "m/sp1: m/t1"]);
}

#[test]
fn two_parents_children_are_placed_at_once_and_a_slow_one_holds_up_nobody() {
    in_own_process("team_two_parents");
}

#[gpui::test]
fn team_two_parents(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_two_parents") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    let recs = [
        team_rec("t1", None), team_rec("m/t1", None),
        team_rec("m/t2", Some("m/t1")), team_rec("m/t3", Some("m/t1")), team_rec("t2", Some("t1")), team_rec("t3", Some("t1")),
    ];
    team_list(&view, &team, &recs, cx);
    assert!(team_waits(&view, "m/t2", cx) && team_waits(&view, "t2", cx), "both at once");
    assert!(!team_waits(&view, "m/t3", cx) && !team_waits(&view, "t3", cx), "one after the other for each parent");
    // The remote answer stays away for a while.
    team_hold(&view, "m/t2", cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx)[0], "sp1: (t1 | (t2 / t3))");
    team_answer(&view, "m/t2", cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3))", "m/sp1: (m/t1 | (m/t2 / m/t3))"]);
}

#[test]
fn the_persons_own_splits_and_dragged_sizes_stay_as_they_are() {
    in_own_process("team_own_splits");
}

#[gpui::test]
fn team_own_splits(cx: &mut gpui::TestAppContext) {
    use super::Span;
    if !running_alone("team_own_splits") { return; }
    let (view, cx, team) = open_team(cx, 2600.0, 900.0);
    // (u1 / u2) | t1 | u3, dragged to 1 : 3 : 0.5, and u1 : u2 to 0.4 : 1.6.
    view.update_in(cx, |this, window, cx| {
        this.model.split("p1", super::Axis::Row, "q3", "u3");
        this.model.split("p1", super::Axis::Row, "q1", "u1");
        let tab = this.model.tab_mut("tb1").unwrap();
        assert!(tab.root.swap("p1", "q1"));
        this.model.split("q1", super::Axis::Column, "q2", "u2");
        let tab = this.model.tab_mut("tb1").unwrap();
        let column = tab.root.parent_of("q1").unwrap().id.clone();
        for (id, weight) in [(column.as_str(), 1.0), ("p1", 3.0), ("q3", 0.5), ("q1", 0.4), ("q2", 1.6)] {
            tab.root.find_mut(id).unwrap().size = Some(Span::Weight { weight });
        }
        tab.focus("p1");
        this.sync(window, cx);
    });
    let base: Vec<_> = [team_rec("t1", None)].into_iter().chain(["u1", "u2", "u3"].map(|u| team_rec(u, None))).collect();
    team_list(&view, &team, &base, cx);
    cx.run_until_parked();
    assert_eq!(team_tabs(&view, cx), ["sp1: ((u1 / u2) | t1 | u3)"]);
    let own = |cx: &mut gpui::VisualTestContext| ["u1", "u2", "u3"].map(|u| team_grid(&view, u, cx));
    let (sizes, screen) = (own(cx), team_screen(&view, &["tb1"], cx));
    let mut recs = base;
    let mut parent = None;
    for (child, want) in [("t2", "sp1: ((u1 / u2) | t1 | t2 | u3)"), ("t3", "sp1: ((u1 / u2) | t1 | (t2 / t3) | u3)"), ("t4", "sp1: ((u1 / u2) | t1 | (t2 / t3 / t4) | u3)")] {
        recs.push(team_rec(child, Some("t1")));
        team_list(&view, &team, &recs, cx);
        team_ticks(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), [want]);
        // One more line between the panes takes a column at most.
        for (now, was) in own(cx).iter().zip(&sizes) {
            assert!(now.0.abs_diff(was.0) <= 1 && now.1 == was.1, "{child}: {now:?} was {was:?}");
        }
        let now = team_grid(&view, "t1", cx);
        assert_eq!(*parent.get_or_insert(now), now, "{child}");
        assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    }
    // The person widens the parent and moves a child to the left; both stay for the next child.
    view.update_in(cx, |this, window, cx| {
        this.model.split("p1", super::Axis::Column, "q4", "u4");
        this.model.tab_mut("tb1").unwrap().root.find_mut("p1").unwrap().size = Some(Span::Weight { weight: 1.7 });
        this.model.tab_mut("tb1").unwrap().focus("q4");
        this.sync(window, cx);
    });
    let gone = view.update(cx, |this, _| this.model.pane_of("t4").unwrap());
    team_run(&view, "pane.close", serde_json::json!({"pane": gone}), cx);
    recs.retain(|r| r["address"] != "t4");
    recs.push(team_rec("u4", None));
    team_list(&view, &team, &recs, cx);
    cx.run_until_parked();
    let (sizes, screen) = (["u1", "u2", "u3", "u4", "t1"].map(|u| team_grid(&view, u, cx)), team_screen(&view, &["tb1"], cx));
    recs.push(team_rec("t5", Some("t1")));
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: ((u1 / u2) | (t1 / u4) | (t2 / t3 / t5) | u3)"]);
    assert_eq!(["u1", "u2", "u3", "u4", "t1"].map(|u| team_grid(&view, u, cx)), sizes);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
}

#[test]
fn placed_panes_come_back_in_the_same_places_after_a_restart() {
    in_own_process("team_restart");
}

#[gpui::test]
fn team_restart(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_restart") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let children = ["t2", "t3", "t4", "t5"];
    team_children(&view, &team, &children, cx);
    let tabs = team_tabs(&view, cx);
    let sizes = children.map(|c| team_grid(&view, c, cx));
    let kept = view.update(cx, |this, _| serde_json::to_string(&crate::mirror::Document::capture(&this.model, None)).unwrap());
    view.update_in(cx, |this, window, cx| {
        this.model = crate::model::Model::default();
        this.live.clear();
        this.listed_once = false;
        serde_json::from_str::<crate::mirror::Document>(&kept).unwrap().replace(&mut this.model, None);
        this.sync(window, cx);
    });
    for _ in 0..2 { team_children(&view, &team, &children, cx); }
    assert_eq!(team_tabs(&view, cx), tabs);
    assert_eq!(tabs, ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5"]);
    assert_eq!(children.map(|c| team_grid(&view, c, cx)), sizes);
    // A child started after it still joins.
    team_children(&view, &team, &["t2", "t3", "t4", "t5", "t6"], cx);
    let now = team_tabs(&view, cx);
    assert!(now.len() == 3 && tabs.iter().all(|t| now.contains(t)) && now.contains(&"sp1: t6".to_owned()), "{now:?}");
}

#[test]
fn closing_the_parent_leaves_its_placed_child_and_closing_the_child_ends_only_it() {
    in_own_process("team_close");
}

#[gpui::test]
fn team_close(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_close") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let kills = || team_calls(&team).into_iter().filter(|c| c.starts_with("kill")).collect::<Vec<_>>();
    for (closed, left) in [("t1", "sp1: t2"), ("t2", "sp1: t1")] {
        team_reset(&view, &team, cx);
        // Listed again: the window has seen the core's label for it.
        for _ in 0..2 { team_children(&view, &team, &["t2"], cx); }
        let pane = view.update(cx, |this, _| this.model.pane_of(closed).unwrap());
        team_run(&view, "pane.close", json!({"pane": pane}), cx);
        assert_eq!(kills(), [format!("kill {closed}")]);
        assert_eq!(team_tabs(&view, cx), [left]);
    }
}

#[test]
fn closing_the_parent_right_after_the_split_leaves_the_child_too() {
    in_own_process("team_close_at_once");
}

/// The child is on screen, so it is kept (Decisions; case 17), whether or not a listing
/// with its new label has come since.
#[gpui::test]
fn team_close_at_once(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_close_at_once") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_children(&view, &team, &["t2"], cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"]);
    team_run(&view, "pane.close", serde_json::json!({"pane": "p1"}), cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t2"]);
    let kills: Vec<_> = team_calls(&team).into_iter().filter(|c| c.starts_with("kill")).collect();
    assert_eq!(kills, ["kill t1"]);
}

#[test]
fn a_child_with_an_empty_long_or_foreign_name_gets_its_tab() {
    in_own_process("team_names");
}

#[gpui::test]
fn team_names(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_names") { return; }
    let (view, cx, team) = open_team(cx, 700.0, 900.0);
    let names = ["n".repeat(200), "\u{1f600}\u{1f469}\u{200d}\u{1f4bb} fix".to_owned(), "\u{5ea}\u{5d9}\u{5e7}\u{5d5}\u{5df} \u{627}\u{644}\u{627}\u{62e}\u{62a}\u{628}\u{627}\u{631}".to_owned(), String::new()];
    let recs: Vec<_> = [team_rec("t1", None)].into_iter().chain(names.iter().enumerate().map(|(i, name)| {
        let mut rec = team_rec(&format!("t{}", i + 2), Some("t1"));
        rec["name"] = name.clone().into();
        rec
    })).collect();
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 5, cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let tabs: Vec<String> = view.update(cx, |this, _| this.model.space("sp1").unwrap().tabs.iter().map(|t| t.name.clone()).collect());
    assert!(tabs.len() == 5 && names[..3].iter().all(|n| tabs.contains(n)), "{tabs:?}");
    assert!(tabs[1..].iter().all(|t| !t.is_empty()), "a child without a name still has a tab to click: {tabs:?}");
}

// The pane of a child closes when its task is done (TEAM-8).

/// `team_rec` after its second turn, which it reported.
fn team_done(addr: &str, parent: Option<&str>) -> serde_json::Value {
    let mut rec = team_rec(addr, parent);
    rec["status"] = "idle".into();
    rec["turn"] = serde_json::json!(2);
    rec["last_report"] = serde_json::json!({"turn": 1});
    rec
}

fn team_with_status(addr: &str, parent: Option<&str>, status: &str) -> serde_json::Value {
    let mut rec = team_rec(addr, parent);
    rec["status"] = status.into();
    rec
}

/// `secs` go by for every child whose task is done, then one tick.
fn team_pass(view: &TeamView, secs: u64, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |this, _| {
        for since in this.auto_panes.values_mut().flatten() {
            *since = since.checked_sub(std::time::Duration::from_secs(secs)).unwrap();
        }
    });
    team_ticks(view, 1, cx);
}

/// The children that have a pane.
fn team_shown(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    let mut shown = view.update(cx, |this, _| this.model.all_addresses());
    shown.retain(|a| a != "t1");
    shown.sort();
    shown
}

#[test]
fn a_childs_pane_closes_10_seconds_after_its_reported_task_and_the_session_runs_on() {
    in_own_process("team_task_done");
}

/// Cases 1, 5 and 6: one with its own tab, one of the column, then the last two together.
#[gpui::test]
fn team_task_done(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_task_done") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let (full, screen, toasts) = (team_grid(&view, "t1", cx), team_screen(&view, &["tb1"], cx), team_toasts(&view, cx));
    let all = ["t2", "t3", "t4", "t5"];
    team_children(&view, &team, &all, cx);
    let placed = team_calls(&team).len();
    let recs = |done: &[&str]| -> Vec<serde_json::Value> {
        [team_rec("t1", None)].into_iter().chain(all.iter().map(|a| if done.contains(a) { team_done(a, Some("t1")) } else { team_with_status(a, Some("t1"), "working") })).collect()
    };
    let steps: [(&[&str], &[&str]); 3] = [
        (&["t5"], &["sp1: (t1 | (t2 / t3 / t4))"]),
        (&["t5", "t3"], &["sp1: (t1 | (t2 / t4))"]),
        (&all, &["sp1: t1"]),
    ];
    for (done, want) in steps {
        let before = team_tabs(&view, cx);
        team_list(&view, &team, &recs(done), cx);
        team_pass(&view, 9, cx);
        assert_eq!(team_tabs(&view, cx), before, "9 s after {done:?}");
        team_pass(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), want, "10 s after {done:?}");
        assert_eq!(team_screen(&view, &["tb1"], cx), screen, "{done:?}");
    }
    assert_eq!(team_grid(&view, "t1", cx), full, "the main session has the full width again");
    // Parked, not ended; and listed again and again it stays that way.
    for _ in 0..3 { team_list(&view, &team, &recs(&all), cx); team_pass(&view, 60, cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"]);
    let mut calls = team_calls(&team).split_off(placed);
    calls.sort();
    let mut parked: Vec<String> = all.iter().flat_map(|a| [format!("label {a}  "), format!("keep {a} false")]).collect();
    parked.sort();
    assert_eq!(calls, parked, "each parked once");
    assert!(view.update(cx, |this, _| all.iter().all(|a| this.live.contains_key(*a))), "still in the list");
    assert_eq!(team_toasts(&view, cx), toasts);

    // Opened again by the person: it stays, without the keyboard too.
    team_run(&view, "terminal.keep", json!({"terminal": "t2", "place": "tab"}), cx);
    team_run(&view, "pane.focus", json!({"pane": "p1"}), cx);
    for _ in 0..3 { team_list(&view, &team, &recs(&all), cx); team_pass(&view, 60, cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "sp1: t2"]);

    // The main session and the panes the person made, all done and reported: only t2 closes.
    team_reset(&view, &team, cx);
    view.update_in(cx, |this, window, cx| {
        this.model.split("p1", super::Axis::Row, "q1", "u1");
        this.model.split("q1", super::Axis::Column, "q2", "u2");
        this.model.tab_mut("tb1").unwrap().focus("q1");
        this.sync(window, cx);
    });
    let own = [team_done("t1", None), team_done("u1", None), team_done("u2", Some("t1"))];
    team_list(&view, &team, &own, cx);
    team_ticks(&view, 1, cx);
    let before = team_tabs(&view, cx);
    team_list(&view, &team, &[&own[..], &[team_done("t2", Some("t1"))]].concat(), cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_shown(&view, cx), ["t2", "u1", "u2"]);
    for _ in 0..2 { team_pass(&view, 60, cx); }
    assert_eq!(team_tabs(&view, cx), before);
}

#[test]
fn a_childs_pane_closes_10_seconds_after_the_report_event_alone() {
    in_own_process("team_report_event");
}

/// The turn has ended; the core then sends the report as an event, with no new listing.
#[gpui::test]
fn team_report_event(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_report_event") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let mut late = team_done("t2", Some("t1"));
    late["last_report"] = json!({"turn": 0});
    let mut lines = crate::core_link::EventLines::new(&json!({"seq": 1, "terminals": [team_rec("t1", None), late]}));
    let list = |lines: &crate::core_link::EventLines, cx: &mut gpui::VisualTestContext| {
        team_list(&view, &team, lines.live()["terminals"].as_array().unwrap(), cx);
    };
    list(&lines, cx);
    team_ticks(&view, 2, cx);
    for _ in 0..2 { team_pass(&view, 60, cx); }
    assert_eq!(team_shown(&view, cx), ["t2"], "not reported yet");
    let event = json!({"method": "event", "params": {"seq": 2, "type": "report", "terminal": "t2", "data": {"last_report": {"turn": 1, "text": "done"}}}});
    assert!(lines.push(format!("{event}\n").as_bytes()).terminals, "the window lists again");
    list(&lines, cx);
    team_pass(&view, 9, cx);
    assert_eq!(team_shown(&view, cx), ["t2"], "9 s after the event");
    team_pass(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "10 s after the event");
}

#[test]
fn only_a_done_and_reported_task_with_nothing_running_below_it_closes_the_pane() {
    in_own_process("team_task_states");
}

/// Cases 2 and 7, and an older core.
#[gpui::test]
fn team_task_states(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_task_states") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let t2 = |patch: serde_json::Value| {
        let mut rec = team_done("t2", Some("t1"));
        rec.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
        vec![team_rec("t1", None), rec]
    };
    let with = |others: &[serde_json::Value]| [&t2(json!({}))[..], others].concat();
    let mut cases = vec![
        ("done", t2(json!({})), true),
        ("no status", t2(json!({"status": null})), true),
        ("the first turn", t2(json!({"turn": 1, "last_report": {"turn": 0}})), true),
        ("needs an answer, as a report", t2(json!({"status": {"state": "blocked", "app": "claude"}})), false),
        ("an older core", t2(json!({"last_report": null})), false),
        ("a report without a turn", t2(json!({"last_report": {}})), false),
        ("a report with a broken turn", t2(json!({"last_report": {"turn": "1"}})), false),
        ("no turn", t2(json!({"turn": null})), false),
        ("reported an earlier turn", t2(json!({"turn": 3})), false),
        ("reported a turn that hasn't ended", t2(json!({"last_report": {"turn": 2}})), false),
        ("the last number there is", t2(json!({"turn": 0, "last_report": {"turn": u64::MAX}})), false),
        ("the main session works", vec![team_with_status("t1", None, "working"), team_done("t2", Some("t1"))], true),
        ("another child works", with(&[team_with_status("t3", Some("t1"), "working")]), true),
        ("its own child is idle", with(&[team_with_status("t3", Some("t2"), "idle")]), true),
    ];
    for status in ["working", "blocked", "error"] {
        cases.push((status, t2(json!({"status": status})), false));
        cases.push((status, with(&[team_with_status("t3", Some("t2"), status)]), false));
        cases.push((status, with(&[team_with_status("t3", Some("t2"), "idle"), team_with_status("t4", Some("t3"), status)]), false));
    }
    for (case, recs, closes) in cases {
        team_reset(&view, &team, cx);
        // A session is placed when its parent was listed before it.
        for n in 2..=recs.len() { team_list(&view, &team, &recs[..n], cx); team_ticks(&view, 2, cx); }
        assert_eq!(team_shown(&view, cx).len(), recs.len() - 1, "all placed: {case}");
        for _ in 0..2 { team_pass(&view, 60, cx); }
        assert_eq!(!team_shown(&view, cx).contains(&"t2".to_owned()), closes, "{case}: {recs:?}");
    }
}

#[test]
fn the_10_seconds_start_again_when_the_task_was_not_done_in_between() {
    in_own_process("team_task_again");
}

/// Case 4. Its own child t3 never reports, so only t2 is about to close.
#[gpui::test]
fn team_task_again(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_task_again") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let recs = |t2: serde_json::Value, t3: &str| vec![team_rec("t1", None), t2, team_with_status("t3", Some("t2"), t3)];
    let mut late = team_done("t2", Some("t1"));
    late["last_report"] = json!({"turn": 0});
    let done = recs(team_done("t2", Some("t1")), "idle");
    for (case, between) in [
        ("works again", recs(team_with_status("t2", Some("t1"), "working"), "idle")),
        ("needs an answer", recs(team_with_status("t2", Some("t1"), "blocked"), "idle")),
        ("the report comes after the turn's end", recs(late, "idle")),
        ("its own child works", recs(team_done("t2", Some("t1")), "working")),
        ("an empty listing", vec![]),
    ] {
        team_reset(&view, &team, cx);
        // t3 is placed when its parent was listed before it.
        for n in 2..=3 { team_list(&view, &team, &done[..n], cx); team_ticks(&view, 2, cx); }
        team_pass(&view, 9, cx);
        team_list(&view, &team, &between, cx);
        for _ in 0..2 { team_pass(&view, 60, cx); }
        assert_eq!(team_shown(&view, cx), ["t2", "t3"], "{case}");
        team_list(&view, &team, &done, cx);
        team_pass(&view, 9, cx);
        assert_eq!(team_shown(&view, cx), ["t2", "t3"], "9 s after: {case}");
        team_pass(&view, 1, cx);
        assert_eq!(team_shown(&view, cx), ["t3"], "10 s after: {case}");
    }
}

#[test]
fn a_childs_pane_the_person_used_stays_when_its_task_is_done() {
    in_own_process("team_task_touched");
}

/// Case 3: t2 and t3 are done for 5 s, the person does something and goes back to the main
/// session. What they didn't touch closes.
#[gpui::test]
fn team_task_touched(cx: &mut gpui::TestAppContext) {
    use gpui::{MouseButton, point, px};
    use serde_json::json;
    if !running_alone("team_task_touched") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let recs = |children: &[&str]| -> Vec<_> { [team_rec("t1", None)].into_iter().chain(children.iter().map(|c| team_done(c, Some("t1")))).collect() };
    let pane = |addr: &str, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.model.pane_of(addr).unwrap());
    let cases: [(&str, &[&str]); 14] = [
        ("nothing", &[]),
        ("the main pane zoomed", &[]),
        ("the shared tab renamed", &[]),
        ("focused", &["t2"]),
        ("typed into", &["t2"]),
        ("Keep", &["t2"]),
        ("zoomed", &["t2"]),
        ("swapped to the left", &["t2"]),
        ("the main pane swapped with it", &["t2"]),
        ("dragged", &["t2"]),
        ("the main pane dropped on it", &["t2"]),
        ("resized", &["t2"]),
        ("the column resized", &["t2", "t3"]),
        ("the column's divider dragged", &["t2", "t3"]),
    ];
    for (case, stay) in cases {
        team_reset(&view, &team, cx);
        team_list(&view, &team, &recs(&["t2", "t3"]), cx);
        team_ticks(&view, 2, cx);
        team_pass(&view, 5, cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let t2 = pane("t2", cx);
        let (main, child) = view.update(cx, |this, _| { let b = this.bounds.borrow(); (b["p1"], b[&t2]) });
        // From one point to another with the button held.
        let release = |to: gpui::Point<gpui::Pixels>, cx: &mut gpui::VisualTestContext| {
            cx.simulate_mouse_move(to, MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
        };
        let run = |name: &str, args: serde_json::Value, cx: &mut gpui::VisualTestContext| { team_run(&view, name, args, cx); };
        match case {
            "nothing" => {}
            "the main pane zoomed" => run("pane.zoom", json!({"pane": "p1"}), cx),
            "the shared tab renamed" => run("tab.rename", json!({"id": "tb1", "name": "mine"}), cx),
            "focused" => run("pane.focus", json!({"pane": t2}), cx),
            // Dictation or a drop: it never had the keyboard.
            "typed into" => view.update(cx, |this, cx| this.terms[&t2].view.update(cx, |v, _| {
                v.plug_in();
                assert!(v.type_text("x"));
            })),
            "Keep" => run("terminal.keep", json!({"terminal": "t2", "place": "tab"}), cx),
            "zoomed" => for _ in 0..2 { run("pane.zoom", json!({"pane": t2}), cx) },
            "swapped to the left" => run("pane.swap", json!({"pane": t2, "direction": "left"}), cx),
            "the main pane swapped with it" => run("pane.swap", json!({"pane": "p1", "target": t2}), cx),
            "dragged" => {
                view.update(cx, |this, cx| this.pane_press(&t2, child.center(), cx));
                release(point(main.left() + px(5.0), main.center().y), cx);
            }
            "the main pane dropped on it" => {
                view.update(cx, |this, cx| this.pane_press("p1", main.center(), cx));
                release(point(child.center().x, child.bottom() - px(5.0)), cx);
            }
            "resized" => run("layout.resize", json!({"id": t2, "weight": 1.5}), cx),
            "the column resized" => {
                let column = view.update(cx, |this, _| this.model.tab("tb1").unwrap().root.parent_of(&t2).unwrap().id.clone());
                run("layout.resize", json!({"id": column, "weight": 1.5}), cx);
            }
            _ => {
                let was = team_grid(&view, "t1", cx);
                // Without a gap the pane after it covers the other half of the handle.
                let divider = point(main.right() - px(2.0), main.center().y);
                cx.simulate_mouse_move(divider, None, gpui::Modifiers::default());
                cx.simulate_mouse_down(divider, MouseButton::Left, gpui::Modifiers::default());
                release(divider - point(px(100.0), px(0.0)), cx);
                assert!(team_grid(&view, "t1", cx).0 < was.0, "the divider moved");
            }
        }
        if matches!(case, "swapped to the left" | "the main pane swapped with it" | "dragged" | "the main pane dropped on it") {
            assert_ne!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3))"], "{case}: it moved");
        }
        run("pane.focus", json!({"pane": "p1"}), cx);
        for _ in 0..2 { team_pass(&view, 60, cx); }
        assert_eq!(team_shown(&view, cx), stay, "{case}");
        assert_eq!(view.update(cx, |this, _| this.model.focused_pane()).as_deref(), Some("p1"), "{case}");
    }
    // A tab with only t5 in it: shown, renamed or moved it stays; t6's tab closes.
    for (case, extra) in [("tab.select", None), ("tab.rename", Some(("name", json!("mine")))), ("tab.move", Some(("index", json!(1))))] {
        team_reset(&view, &team, cx);
        let children = ["t2", "t3", "t4", "t5", "t6"];
        team_list(&view, &team, &recs(&children), cx);
        team_ticks(&view, 5, cx);
        assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6"]);
        let t5 = pane("t5", cx);
        let tab = view.update(cx, |this, _| this.model.tab_of(&t5).unwrap().id.clone());
        let mut args = json!({"id": tab});
        if let Some((key, value)) = extra { args[key] = value; }
        let reply = team_run(&view, case, args, cx);
        assert!(reply.get("error").is_none(), "{case}: {reply}");
        team_run(&view, "tab.select", json!({"id": "tb1"}), cx);
        for _ in 0..2 { team_pass(&view, 60, cx); }
        assert_eq!(team_shown(&view, cx), ["t5"], "{case}");
    }
}

#[test]
fn a_childs_pane_stays_when_the_core_refuses_or_after_a_restart_and_goes_once_when_the_child_ends() {
    in_own_process("team_task_lost");
}

#[gpui::test]
fn team_task_lost(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_task_lost") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let toasts = team_toasts(&view, cx);
    let done = [team_rec("t1", None), team_done("t2", Some("t1"))];
    for case in ["label", "keep", "restart", "ended"] {
        team_reset(&view, &team, cx);
        team_list(&view, &team, &done, cx);
        team_ticks(&view, 1, cx);
        team_pass(&view, 5, cx);
        let placed = team_calls(&team).len();
        match case {
            "restart" => {
                let kept = view.update(cx, |this, _| serde_json::to_string(&crate::mirror::Document::capture(&this.model, None)).unwrap());
                view.update_in(cx, |this, window, cx| {
                    this.model = crate::model::Model::default();
                    this.live.clear();
                    this.listed_once = false;
                    // As a new window starts.
                    this.auto_panes.clear();
                    serde_json::from_str::<crate::mirror::Document>(&kept).unwrap().replace(&mut this.model, None);
                    this.sync(window, cx);
                });
                team_list(&view, &team, &done, cx);
            }
            "ended" => {
                team.lock().unwrap().ended = Some("t2");
                team_list(&view, &team, &done[..1], cx);
            }
            refused => team.lock().unwrap().refuses = vec![("t2", refused)],
        }
        team_pass(&view, 60, cx);
        let calls = team_calls(&team).split_off(placed);
        let asked: &[&str] = match case { "label" => &["label t2  "], "keep" => &["label t2  ", "keep t2 false", "label t2 sp1 tb1", "keep t2 true"], _ => &[] };
        assert_eq!(calls, asked, "{case}");
        for _ in 0..3 {
            team_list(&view, &team, if case == "ended" { &done[..1] } else { &done }, cx);
            team_pass(&view, 60, cx);
        }
        assert_eq!(team_tabs(&view, cx), [if case == "ended" { "sp1: t1" } else { "sp1: (t1 | t2)" }], "{case}");
        assert_eq!(team_calls(&team).len(), placed + asked.len(), "{case}: not asked again");
        assert_eq!(team_toasts(&view, cx), toasts, "{case}: no message");
        assert!(view.update(cx, |this, _| this.pending_terminals.is_empty() && this.changing_terminals.is_empty()), "{case}");
    }
}

#[test]
fn a_remote_childs_pane_stays_while_its_machine_is_away_and_the_wait_starts_again() {
    in_own_process("team_task_remote");
}

/// Case 8. t2 here has the same number as m/t2 and still works.
#[gpui::test]
fn team_task_remote(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_task_remote") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    let machine = |state: &str, cx: &mut gpui::VisualTestContext| {
        let list = serde_json::json!({"machines": [{"name": "m", "state": state, "since_ms": 1}]});
        view.update_in(cx, |this, window, cx| { this.documents_updated(Some(list), vec![], window, cx); });
    };
    machine("connected", cx);
    team_open_machine(&view, "m", cx);
    view.update(cx, |this, _| this.away.clear());
    let recs = [team_rec("t1", None), team_rec("m/t1", None), team_with_status("t2", Some("t1"), "working"), team_done("m/t2", Some("m/t1"))];
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 1, cx);
    let both = ["sp1: (t1 | t2)", "m/sp1: (m/t1 | m/t2)"];
    assert_eq!(team_tabs(&view, cx), both);
    let screen = team_screen(&view, &["tb1", "m/tb1"], cx);
    team_pass(&view, 9, cx);
    machine("connecting", cx);
    for _ in 0..2 {
        team_list(&view, &team, &recs, cx);
        team_pass(&view, 60, cx);
    }
    assert_eq!(team_tabs(&view, cx), both, "away");
    machine("connected", cx);
    team_open_machine(&view, "m", cx);
    team_list(&view, &team, &recs, cx);
    team_pass(&view, 9, cx);
    assert_eq!(team_tabs(&view, cx), both, "9 s after it came back");
    team_pass(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)", "m/sp1: m/t1"]);
    assert_eq!(team_calls(&team)[4..], ["label m/t2  ", "keep m/t2 false"]);
    assert_eq!(team_screen(&view, &["tb1", "m/tb1"], cx), screen);
}

#[test]
fn a_childs_pane_the_person_uses_while_the_core_is_asked_to_close_it_stays() {
    in_own_process("team_task_used_late");
}

/// A slow core or machine: the 10 s are over, the answer is not there yet.
#[gpui::test]
fn team_task_used_late(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_task_used_late") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for case in ["nothing", "focused", "looked at", "typed into", "Keep"] {
        team_reset(&view, &team, cx);
        team_list(&view, &team, &[team_rec("t1", None), team_done("t2", Some("t1"))], cx);
        team_ticks(&view, 1, cx);
        let (pane, placed) = (view.update(cx, |this, _| this.model.pane_of("t2").unwrap()), team_calls(&team).len());
        let held = view.update_in(cx, |this, window, cx| {
            let since = this.auto_panes.get_mut("t2").and_then(Option::as_mut).expect("t2 is done");
            *since = since.checked_sub(std::time::Duration::from_secs(10)).unwrap();
            this.tend_terminals(false, window, cx);
            this.pending_terminals.remove("t2").expect("the core is asked")
        });
        cx.run_until_parked();
        view.update(cx, |this, _| this.pending_terminals.insert("t2".into(), held));
        match case {
            "nothing" => {}
            "focused" => { team_run(&view, "pane.focus", json!({"pane": pane}), cx); }
            "looked at" => for to in [pane.as_str(), "p1"] { team_run(&view, "pane.focus", json!({"pane": to}), cx); },
            "typed into" => view.update(cx, |this, cx| this.terms[&pane].view.update(cx, |v, _| {
                v.plug_in();
                assert!(v.type_text("x"));
            })),
            _ => { team_run(&view, "terminal.keep", json!({"terminal": "t2", "place": "tab"}), cx); }
        }
        team_answer(&view, "t2", cx);
        team_ticks(&view, 1, cx);
        // Taken by the person: the core gets its labels and keep back, so it is placed after a restart too.
        let asked: &[&str] = if case == "nothing" { &["label t2  ", "keep t2 false"] } else { &["label t2  ", "keep t2 false", "label t2 sp1 tb1", "keep t2 true"] };
        assert_eq!(team_calls(&team).split_off(placed), asked, "{case}");
        // And it stays from now on, with the keyboard back in the main session.
        team_run(&view, "pane.focus", json!({"pane": "p1"}), cx);
        for _ in 0..2 {
            team_list(&view, &team, &[team_rec("t1", None), team_done("t2", Some("t1"))], cx);
            team_pass(&view, 60, cx);
        }
        assert_eq!(team_tabs(&view, cx), [if case == "nothing" { "sp1: t1" } else { "sp1: (t1 | t2)" }], "{case}");
        assert_eq!(team_calls(&team).len(), placed + asked.len(), "{case}");
    }
}

// Only the main session (TEAM-9): the sessions it started are hidden and run on.

/// What is on screen: the shown tab, or its zoomed pane.
fn team_on_screen(view: &TeamView, cx: &mut gpui::VisualTestContext) -> String {
    view.update(cx, |this, _| this.model.active_tab().map(|t| team_shape(t.shown())).unwrap_or_default())
}

/// Each main session shown alone with the number of its hidden sessions, and the tabs
/// left out: `t1:5 hides t5, t6`. Empty: nothing is hidden and nobody is shown alone.
fn team_hides(view: &TeamView, cx: &mut gpui::VisualTestContext) -> String {
    view.update(cx, |this, _| {
        let mains: Vec<String> = this.model.tabs().filter(|t| t.only).map(|t| {
            let main = t.zoomed.as_deref().and_then(|p| t.root.find(p)).and_then(|n| n.terminal()).expect("alone is zoomed");
            format!("{main}:{}", this.hidden_sessions(main, &t.id))
        }).collect();
        let tabs: Vec<String> = this.model.tabs().filter(|t| this.model.hidden.contains(&t.id)).map(|t| team_shape(&t.root)).collect();
        assert!(this.model.hidden.len() == tabs.len(), "a tab that is gone is still hidden");
        if tabs.is_empty() { mains.join(" ") } else { format!("{} hides {}", mains.join(" "), tabs.join(", ")) }
    })
}

/// `args` with the terminal in `pane` or `id` replaced by its pane or tab.
fn team_place(view: &TeamView, mut args: serde_json::Value, cx: &mut gpui::VisualTestContext) -> serde_json::Value {
    view.update(cx, |this, _| {
        for key in ["pane", "id"] {
            let Some(pane) = args[key].as_str().and_then(|a| this.model.pane_of(a)) else { continue };
            args[key] = if key == "pane" { pane.into() } else { this.model.tab_of(&pane).unwrap().id.clone().into() };
        }
    });
    args
}

#[test]
fn one_key_shows_only_the_main_session_and_again_brings_all_back_in_their_places() {
    in_own_process("team_only_main");
}

/// Six sessions of t1, one of them beside the person's u2, and the person's u1 in its own tab;
/// a mod notes what the headers and tab bars get.
#[gpui::test]
fn team_only_main(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_only_main") { return; }
    let probe = r#"import { View, div } from "gpui-kit";
import { panes, spaces, trees, setShared } from "h0x";
export default class Probe extends View {
  render() {
    const names = (tab) => panes().filter((p) => p.tab === tab.id).map((p) => p.terminal).join("+");
    setShared("team.seen", {
      button: panes().filter((p) => p.hidden != null).map((p) => `${p.terminal}: ${p.hidden} hidden, ${p.needs_you}`),
      tabs: spaces().flatMap((s) => s.tabs).map((t) => names(t) + (t.hidden === false ? "" : ` hidden ${t.hidden}`)),
      kept: (trees() ?? []).flatMap((s) => s.tabs).length,
    });
    return div();
  }
}
"#;
    let layout = json!({"id": "root", "type": "row", "children": [
        {"id": "probe", "type": "block", "size": {"px": 40}, "content": {"mod": "team-probe"}},
        {"id": "context", "type": "block", "content": {"tab": "active"}}
    ]});
    let (view, cx, team) = open_team_mod(cx, "team-probe", probe, layout, 1840.0, 900.0);
    let seen = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        crate::mods::shared("team.seen").expect("the mod has drawn")
    };
    view.update_in(cx, |this, window, cx| {
        assert!(this.model.add_tab_behind("sp1", super::Tab::new("tb8", "", "q7", "t7")));
        assert!(this.model.split_behind("q7", super::Axis::Row, "q2", "u2"));
        assert!(this.model.add_tab_behind("sp1", super::Tab::new("tb9", "", "q1", "u1")));
        this.sync(window, cx);
    });
    let mut recs = vec![team_rec("t1", None), team_rec("u1", None), team_rec("u2", None), team_with_status("t7", Some("t1"), "blocked")];
    team_list(&view, &team, &recs, cx);
    cx.run_until_parked();
    recs.extend([("t2", "blocked"), ("t3", "working"), ("t4", "idle"), ("t5", "error"), ("t6", "idle")].map(|(a, status)| team_with_status(a, Some("t1"), status)));
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 6, cx);
    let tabs = ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6", "sp1: u1", "sp1: (t7 | u2)"];
    assert_eq!(team_tabs(&view, cx), tabs);
    let shown = json!({"button": [], "tabs": ["t1+t2+t3+t4", "t5", "t6", "u1", "t7+u2"], "kept": 5});
    assert_eq!(seen(cx), shown);
    let sizes = ["t1", "t2", "t3", "t4", "t5", "t6"].map(|a| team_grid(&view, a, cx));
    let placed = team_calls(&team).len();

    // The key, from one of its sessions.
    team_run(&view, "pane.focus", json!({"terminal": "t3"}), cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-shift-s" } else { "ctrl-shift-s" });
    cx.run_until_parked();
    let only = "t1:5 hides t5, t6";
    let check = |want: &str, hides: &str, case: &str, cx: &mut gpui::VisualTestContext| {
        assert_eq!(team_on_screen(&view, cx), want, "{case}");
        assert_eq!(team_hides(&view, cx), hides, "{case}");
    };
    check("t1", only, "the key", cx);
    let typing = |cx: &mut gpui::VisualTestContext| view.update_in(cx, |this, window, _| this.terms["p1"].focus.is_focused(window));
    assert!(typing(cx), "the keyboard goes to the main session");
    // t7 needs the person too; its pane beside u2 isn't hidden. A saved workspace is made of `trees()`.
    assert_eq!(seen(cx), json!({"button": ["t1: 5 hidden, 3"], "tabs": ["t1+t2+t3+t4", "t5 hidden true", "t6 hidden true", "u1", "t7+u2"], "kept": 5}));
    // One that sleeps waits for nobody, whatever it last said.
    recs[3]["asleep"] = json!(true);
    team_list(&view, &team, &recs, cx);
    assert_eq!(seen(cx)["button"], json!(["t1: 5 hidden, 2"]));
    recs[3]["asleep"] = json!(false);
    team_list(&view, &team, &recs, cx);
    assert_eq!(seen(cx)["button"], json!(["t1: 5 hidden, 3"]));

    // The next and previous tab and the number keys pass over the hidden ones; the mode stays.
    for (command, args, want) in [
        ("tab.next", json!({}), "u1"),
        ("tab.next", json!({}), "(t7 | u2)"),
        ("tab.next", json!({}), "t1"),
        ("tab.prev", json!({}), "(t7 | u2)"),
        ("tab.prev", json!({}), "u1"),
        ("tab.prev", json!({}), "t1"),
        ("tab.select", json!({"index": 2}), "u1"),
        ("tab.select", json!({"index": 3}), "(t7 | u2)"),
        ("tab.select", json!({"index": 4}), "(t7 | u2)"),
        ("tab.select", json!({"index": 1}), "t1"),
    ] {
        team_run(&view, command, args.clone(), cx);
        check(want, only, &format!("{command} {args}"), cx);
    }
    // A place among all tabs, the hidden ones counted.
    team_run(&view, "tab.move", json!({"id": "tb9", "index": 1}), cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: u1", "sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6", "sp1: (t7 | u2)"]);
    team_run(&view, "tab.move", json!({"id": "tb9", "index": 4}), cx);
    assert_eq!(team_tabs(&view, cx), tabs);

    // One that starts now is hidden too.
    let screen = team_screen(&view, &["tb1"], cx);
    recs.push(team_rec("t8", Some("t1")));
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 1, cx);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    check("t1", "t1:6 hides t5, t6, t8", "a new session", cx);

    // The button in the header.
    team_run(&view, "team.only", json!({"pane": "p1"}), cx);
    check("(t1 | (t2 / t3 / t4))", "", "again", cx);
    assert!(typing(cx));
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5", "sp1: t6", "sp1: t8", "sp1: u1", "sp1: (t7 | u2)"]);
    assert_eq!(["t1", "t2", "t3", "t4", "t5", "t6"].map(|a| team_grid(&view, a, cx)), sizes);
    assert_eq!(seen(cx), json!({"button": [], "tabs": ["t1+t2+t3+t4", "t5", "t6", "t8", "u1", "t7+u2"], "kept": 6}));
    let others: Vec<_> = team_calls(&team).split_off(placed).into_iter().filter(|c| !c.contains(" t8 ")).collect();
    assert!(others.is_empty(), "the hidden ones run on, untouched: {others:?}");
}

#[test]
fn going_to_a_hidden_session_or_losing_the_main_one_shows_everything_again() {
    in_own_process("team_only_left");
}

#[gpui::test]
fn team_only_left(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_only_left") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let full = "(t1 | (t2 / t3 / t4))";
    // In the narrow window every session has a tab of its own. "": any tab.
    let (wide, narrow) = (1800.0, 700.0);
    for (width, command, args, want) in [
        (wide, "team.only", json!({}), full),
        (wide, "team.only", json!({"pane": "t3"}), full),
        (wide, "pane.focus", json!({"terminal": "t2"}), full),
        (wide, "pane.go", json!({"direction": "right"}), full),
        (wide, "terminal.show", json!({"terminal": "t3"}), full),
        (wide, "terminal.keep", json!({"terminal": "t5", "place": "tab"}), "t5"),
        (wide, "agent.focus", json!({"terminal": "t5"}), "t5"),
        (wide, "tab.select", json!({"id": "t5"}), "t5"),
        (wide, "pane.zoom", json!({"pane": "p1"}), full),
        (wide, "pane.zoom", json!({"pane": "t2"}), "t2"),
        (wide, "pane.close", json!({"pane": "p1"}), "(t2 / t3 / t4)"),
        (narrow, "team.only", json!({}), "t1"),
        (narrow, "tab.select", json!({"id": "t4"}), "t4"),
        (narrow, "pane.zoom", json!({"pane": "p1"}), "t1"),
        (narrow, "pane.close", json!({"pane": "p1"}), ""),
    ] {
        let case = format!("{width} {command} {args}");
        team_size(width, 900.0, cx);
        team_reset(&view, &team, cx);
        team_children(&view, &team, &["t2", "t3", "t4", "t5"], cx);
        let tabs = team_tabs(&view, cx);
        assert_eq!(tabs.len(), if width == wide { 2 } else { 5 }, "{tabs:?}");
        team_run(&view, "team.only", json!({}), cx);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(team_on_screen(&view, cx), "t1", "{case}");
        assert_eq!(team_hides(&view, cx), if width == wide { "t1:4 hides t5" } else { "t1:4 hides t2, t3, t4, t5" }, "{case}");
        let args = team_place(&view, args, cx);
        team_run(&view, command, args, cx);
        assert_eq!(team_hides(&view, cx), "", "{case}");
        let shown = team_on_screen(&view, cx);
        assert!(if want.is_empty() { !shown.is_empty() } else { shown == want }, "{case}: {shown}");
        let kills: Vec<_> = team_calls(&team).into_iter().filter(|c| c.starts_with("kill")).collect();
        if command == "pane.close" {
            assert_eq!(kills, ["kill t1"], "{case}");
        } else {
            assert_eq!((team_tabs(&view, cx), kills), (tabs, vec![]), "{case}");
        }
    }
    // A session ends by itself: the last hidden one, one of two, the main one.
    team_size(wide, 900.0, cx);
    for (gone, children, hides, want) in [("t2", &["t2"][..], "", "t1"), ("t2", &["t2", "t3"], "t1:1", "t1"), ("t1", &["t2"], "", "t2")] {
        team_reset(&view, &team, cx);
        team_children(&view, &team, children, cx);
        team_run(&view, "team.only", json!({}), cx);
        assert_eq!(team_hides(&view, cx), format!("t1:{}", children.len()));
        team.lock().unwrap().ended = Some(gone);
        let recs: Vec<_> = [team_rec("t1", None)].into_iter().chain(children.iter().map(|c| team_rec(c, Some("t1")))).filter(|r| r["address"] != gone).collect();
        team_list(&view, &team, &recs, cx);
        team_ticks(&view, 2, cx);
        assert_eq!((team_hides(&view, cx), team_on_screen(&view, cx)), (hides.to_owned(), want.to_owned()), "{gone} of {children:?}");
    }
}

#[test]
fn hiding_lasts_over_a_restart_and_is_apart_for_each_main_session_and_machine() {
    in_own_process("team_only_kept");
}

#[gpui::test]
fn team_only_kept(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_only_kept") { return; }
    // Room for a third column.
    let (view, cx, team) = open_team(cx, 3600.0, 900.0);
    let check = |want: &str, hides: &str, case: &str, cx: &mut gpui::VisualTestContext| {
        assert_eq!(team_on_screen(&view, cx), want, "{case}");
        assert_eq!(team_hides(&view, cx), hides, "{case}");
    };
    let only = |pane: &str, cx: &mut gpui::VisualTestContext| { team_run(&view, "team.only", json!({"pane": pane}), cx); };

    // It started nothing: the person's own split stays as it is.
    view.update_in(cx, |this, window, cx| { this.model.split_behind("p1", super::Axis::Row, "q1", "u1"); this.sync(window, cx); });
    team_list(&view, &team, &[team_rec("t1", None), team_rec("u1", None)], cx);
    let screen = team_screen(&view, &["tb1"], cx);
    for pane in ["p1", "q1", "gone"] { only(pane, cx); }
    check("(t1 | u1)", "", "no sessions", cx);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);
    // The same with one that runs without a pane: there is nothing to hide.
    let recs = [team_rec("t1", None), team_rec("u1", None), team_rec("t2", Some("t1"))];
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 2, cx);
    check("(t1 | t2 | u1)", "", "its pane is open", cx);
    team_run(&view, "terminal.park", json!({"terminal": "t2"}), cx);
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 1, cx);
    let screen = team_screen(&view, &["tb1"], cx);
    for pane in ["p1", "q1"] { only(pane, cx); }
    check("(t1 | u1)", "", "a session without a pane", cx);
    assert_eq!(team_screen(&view, &["tb1"], cx), screen);

    // Hidden panes close when their task is done (TEAM-8): hiding them was no use of them.
    team_size(1800.0, 900.0, cx);
    team_reset(&view, &team, cx);
    let all = ["t2", "t3", "t4", "t5"];
    team_children(&view, &team, &all, cx);
    only("p1", cx);
    let screen = team_screen(&view, &["tb1"], cx);
    for (working, tabs, hides) in [("t4", "sp1: (t1 | t4)", "t1:1"), ("", "sp1: t1", "")] {
        let recs: Vec<_> = [team_rec("t1", None)].into_iter()
            .chain(all.iter().map(|a| if *a == working { team_with_status(a, Some("t1"), "working") } else { team_done(a, Some("t1")) })).collect();
        team_list(&view, &team, &recs, cx);
        team_pass(&view, 9, cx);
        assert_eq!(team_screen(&view, &["tb1"], cx), screen, "still alone");
        team_pass(&view, 1, cx);
        assert_eq!(team_tabs(&view, cx), [tabs]);
        check("t1", hides, tabs, cx);
    }

    // A restart: alone from the first moment, before any session is listed. When the main
    // session is listed and all it started have ended meanwhile, everything is shown.
    for (listed, want, hides) in [(&all[..], "t1", "t1:4 hides t5"), (&[][..], "(t1 | (t2 / t3 / t4))", "")] {
        team_reset(&view, &team, cx);
        team_children(&view, &team, &all, cx);
        only("p1", cx);
        let tabs = team_tabs(&view, cx);
        let (layout, saved) = view.update(cx, |this, _| (
            serde_json::to_string(&crate::mirror::Document::capture(&this.model, None)).unwrap(),
            serde_json::to_string(&crate::mirror::View::capture(&this.model)).unwrap(),
        ));
        view.update_in(cx, |this, window, cx| {
            this.model = crate::model::Model::default();
            this.live.clear();
            this.listed_once = false;
            this.auto_panes.clear();
            this.team_hid.clear();
            serde_json::from_str::<crate::mirror::Document>(&layout).unwrap().replace(&mut this.model, None);
            serde_json::from_str::<crate::mirror::View>(&saved).unwrap().apply(&mut this.model);
            this.sync(window, cx);
        });
        check("t1", "t1:0", "nothing listed yet", cx);
        team_children(&view, &team, listed, cx);
        check(want, hides, "listed", cx);
        if !hides.is_empty() { only("p1", cx); }
        check("(t1 | (t2 / t3 / t4))", "", "off after a restart", cx);
        assert_eq!(team_tabs(&view, cx), tabs);
    }

    // Two main sessions, each alone in its tab.
    team_size(700.0, 900.0, cx);
    team_reset(&view, &team, cx);
    view.update_in(cx, |this, window, cx| { this.model.add_tab_behind("sp1", super::Tab::new("tb9", "", "q1", "u1")); this.sync(window, cx); });
    let mains = [team_rec("t1", None), team_rec("u1", None)];
    team_list(&view, &team, &mains, cx);
    team_list(&view, &team, &[&mains[..], &[team_rec("t2", Some("t1")), team_rec("u2", Some("u1"))]].concat(), cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "sp1: t2", "sp1: u1", "sp1: u2"]);
    only("p1", cx);
    check("t1", "t1:1 hides t2", "the first", cx);
    only("q1", cx);
    check("u1", "t1:1 u1:1 hides t2, u2", "both", cx);
    team_run(&view, "tab.next", json!({}), cx);
    check("t1", "t1:1 u1:1 hides t2, u2", "from one to the other", cx);
    let t2 = team_place(&view, json!({"id": "t2"}), cx);
    team_run(&view, "tab.select", t2, cx);
    check("t2", "u1:1 hides u2", "only the first is over", cx);

    // The same numbers on another machine.
    team_size(1800.0, 900.0, cx);
    team_with_remote(&view, &team, cx);
    team_list(&view, &team, &[team_rec("t1", None), team_rec("m/t1", None), team_rec("t2", Some("t1")), team_rec("m/t2", Some("m/t1"))], cx);
    team_ticks(&view, 1, cx);
    only("m/p1", cx);
    check("m/t1", "m/t1:1", "remote", cx);
    team_run(&view, "space.select", json!({"id": "sp1"}), cx);
    check("(t1 | t2)", "m/t1:1", "here nothing is hidden", cx);
    only("m/p1", cx);
    check("(m/t1 | m/t2)", "", "remote, off", cx);

    // A listing without anything in it says nothing about the sessions.
    team_reset(&view, &team, cx);
    team_children(&view, &team, &all, cx);
    only("p1", cx);
    team_list(&view, &team, &[], cx);
    cx.run_until_parked();
    assert_eq!(team_on_screen(&view, cx), "t1", "an empty listing");
    team_children(&view, &team, &all, cx);
    check("t1", "t1:4 hides t5", "listed again", cx);
}

// The settings for new sessions (TEAM-3).

fn team_set(view: &TeamView, change: impl FnOnce(&mut crate::settings::Person), cx: &mut gpui::VisualTestContext) {
    view.update_in(cx, |this, window, cx| this.write_person(change, window, cx));
    cx.run_until_parked();
}

#[test]
fn the_layout_for_new_sessions_places_the_next_one_and_keeps_every_limit() {
    in_own_process("team_layouts");
}

#[gpui::test]
fn team_layouts(cx: &mut gpui::TestAppContext) {
    use crate::settings::SessionsLayout::{Columns, Grid, MainLeft};
    if !running_alone("team_layouts") { return; }
    let (view, cx, team) = open_team(cx, 3600.0, 900.0);
    let all = ["t2", "t3", "t4", "t5"];
    let spread = |sizes: &[u16]| sizes.iter().max().unwrap() - sizes.iter().min().unwrap();
    for (layout, wants) in [
        (Grid, ["(t1 | t2)", "(t1 | (t2 / t3))", "((t1 / t4) | (t2 / t3))"]),
        (Columns, ["(t1 | t2)", "(t1 | t2 | t3)", "(t1 | t2 | t3 | t4)"]),
    ] {
        team_size(3600.0, 900.0, cx);
        team_reset(&view, &team, cx);
        team_set(&view, |p| p.sessions_layout = layout, cx);
        let screen = team_screen(&view, &["tb1"], cx);
        for n in 1..=4 {
            team_children(&view, &team, &all[..n], cx);
            let mut want = vec![format!("sp1: {}", wants[n.min(3) - 1])];
            if n == 4 { want.push("sp1: t5".into()); }
            assert_eq!(team_tabs(&view, cx), want);
            assert_eq!(team_screen(&view, &["tb1"], cx), screen, "{want:?}");
        }
        let (cols, rows): (Vec<_>, Vec<_>) = ["t1", "t2", "t3", "t4"].map(|a| team_grid(&view, a, cx)).into_iter().unzip();
        assert!(spread(&cols) <= 1 && spread(&rows) <= 1, "{layout:?}: {cols:?} x {rows:?}");

        // The smallest window all four fit in; one pixel less and the ones too many get tabs.
        let four = |cx: &mut gpui::VisualTestContext| ["t1", "t2", "t3", "t4"].map(|a| team_grid(&view, a, cx));
        let (full, tight, least) = if layout == Grid {
            let high = team_side(10, cx, &|h, cx| { team_size(3600.0, h, cx); four(cx).iter().map(|s| s.1).min().unwrap() });
            ((3600.0, high), (3600.0, high - 1.0), vec!["sp1: (t1 | t2)", "sp1: t3", "sp1: t4"])
        } else {
            let wide = team_side(super::MIN_SESSION_COLS, cx, &|w, cx| { team_size(w, 900.0, cx); four(cx).iter().map(|s| s.0).min().unwrap() });
            ((wide, 900.0), (wide - 1.0, 900.0), vec!["sp1: (t1 | t2 | t3)", "sp1: t4"])
        };
        let fits = format!("sp1: {}", wants[2]);
        for ((width, height), want) in [(full, vec![fits.as_str()]), (tight, least)] {
            team_size(width, height, cx);
            team_reset(&view, &team, cx);
            team_children(&view, &team, &all[..3], cx);
            assert_eq!(team_tabs(&view, cx), want, "{layout:?} in {width} x {height}");
        }
    }

    // Another choice moves nothing; the next session follows it.
    team_size(3600.0, 900.0, cx);
    for (first, then, two, three) in [
        (MainLeft, Columns, "sp1: (t1 | t2)", "sp1: (t1 | t2 | t3)"),
        (Columns, MainLeft, "sp1: (t1 | t2)", "sp1: (t1 | (t2 / t3))"),
        (Columns, Grid, "sp1: (t1 | t2)", "sp1: (t1 | (t2 / t3))"),
    ] {
        team_reset(&view, &team, cx);
        team_set(&view, |p| p.sessions_layout = first, cx);
        team_children(&view, &team, &["t2"], cx);
        let sizes = ["t1", "t2"].map(|a| team_grid(&view, a, cx));
        team_set(&view, |p| p.sessions_layout = then, cx);
        team_children(&view, &team, &["t2"], cx);
        assert_eq!(team_tabs(&view, cx), [two], "{first:?} to {then:?}");
        assert_eq!(["t1", "t2"].map(|a| team_grid(&view, a, cx)), sizes, "{first:?} to {then:?}");
        team_children(&view, &team, &["t2", "t3"], cx);
        assert_eq!(team_tabs(&view, cx), [three], "{first:?} to {then:?}");
    }

    // Columns share the main session's room; the person's own pane keeps its width.
    team_reset(&view, &team, cx);
    team_set(&view, |p| p.sessions_layout = Columns, cx);
    view.update_in(cx, |this, window, cx| {
        this.model.split_behind("p1", super::Axis::Row, "q1", "u1");
        for (id, weight) in [("p1", 3.0), ("q1", 1.0)] {
            this.model.tab_mut("tb1").unwrap().root.find_mut(id).unwrap().size = Some(super::Span::Weight { weight });
        }
        this.sync(window, cx);
    });
    let own = team_grid(&view, "u1", cx);
    let recs = [team_rec("t1", None), team_rec("u1", None), team_rec("t2", Some("t1")), team_rec("t3", Some("t1"))];
    team_list(&view, &team, &recs[..2], cx);
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 3, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2 | t3 | u1)"]);
    let cols = ["t1", "t2", "t3"].map(|a| team_grid(&view, a, cx).0);
    assert!(spread(&cols) <= 1 && team_grid(&view, "u1", cx).0.abs_diff(own.0) <= 1, "{cols:?}, u1 {own:?}");
}

#[test]
fn switched_off_no_session_gets_a_pane_and_no_pane_closes_by_itself() {
    in_own_process("team_switches");
}

#[gpui::test]
fn team_switches(cx: &mut gpui::TestAppContext) {
    if !running_alone("team_switches") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let toasts = team_toasts(&view, cx);
    // t2 has its pane, the core is asked for t3, t4 waits its turn; then off.
    let all = ["t2", "t3", "t4", "t5", "t6"];
    let recs = |n: usize| -> Vec<_> { [team_rec("t1", None)].into_iter().chain(all[..n].iter().map(|a| team_rec(a, Some("t1")))).collect() };
    team_children(&view, &team, &all[..1], cx);
    team_list(&view, &team, &recs(3), cx);
    team_hold(&view, "t3", cx);
    team_set(&view, |p| p.sessions_beside = false, cx);
    team_answer(&view, "t3", cx);
    team_ticks(&view, 2, cx);
    // t5 starts while it is off.
    for _ in 0..2 { team_list(&view, &team, &recs(4), cx); team_ticks(&view, 2, cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"], "off");
    assert_eq!(team_calls(&team), ["label t2 sp1 tb1", "keep t2 true", "label t3 sp1 tb1", "keep t3 true", "label t3  ", "keep t3 false"], "t3 is taken back, the others are never asked for");
    assert!(view.update(cx, |this, _| all[..4].iter().all(|a| this.live.contains_key(*a))), "all in the list");
    assert_eq!(team_toasts(&view, cx), toasts);
    // On again: only what starts from now on.
    team_set(&view, |p| p.sessions_beside = true, cx);
    for _ in 0..2 { team_list(&view, &team, &recs(4), cx); team_ticks(&view, 2, cx); }
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"], "on again");
    team_list(&view, &team, &recs(5), cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t6))"]);

    // Closing by itself: off after 9 s, and the 10 s begin again when it is on.
    team_reset(&view, &team, cx);
    let done = [team_rec("t1", None), team_done("t2", Some("t1"))];
    team_list(&view, &team, &done, cx);
    team_ticks(&view, 2, cx);
    team_pass(&view, 9, cx);
    team_set(&view, |p| p.sessions_close_when_done = false, cx);
    for _ in 0..3 { team_list(&view, &team, &done, cx); team_pass(&view, 60, cx); }
    assert_eq!(team_shown(&view, cx), ["t2"], "off");
    team_set(&view, |p| p.sessions_close_when_done = true, cx);
    team_ticks(&view, 1, cx);
    team_pass(&view, 9, cx);
    assert_eq!(team_shown(&view, cx), ["t2"], "9 s after it is on again");
    team_pass(&view, 1, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "10 s after");
}

// New sessions and names from the menus (TEAM-4, TEAM-5).

#[test]
fn a_given_name_comes_before_the_started_one_and_is_kept_as_one_short_line() {
    use serde_json::json;
    for (record, want) in [
        (json!({"name": "docs", "labels": {"h0x.name": "My docs"}}), Some("My docs")),
        (json!({"name": "docs", "labels": {"h0x.name": ""}}), Some("docs")),
        (json!({"name": "docs", "labels": {"h0x.name": 7}}), Some("docs")),
        (json!({"name": "docs", "labels": null}), Some("docs")),
        (json!({"name": "docs"}), Some("docs")),
        (json!({"name": "", "labels": {}}), None),
        (json!({"name": null, "labels": {"h0x.name": null}}), None),
        (json!(null), None),
    ] {
        assert_eq!(super::given_name(&record), want, "{record}");
    }
    let wide = "\u{1f600}".repeat(64);
    for (typed, want) in [
        ("", String::new()),
        (" \r\n\t ", String::new()),
        ("  My docs ", "My docs".into()),
        ("one\r\ntwo\u{2028}three\u{2029}\u{1b}[31m", "onetwothree[31m".into()),
        ("x".repeat(64).as_str(), "x".repeat(64)),
        ("x".repeat(65).as_str(), "x".repeat(64)),
        (format!("{wide}a").as_str(), wide.clone()),
        // Cut at a space: none is left at the end.
        (format!("{} tail", "x".repeat(63)).as_str(), "x".repeat(63)),
        (r"C:\work\docs", r"C:\work\docs".into()),
    ] {
        assert_eq!(super::one_line_name(typed), want, "{typed:?}");
    }
}

#[test]
fn each_listed_terminal_carries_the_branch_of_its_own_folder() {
    use serde_json::json;
    let folder = |branch: Option<&str>| crate::model::FolderInfo { top: "/src".into(), branch: branch.map(Into::into) };
    let folders = [("t1".to_owned(), folder(Some("main"))), ("m/t1".to_owned(), folder(Some("docs"))), ("t2".to_owned(), folder(None))].into();
    let mut list = json!([{"address": "t1", "name": "a"}, {"address": "m/t1", "branch": "old"}, {"address": "t2", "branch": "old"}, {"address": "t9"}, {}, null]);
    crate::mods::add_branches(&mut list, &folders);
    assert_eq!(list, json!([{"address": "t1", "name": "a", "branch": "main"}, {"address": "m/t1", "branch": "docs"}, {"address": "t2", "branch": null}, {"address": "t9", "branch": null}, {"branch": null}, null]));
    for mut empty in [json!([]), json!(null)] {
        let before = empty.clone();
        crate::mods::add_branches(&mut empty, &folders);
        assert_eq!(empty, before);
    }
}

#[test]
fn a_new_session_from_here_runs_under_its_parent_and_stays_in_the_parents_space() {
    in_own_process("team_session_new");
}

#[gpui::test]
fn team_session_new(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("team_session_new") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let new = |args: serde_json::Value, cx: &mut gpui::VisualTestContext| team_run(&view, "session.new", args, cx);
    let runs = || team.lock().unwrap().runs.clone();
    let argv = |task: Option<&str>, on: Option<&str>| json!(super::AppWindow::agent_argv(Some(vec!["codex".into()]), task, on, None).unwrap());
    let own_place = |run: &serde_json::Value| run["labels"].get("h0x.space").is_some() || run["labels"].get("h0x.tab").is_some();
    let task = "Fix \"it\", it's $HOME\nand `x` in C:\\src";

    // Its own copy of the files: beside its parent all the same.
    view.update(cx, |this, _| { this.cwds.insert("t1".into(), "/src/app".into()); });
    assert_eq!(new(json!({"terminal": "t1", "argv": ["codex"], "name": " docs ", "task": task, "folder": "/wt/docs"}), cx), json!({"terminal": "t2"}));
    let run = &runs()[0];
    assert_eq!((&run["parent"], &run["name"], &run["cwd"], &run["on"]), (&json!("t1"), &json!("docs"), &json!("/wt/docs"), &json!(null)));
    assert_eq!(run["argv"], argv(Some(task), None));
    assert!(!own_place(run) && run["env"].get("H0X_SESSIONS_HINT").is_none(), "{run}");
    let there = |addr: &str| { let mut rec = team_rec(addr, Some("t1")); rec["cwd"] = "/wt/docs".into(); rec };
    let main = team_rec("t1", None);
    team_list(&view, &team, &[main.clone(), there("t2")], cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | t2)"]);
    let all = [main.clone(), there("t2"), there("t3"), there("t4"), there("t5")];
    team_list(&view, &team, &all, cx);
    team_ticks(&view, 4, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: (t1 | (t2 / t3 / t4))", "sp1: t5"], "as a tab too");

    // Nothing filled in: the parent's folder, no name and no first message.
    team_reset(&view, &team, cx);
    view.update(cx, |this, _| { this.cwds.insert("t1".into(), "/src/app".into()); });
    for (n, args) in [json!({}), json!({"name": "", "task": "", "folder": null}), json!({"name": "  ", "task": " \n "})].into_iter().enumerate() {
        let mut args = args;
        (args["terminal"], args["argv"]) = (json!("t1"), json!(["codex"]));
        new(args, cx);
        let run = &runs()[n];
        assert_eq!((&run["cwd"], &run["argv"]), (&json!("/src/app"), &argv(None, None)), "{run}");
        assert!(run["name"].is_null(), "{run}");
    }

    // Nothing starts and nothing moves.
    team_reset(&view, &team, cx);
    for args in [json!({"terminal": "t8", "argv": ["codex"]}), json!({"terminal": "t1"}), json!({"terminal": "t1", "argv": []}), json!({"argv": ["codex"]})] {
        assert!(new(args.clone(), cx)["error"].is_string(), "{args}");
    }
    team.lock().unwrap().refuses.push(("", "run"));
    let error = new(json!({"terminal": "t1", "argv": ["codex"], "name": "docs", "folder": "/wt/docs"}), cx)["error"].as_str().unwrap().to_owned();
    assert!(error.contains("the name is taken") && error.contains("/wt/docs"), "it says why, and where the copy is: {error}");
    assert_eq!((runs(), team_tabs(&view, cx)), (vec![], vec!["sp1: t1".to_owned()]));

    // Panes for new sessions switched off: a tab in the parent's space, and none for a parent without a pane.
    team_reset(&view, &team, cx);
    team_set(&view, |p| p.sessions_beside = false, cx);
    new(json!({"terminal": "t1", "argv": ["codex"], "folder": "/wt/docs"}), cx);
    let run = &runs()[0];
    assert_eq!((&run["labels"]["h0x.space"], &run["env"]["H0X_SESSIONS_HINT"]), (&json!("sp1"), &json!("0")), "{run}");
    let tab = view.update(cx, |this, _| this.model.pane_of("t2").and_then(|p| this.model.tab_of(&p)).map(|t| t.id.clone()));
    assert_eq!(run["labels"]["h0x.tab"].as_str(), tab.as_deref());
    let recs = [main.clone(), there("t2"), team_rec("t9", None)];
    team_list(&view, &team, &recs, cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "sp1: t2"]);
    new(json!({"terminal": "t9", "argv": ["codex"]}), cx);
    assert!(!own_place(&runs()[1]), "{}", runs()[1]);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "sp1: t2"]);
    team_set(&view, |p| p.sessions_beside = true, cx);

    // On another machine: there, under the name its core knows the parent by.
    team_with_remote(&view, &team, cx);
    assert_eq!(new(json!({"terminal": "m/t1", "argv": ["codex"], "task": task, "folder": r"C:\wt\docs"}), cx), json!({"terminal": "m/t2"}));
    let run = &runs()[0];
    assert_eq!((&run["on"], &run["parent"], &run["cwd"]), (&json!("m"), &json!("t1"), &json!(r"C:\wt\docs")));
    assert_eq!(run["argv"], argv(Some(task), Some("m")));
    let mut child = team_rec("m/t2", Some("m/t1"));
    child["cwd"] = r"C:\wt\docs".into();
    team_list(&view, &team, &[main, team_rec("m/t1", None), child], cx);
    team_ticks(&view, 2, cx);
    assert_eq!(team_tabs(&view, cx), ["sp1: t1", "m/sp1: (m/t1 | m/t2)"]);

    // A name typed for a session goes to its core; an empty one takes it away.
    let calls = team_calls(&team).len();
    for (args, asked) in [
        (json!({"terminal": "t1", "name": "  My docs\n "}), "name t1 My docs"),
        (json!({"terminal": "t1", "name": ""}), "name t1 "),
        (json!({"terminal": "m/t2", "name": "docs"}), "name m/t2 docs"),
    ] {
        team_run(&view, "terminal.rename", args.clone(), cx);
        assert_eq!(team_calls(&team).last().map(String::as_str), Some(asked), "{args}");
    }
    assert!(team_run(&view, "terminal.rename", json!({"terminal": "t8", "name": "x"}), cx)["error"].is_string());
    assert_eq!(team_run(&view, "terminal.rename", json!({"terminal": "t1"}), cx), json!({"asked": "name"}));
    assert!(view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "rename")));
    assert_eq!(team_calls(&team).len(), calls + 3, "nothing sent before the person answers");
}
