// Closing tabs and panes asks while an agent there works, a failed close is told, a slow start
// leaves the window usable, and a file nobody can read for a moment keeps what it holds.

/// `sp1` with `t1` alone in `tb1`, and `t2` beside `t3` in `tb2`, which is shown with the keyboard in `p2`.
fn close_open(view: &TeamView, team: &Team, recs: &[serde_json::Value], cx: &mut gpui::VisualTestContext) {
    team_reset(view, team, cx);
    view.update_in(cx, |this, window, cx| {
        this.overlays.clear();
        this.closing_terminals.clear();
        assert!(this.model.add_tab_behind("sp1", super::Tab::new("tb2", "", "p2", "t2")));
        assert!(this.model.split_behind("p2", super::Axis::Row, "p3", "t3"));
        this.model.select_tab("tb2");
        this.model.focus_pane("p2");
        this.sync(window, cx);
    });
    team_list(view, team, recs, cx);
    cx.run_until_parked();
    assert_eq!(team_tabs(view, cx), ["sp1: t1", "sp1: (t2 | t3)"]);
}

fn close_shell(addr: &str) -> serde_json::Value {
    let mut rec = team_rec(addr, None);
    (rec["argv"], rec["program"]) = (serde_json::json!(["zsh"]), serde_json::json!({"shell": true}));
    rec
}

fn close_dialogs(view: &TeamView, cx: &mut gpui::VisualTestContext) -> usize {
    cx.run_until_parked();
    view.update(cx, |this, _| this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Dialog).count())
}

fn close_kills(team: &Team) -> Vec<String> {
    let mut kills: Vec<String> = team_calls(team).into_iter().filter(|c| c.starts_with("kill ")).collect();
    kills.sort();
    kills
}

fn close_press(keys: &str, cx: &mut gpui::VisualTestContext) {
    for key in keys.split_whitespace() {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes(key);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
        cx.run_until_parked();
    }
}

/// The window with the shipped confirmation.
fn close_window<'a>(cx: &'a mut gpui::TestAppContext) -> (TeamView, &'a mut gpui::VisualTestContext, Team) {
    let shipped = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/defaults/mods/confirm/main.js")).unwrap();
    open_team_mod(cx, "confirm", &shipped, serde_json::json!({"id": "context", "type": "block", "content": {"tab": "active"}}), 1800.0, 900.0)
}

/// Each way to close the tab or the pane of `t2`: a command with arguments (the mouse sends these), or a key.
const CLOSES: [(&str, Option<(&str, &str)>); 4] = [("tab.close", Some(("id", "tb2"))), ("tab.close", None), ("pane.close", Some(("pane", "p2"))), ("pane.close", None)];

fn close_by(view: &TeamView, (name, arg): (&str, Option<(&str, &str)>), cx: &mut gpui::VisualTestContext) {
    match arg {
        Some((key, id)) => {
            let reply = team_run(view, name, serde_json::json!({key: id}), cx);
            assert!(reply["error"].is_null(), "{name}: {reply}");
        }
        None => view.update_in(cx, |this, window, cx| this.run_action(name, window, cx)),
    }
    cx.run_until_parked();
}

#[test]
fn closing_a_tab_or_a_pane_asks_once_while_an_agent_there_works() {
    in_own_process("close_working");
}

#[gpui::test]
fn close_working(cx: &mut gpui::TestAppContext) {
    if !running_alone("close_working") { return; }
    let (view, cx, team) = close_window(cx);
    let open = ["sp1: t1", "sp1: (t2 | t3)"];
    let recs = [close_shell("t1"), team_with_status("t2", None, "working"), close_shell("t3")];
    for close in CLOSES {
        let (left, gone): (&[&str], &[&str]) = if close.0 == "tab.close" { (&["sp1: t1"], &["kill t2", "kill t3"]) } else { (&["sp1: t1", "sp1: t3"], &["kill t2"]) };
        for (keys, yes) in [("enter", true), ("escape", false), ("tab enter", false)] {
            close_open(&view, &team, &recs, cx);
            close_by(&view, close, cx);
            assert_eq!(close_dialogs(&view, cx), 1, "{close:?}");
            assert_eq!((close_kills(&team), team_tabs(&view, cx)), (vec![], open.map(String::from).to_vec()), "{close:?}: nothing closes before the answer");
            close_press(keys, cx);
            assert_eq!(close_dialogs(&view, cx), 0, "{close:?} {keys}: asked once");
            assert_eq!(close_kills(&team), if yes { gone.to_vec() } else { vec![] }, "{close:?} {keys}");
            assert_eq!(team_tabs(&view, cx), if yes { left.to_vec() } else { open.to_vec() }, "{close:?} {keys}");
        }
    }
}

#[test]
fn closing_asks_for_a_working_sub_agent_and_once_for_two_agents() {
    in_own_process("close_working_kinds");
}

#[gpui::test]
fn close_working_kinds(cx: &mut gpui::TestAppContext) {
    if !running_alone("close_working_kinds") { return; }
    let (view, cx, team) = close_window(cx);
    let works = |addr: &str| team_with_status(addr, None, "working");
    // Idle itself, with a sub-agent inside it at work.
    let below = idle_records("t2", "idle", serde_json::json!({"a": {"state": "working"}}));
    for close in CLOSES {
        close_open(&view, &team, &[close_shell("t1"), below.clone(), close_shell("t3")], cx);
        close_by(&view, close, cx);
        assert_eq!((close_dialogs(&view, cx), close_kills(&team).len()), (1, 0), "{close:?}: its sub-agent works");
        close_press("escape", cx);
    }
    close_open(&view, &team, &[close_shell("t1"), works("t2"), works("t3")], cx);
    close_by(&view, CLOSES[0], cx);
    assert_eq!((close_dialogs(&view, cx), close_kills(&team).len()), (1, 0), "two agents, one question");
    close_press("enter", cx);
    assert_eq!((close_dialogs(&view, cx), close_kills(&team)), (0, vec!["kill t2".to_owned(), "kill t3".to_owned()]));
    // The last tab takes its space along: that question is the only one.
    team_list(&view, &team, &[works("t1")], cx);
    for close in [("tab.close", Some(("id", "tb1"))), ("pane.close", Some(("pane", "p1")))] {
        close_by(&view, close, cx);
        assert_eq!((close_dialogs(&view, cx), close_kills(&team).len()), (1, 2), "{close:?}: the last tab");
        close_press("escape", cx);
        assert_eq!(close_dialogs(&view, cx), 0, "{close:?}");
    }
    close_by(&view, ("pane.close", Some(("pane", "p1"))), cx);
    close_press("enter", cx);
    assert_eq!((close_dialogs(&view, cx), close_kills(&team).len()), (0, 3), "asked once");
}

#[test]
fn closing_what_does_not_work_or_its_own_pane_asks_nothing() {
    in_own_process("close_at_once");
}

#[gpui::test]
fn close_at_once(cx: &mut gpui::TestAppContext) {
    if !running_alone("close_at_once") { return; }
    let (view, cx, team) = close_window(cx);
    let asleep = || {
        let mut rec = team_with_status("t2", None, "working");
        rec["asleep"] = true.into();
        rec
    };
    for (what, rec) in [
        ("idle", team_with_status("t2", None, "idle")),
        ("done", team_with_status("t2", None, "done")),
        ("no word yet", team_rec("t2", None)),
        ("a shell", close_shell("t2")),
        ("asleep", asleep()),
        ("its sub-agent is done", idle_records("t2", "idle", serde_json::json!({"a": {"state": "done"}}))),
    ] {
        for close in CLOSES {
            // The agent at work is in the other tab.
            close_open(&view, &team, &[team_with_status("t1", None, "working"), rec.clone(), close_shell("t3")], cx);
            close_by(&view, close, cx);
            assert_eq!(close_dialogs(&view, cx), 0, "{what} {close:?}");
            assert_eq!(close_kills(&team).len(), if close.0 == "tab.close" { 2 } else { 1 }, "{what} {close:?}");
        }
    }
    // An agent that ends itself knows that it works.
    close_open(&view, &team, &[close_shell("t1"), team_with_status("t2", None, "working"), close_shell("t3")], cx);
    let reply = caller_do(&view, "pane.close", serde_json::json!({"pane": "p2"}), Some("t2"), cx);
    assert!(reply["error"].is_null(), "{reply}");
    assert_eq!((close_dialogs(&view, cx), close_kills(&team)), (0, vec!["kill t2".to_owned()]));
}

#[test]
fn a_close_the_core_refuses_is_told_once_unless_the_terminal_is_gone() {
    in_own_process("close_refused");
}

#[gpui::test]
fn close_refused(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("close_refused") { return; }
    let (view, cx, team) = close_window(cx);
    let recs = [close_shell("t1"), team_with_status("t2", None, "idle"), close_shell("t3")];
    for (error, told) in [
        (None, false),
        (Some(json!({"message": "the computer is away", "data": {"kind": "unavailable"}})), true),
        (Some(json!({"message": "no such terminal", "data": {"kind": "not_found"}})), false),
    ] {
        close_open(&view, &team, &recs, cx);
        let answer = error.clone();
        view.update(cx, |this, _| this.core = crate::core_link::answering(move |method, _| match &answer {
            Some(error) if method == "terminal.kill" => Some(Err(error.clone())),
            _ if matches!(method, "terminal.kill" | "terminal.label") => Some(Ok(serde_json::Value::Null)),
            _ => Some(Err(json!({"message": "not here"}))),
        }));
        close_by(&view, CLOSES[2], cx);
        assert_eq!(team_toasts(&view, cx), usize::from(told), "{error:?}");
        if told {
            let note = view.update(cx, |this, _| this.overlays.iter().rev().find(|o| o.kind == super::OverlayKind::Toast).map(|o| this.copies[&o.slot].inst.props.to_string())).unwrap();
            assert!(note.contains("agent t2") && note.contains("the computer is away"), "which one, and why: {note}");
        }
    }
}

#[test]
fn a_slow_start_of_a_terminal_leaves_the_window_usable() {
    in_own_process("close_slow_start");
}

#[gpui::test]
fn close_slow_start(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    use std::time::{Duration, Instant};
    if !running_alone("close_slow_start") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for works in [true, false] {
        for (name, args) in [("tab.new", json!({})), ("space.new", json!({})), ("pane.split", json!({"direction": "right"}))] {
            team_reset(&view, &team, cx);
            let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let noted = runs.clone();
            view.update(cx, |this, _| this.core = crate::core_link::answering(move |method, _| match method {
                "terminal.run" => {
                    noted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(1500));
                    Some(if works { Ok(json!({"address": "t2"})) } else { Err(json!({"message": "no room"})) })
                }
                "terminal.label" | "terminal.keep" => Some(Ok(serde_json::Value::Null)),
                _ => Some(Err(json!({"message": "not here"}))),
            }));
            view.update(cx, |this, _| this.overlays.clear());
            let started = Instant::now();
            view.update_in(cx, |this, window, cx| this.run(name, args, window, cx));
            assert!(started.elapsed() < Duration::from_secs(1), "{name}: the window stood still for {:?}", started.elapsed());
            let done = |cx: &mut gpui::VisualTestContext| if works { view.update(cx, |this, _| this.model.pane_of("t2").is_some()) } else { team_toasts(&view, cx) > 0 };
            let limit = Instant::now() + Duration::from_secs(5);
            while !done(cx) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(20));
                cx.executor().advance_clock(Duration::from_millis(50));
                cx.run_until_parked();
            }
            assert!(done(cx), "{name} works: {works}: nothing came of it");
            assert_eq!(team_toasts(&view, cx), usize::from(!works), "{name}");
            assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1, "{name}");
            if works {
                assert_eq!(keys_shown(&view, cx), view.update(cx, |this, _| this.model.pane_of("t2")), "{name}: the new one is in front");
            } else {
                assert_eq!(team_tabs(&view, cx), ["sp1: t1"], "{name}: no pane without a terminal");
            }
        }
    }
}

#[test]
fn places_and_sizes_survive_a_moment_in_which_their_file_cannot_be_read() {
    in_own_process("close_unreadable");
}

#[gpui::test]
fn close_unreadable(cx: &mut gpui::TestAppContext) {
    use serde_json::{Value, json};
    if !running_alone("close_unreadable") { return; }
    let layout = json!({"id": "root", "type": "row", "children": [
        {"id": "side", "type": "block", "size": {"px": 40}, "content": {"mod": "unused"}},
        {"id": "context", "type": "block", "content": {"tab": "active"}},
    ]});
    let (view, cx, _team) = open_team_in(cx, layout, 1800.0, 900.0);
    let parsed = |path: &std::path::Path| serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or_default();

    let windows = super::file("windows.json");
    super::movable::keep("test", "first", &json!({"mod": "a"}));
    super::movable::remember_voice(Some(gpui::point(0.5, 0.25)));
    {
        let _held = crate::persist::Held::unreadable_for_now(&windows);
        if std::fs::read_to_string(&windows).is_ok() { return; } // root reads everything
        super::movable::keep("test", "second", &json!({"mod": "b"}));
    }
    let now = parsed(&windows);
    assert_eq!((&now["kept"]["test"]["first"], &now["voice"]), (&json!({"mod": "a"}), &json!([0.5, 0.25])), "{now}");

    let clicks = super::state_path("test");
    team_run(&view, "layout.toggle", json!({"id": "side"}), cx);
    assert_eq!(parsed(&clicks)["nodes"]["side"]["hidden"], true, "the click is stored");
    {
        let _held = crate::persist::Held::unreadable_for_now(&clicks);
        view.update(cx, |this, _| this.load_layout("test"));
    }
    assert_eq!(parsed(&clicks)["nodes"]["side"]["hidden"], true, "after a look at the layout");
    {
        let _held = crate::persist::Held::unreadable_for_now(&clicks);
        view.update(cx, |this, _| this.load_layout("test"));
        team_run(&view, "layout.resize", json!({"id": "side", "px": 80}), cx);
    }
    assert_eq!(parsed(&clicks)["nodes"]["side"]["hidden"], true, "after another click");
}
