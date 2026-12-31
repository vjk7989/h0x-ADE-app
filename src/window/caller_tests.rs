// Commands from a terminal are for that terminal's own place, whatever the person looks at; a new
// terminal starts a space when none is open; the close key and the app's own windows.

fn caller_do(view: &TeamView, name: &str, args: serde_json::Value, caller: Option<&str>, cx: &mut gpui::VisualTestContext) -> serde_json::Value {
    let reply = view.update_in(cx, |this, window, cx| this.control(serde_json::json!({"do": name, "args": args, "caller": caller}), window, cx));
    cx.run_until_parked();
    reply
}

fn caller_names(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    view.update(cx, |this, _| this.model.spaces.iter().flat_map(|s| &s.tabs).map(|t| format!("{}={}", t.id, t.name)).collect())
}

#[test]
fn a_command_from_a_terminal_works_on_its_own_place_while_another_space_is_shown() {
    in_own_process("caller_own_place");
}

#[gpui::test]
fn caller_own_place(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("caller_own_place") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("sp2", "", "/tmp", super::Tab::new("tb2", "", "p2", "t2"));
        this.sync(window, cx);
        assert_eq!(this.model.active.as_deref(), Some("sp2"));
    });

    let reply = caller_do(&view, "tab.rename", json!({"name": "mine"}), Some("t1"), cx);
    assert!(reply.get("error").is_none(), "{reply}");
    caller_do(&view, "tab.rename", json!({"name": "far"}), Some("m/t1"), cx);
    caller_do(&view, "tab.rename", json!({"id": "tb2", "name": "asked for"}), Some("t1"), cx);
    assert_eq!(caller_names(&view, cx), ["tb1=mine", "tb2=asked for", "m/tb1=far"]);

    // A terminal nobody shows: an error, and nothing happens to the one in view.
    let before = team_tabs(&view, cx);
    for (name, args) in [("pane.close", json!({})), ("tab.close", json!({"confirmed": true})), ("space.close", json!({"confirmed": true})), ("pane.split", json!({"direction": "right"})), ("tab.rename", json!({"name": "x"}))] {
        for caller in ["t99", "m/t99", "n/t1"] {
            let error = caller_do(&view, name, args.clone(), Some(caller), cx)["error"].to_string();
            assert!(error.contains("has no pane in this window"), "{name} from {caller}: {error}");
        }
    }
    assert_eq!(team_tabs(&view, cx), before);
    assert!(team_calls(&team).iter().all(|c| !c.starts_with("kill")), "{:?}", team_calls(&team));
    // The caller is gone with its command: one from a script outside is for the shown tab.
    caller_do(&view, "tab.rename", json!({"name": "shown"}), None, cx);
    assert_eq!(caller_names(&view, cx), ["tb1=mine", "tb2=shown", "m/tb1=far"]);

    let reply = caller_do(&view, "pane.split", json!({"direction": "right"}), Some("t1"), cx);
    let new = reply["terminal"].as_str().unwrap_or_else(|| panic!("{reply}")).to_owned();
    assert_eq!(team_tabs(&view, cx), [format!("sp1: (t1 | {new})"), "sp2: t2".into(), "m/sp1: m/t1".into()]);
    let reply = caller_do(&view, "tab.new", json!({}), Some("m/t1"), cx);
    assert_eq!(reply["space"], "m/sp1", "{reply}");
    assert_eq!(team.lock().unwrap().runs.last().unwrap()["on"], "m", "it runs on the caller's computer");

    view.update(cx, |this, _| this.model.active = Some("sp2".into()));
    caller_do(&view, "space.close", json!({"confirmed": true}), Some("t1"), cx);
    let left = team_tabs(&view, cx);
    assert!(left.iter().all(|t| !t.starts_with("sp1:")) && left.contains(&"sp2: t2".to_owned()), "{left:?}");
}

#[test]
fn a_new_terminal_with_no_space_open_starts_one_for_a_person_only() {
    in_own_process("caller_no_space");
}

#[gpui::test]
fn caller_no_space(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("caller_no_space") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let empty = |cx: &mut gpui::VisualTestContext| {
        team_reset(&view, &team, cx);
        view.update_in(cx, |this, window, cx| {
            this.model = crate::model::Model::default();
            this.sync(window, cx);
        });
        cx.run_until_parked();
    };
    // `space` null and the program: what an agent's button asks for once the agent is found.
    for (name, args) in [("tab.new", json!({})), ("tab.new", json!({"space": null, "name": "Tool", "argv": ["htop"]})), ("tab.new", json!({"space": ""})), ("terminal.open", json!({})), ("terminal.open", json!({"place": "tab", "argv": ["htop"]}))] {
        empty(cx);
        view.update_in(cx, |this, window, cx| this.run(name, args.clone(), window, cx));
        cx.run_until_parked();
        let space = view.update(cx, |this, _| this.model.active.clone()).unwrap_or_else(|| panic!("{name} {args} starts no space"));
        assert_eq!(team_tabs(&view, cx), [format!("{space}: t2")], "{name} {args}");
        assert_eq!(team.lock().unwrap().runs.len(), 1, "{name} {args}");
        // The next one goes into it; an empty name is a space only while there is none.
        if args["space"] == "" { continue; }
        view.update_in(cx, |this, window, cx| this.run(name, args.clone(), window, cx));
        cx.run_until_parked();
        assert_eq!(team_tabs(&view, cx), [format!("{space}: t2"), format!("{space}: t3")], "{name} {args}");
    }
    for (name, args) in [("tab.new", json!({})), ("terminal.open", json!({})), ("agent.new", json!({"index": 1}))] {
        for caller in [None, Some("t99")] {
            empty(cx);
            let error = caller_do(&view, name, args.clone(), caller, cx)["error"].to_string();
            assert!(error.contains("no space yet"), "{name} from {caller:?}: {error}");
            assert!(team.lock().unwrap().runs.is_empty() && team_tabs(&view, cx).is_empty(), "{name} from {caller:?}");
        }
    }
    // Beside what? There is no pane, so nothing starts.
    empty(cx);
    view.update_in(cx, |this, window, cx| this.run("terminal.open", json!({"place": "right"}), window, cx));
    cx.run_until_parked();
    assert!(team.lock().unwrap().runs.is_empty());
    assert_eq!(team_toasts(&view, cx), 1, "the person reads why");
}

#[test]
fn the_close_key_closes_the_apps_window_that_has_the_keyboard_and_no_terminal() {
    in_own_process("caller_close_key");
}

#[gpui::test]
fn caller_close_key(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("caller_close_key") { return; }
    let (view, cx, _team) = open_team(cx, 1800.0, 900.0);
    view.update_in(cx, |this, window, cx| {
        assert!(this.model.split("p1", super::Axis::Row, "p2", "t2"));
        this.model.add_tab("sp1", super::Tab::new("tb2", "", "p3", "t3"));
        this.model.select_tab("tb1");
        this.sync(window, cx);
    });
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    let open = |ids: &[(&str, &str)], keyboard: &str, cx: &mut gpui::VisualTestContext| {
        for (id, name) in ids {
            view.update_in(cx, |this, window, cx| this.open_overlay((*id).into(), json!({"kind": "window", "mod": name, "width": 300, "height": 200}), window, cx));
        }
        draw(cx);
        view.update_in(cx, |this, window, cx| match this.overlays.iter().find(|o| o.id == keyboard) {
            Some(o) => o.focus.clone().focus(window, cx),
            None => this.terms[keyboard].focus.clone().focus(window, cx),
        });
        draw(cx);
    };
    let left = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.overlays.iter().map(|o| o.id.clone()).collect::<Vec<_>>());
    let mut tabs = team_tabs(&view, cx);
    for key in ["tab.close", "pane.close", "context.close"] {
        // Two of the app's windows: the one with the keyboard goes, though the other is over it.
        open(&[("one", "frame-one"), ("two", "frame-two")], "one", cx);
        view.update_in(cx, |this, window, cx| this.run_action(key, window, cx));
        assert_eq!(left(cx), ["two"], "{key}");
        open(&[], "two", cx);
        view.update_in(cx, |this, window, cx| this.run_action(key, window, cx));
        assert!(left(cx).is_empty(), "{key}: {:?}", left(cx));
        assert_eq!(team_tabs(&view, cx), tabs, "{key}: no terminal closes");
    }
    // The keyboard in a terminal: the app's window stays and the pane goes.
    open(&[("one", "frame-one")], "p2", cx);
    view.update_in(cx, |this, window, cx| {
        assert!(this.model.focus_pane("p2"));
        this.run_action("pane.close", window, cx);
    });
    tabs[0] = "sp1: t1".into();
    assert_eq!((left(cx), team_tabs(&view, cx)), (vec!["one".to_owned()], tabs.clone()));
    // A target that was named is what closes.
    open(&[], "one", cx);
    view.update_in(cx, |this, window, cx| this.run_key("tab.close", json!({"id": "tb2"}), window, cx));
    assert_eq!((left(cx), team_tabs(&view, cx)), (vec!["one".to_owned()], tabs[..1].to_vec()));
}
