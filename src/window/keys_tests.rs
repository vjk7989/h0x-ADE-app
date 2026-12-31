// Where typed keys go when the space in view goes away: `t1` is in `sp1` here, `m/t1` in `m/sp1` on machine m.

/// Types one key with every terminal running, and gives the terminals that got it.
fn keys_go_to(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    cx.run_until_parked();
    view.update(cx, |this, cx| for term in this.terms.values() { term.view.update(cx, |v, _| v.plug_in()); });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let got = |cx: &mut gpui::VisualTestContext| {
        view.update(cx, |this, cx| {
            let mut got = std::collections::BTreeMap::new();
            for term in this.terms.values() {
                *got.entry(term.address.clone()).or_insert(0) += term.view.read(cx).sent.borrow().concat().iter().filter(|b| **b == b'q').count();
            }
            got
        })
    };
    let before = got(cx);
    cx.simulate_keystrokes("q");
    got(cx).into_iter().filter(|(addr, n)| *n > before.get(addr).copied().unwrap_or(0)).map(|(addr, _)| addr).collect()
}

/// A new layout of `machine` arrives: these spaces, each one tab with a row of these `(pane, terminal)`.
fn keys_layout(view: &TeamView, machine: &str, spaces: &[(&str, &[(&str, &str)])], cx: &mut gpui::VisualTestContext) {
    let spaces: Vec<_> = spaces.iter().map(|(space, panes)| {
        let blocks: Vec<_> = panes.iter().map(|(pane, terminal)| serde_json::json!({"id": pane, "type": "block", "content": {"terminal": terminal}})).collect();
        let root = if blocks.len() == 1 { blocks[0].clone() } else { serde_json::json!({"id": format!("row-{space}"), "type": "row", "children": blocks}) };
        serde_json::json!({"id": space, "name": "", "folder": "/tmp", "tabs": [{"id": format!("tab-{space}"), "name": "", "root": root}]})
    }).collect();
    let document: crate::mirror::Document = serde_json::from_value(serde_json::json!({"spaces": spaces})).unwrap();
    view.update_in(cx, |this, window, cx| {
        let version = this.documents[machine].version + 1;
        let result = (machine.to_owned(), crate::mirror_sync::Outcome::Read(document, version));
        if this.documents_updated(None, vec![result], window, cx) { this.sync(window, cx); }
    });
    cx.run_until_parked();
}

fn keys_shown(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Option<String> {
    view.update(cx, |this, _| this.model.focused_pane())
}

fn keys_click(view: &TeamView, slot: &str, cx: &mut gpui::VisualTestContext) {
    let at = view.update(cx, |this, _| this.bounds.borrow().get(slot).map(|b| b.center())).unwrap_or_else(|| panic!("{slot} is not laid out"));
    cx.simulate_click(at, gpui::Modifiers::default());
}

#[test]
fn another_computers_space_in_the_place_of_the_one_in_view_gets_no_keys_until_a_click() {
    in_own_process("keys_other_computer");
}

#[gpui::test]
fn keys_other_computer(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_other_computer") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    assert_eq!(keys_go_to(&view, cx), ["t1"]);
    keys_layout(&view, "", &[], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"));
    assert!(keys_go_to(&view, cx).is_empty());
    // Listings and redraws go on meanwhile.
    team_list(&view, &team, &[team_rec("m/t1", None)], cx);
    team_ticks(&view, 3, cx);
    assert!(keys_go_to(&view, cx).is_empty());
    keys_click(&view, "m/p1", cx);
    assert_eq!(keys_go_to(&view, cx), ["m/t1"]);
}

#[test]
fn going_to_another_pane_gives_the_keyboard_back_without_a_click() {
    in_own_process("keys_pane_changed");
}

#[gpui::test]
fn keys_pane_changed(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_pane_changed") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    keys_layout(&view, "m", &[("sp1", &[("p1", "t1"), ("p2", "t2")])], cx);
    keys_layout(&view, "", &[], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"));
    assert!(keys_go_to(&view, cx).is_empty());
    team_run(&view, "pane.focus", serde_json::json!({"pane": "m/p2"}), cx);
    assert_eq!(keys_go_to(&view, cx), ["m/t2"]);
}

#[test]
fn the_next_space_on_the_same_computer_has_the_keyboard_at_once() {
    in_own_process("keys_same_computer");
}

#[gpui::test]
fn keys_same_computer(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_same_computer") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    keys_layout(&view, "", &[("sp1", &[("p1", "t1")]), ("sp2", &[("p2", "t2")])], cx);
    assert_eq!(keys_go_to(&view, cx), ["t1"], "a new space beside the one in view");
    keys_layout(&view, "", &[("sp2", &[("p2", "t2")])], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p2"));
    assert_eq!(keys_go_to(&view, cx), ["t2"]);
}

#[test]
fn removing_a_computer_holds_the_keys_only_when_its_space_was_in_view() {
    in_own_process("keys_removed_computer");
}

#[gpui::test]
fn keys_removed_computer(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_removed_computer") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for in_view in [false, true] {
        team_with_remote(&view, &team, cx);
        if in_view { team_run(&view, "space.select", serde_json::json!({"id": "m/sp1"}), cx); }
        assert_eq!(keys_go_to(&view, cx), [if in_view { "m/t1" } else { "t1" }]);
        view.update_in(cx, |this, window, cx| {
            if this.documents_updated(Some(serde_json::json!({"machines": []})), vec![], window, cx) { this.sync(window, cx); }
        });
        assert_eq!(keys_shown(&view, cx).as_deref(), Some("p1"));
        if in_view {
            assert!(keys_go_to(&view, cx).is_empty());
            keys_click(&view, "p1", cx);
        }
        assert_eq!(keys_go_to(&view, cx), ["t1"], "its space in view: {in_view}");
    }
}

#[test]
fn closing_a_dialog_does_not_give_the_keys_to_another_computers_terminal() {
    in_own_process("keys_dialog");
}

#[gpui::test]
fn keys_dialog(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_dialog") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    for before in [true, false] {
        team_with_remote(&view, &team, cx);
        let open = |cx: &mut gpui::VisualTestContext| view.update_in(cx, |this, window, cx| this.open_overlay("ask".into(), serde_json::json!({"kind": "dialog"}), window, cx));
        if before { open(cx); }
        keys_layout(&view, "", &[], cx);
        if !before { open(cx); }
        assert!(keys_go_to(&view, cx).is_empty(), "opened before: {before}");
        view.update_in(cx, |this, window, cx| this.close_overlay("ask", window, cx));
        assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"));
        assert!(keys_go_to(&view, cx).is_empty(), "closed, opened before: {before}");
        keys_click(&view, "m/p1", cx);
        assert_eq!(keys_go_to(&view, cx), ["m/t1"], "opened before: {before}");
    }
}

#[test]
fn an_agent_view_that_moves_to_another_computers_agent_gets_no_keys_until_a_click() {
    in_own_process("keys_agent_view");
}

#[gpui::test]
fn keys_agent_view(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_agent_view") { return; }
    let (view, cx, team) = open_team_in(cx, serde_json::json!({"id": "agent", "type": "block", "content": {"agent": "focused"}}), 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    let remote = team_with_status("m/t1", None, "working");
    team_list(&view, &team, &[team_with_status("t1", None, "working"), remote.clone()], cx);
    assert_eq!(keys_go_to(&view, cx), ["t1"]);
    keys_layout(&view, "", &[], cx);
    team_list(&view, &team, &[remote], cx);
    assert!(keys_go_to(&view, cx).is_empty());
    cx.simulate_click(gpui::point(gpui::px(900.0), gpui::px(450.0)), gpui::Modifiers::default());
    assert_eq!(keys_go_to(&view, cx), ["m/t1"]);
}

#[test]
fn a_terminal_block_with_the_keyboard_does_not_lose_it_to_another_computers_terminal() {
    in_own_process("keys_terminal_block");
}

#[gpui::test]
fn keys_terminal_block(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_terminal_block") { return; }
    let layout = serde_json::json!({"id": "root", "type": "row", "children": [
        {"id": "context", "type": "block", "content": {"tab": "active"}},
        {"id": "side", "type": "block", "content": {"terminal": "t9"}}
    ]});
    let (view, cx, team) = open_team_in(cx, layout, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    team_list(&view, &team, &[team_rec("t1", None), team_rec("t9", None), team_rec("m/t1", None)], cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    keys_click(&view, "side", cx);
    assert_eq!(keys_go_to(&view, cx), ["t9"]);
    keys_layout(&view, "", &[], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"));
    let got = keys_go_to(&view, cx);
    assert!(!got.contains(&"m/t1".to_owned()), "{got:?}");
}

#[test]
fn another_change_on_the_other_computer_does_not_end_the_wait_for_the_person() {
    in_own_process("keys_changed_again");
}

#[gpui::test]
fn keys_changed_again(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_changed_again") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    keys_layout(&view, "", &[], cx);
    assert!(keys_go_to(&view, cx).is_empty());
    keys_layout(&view, "m", &[("sp2", &[("p2", "t2")])], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p2"));
    let got = keys_go_to(&view, cx);
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn a_last_program_that_ends_here_does_not_pass_the_keys_to_another_computer() {
    in_own_process("keys_program_ended");
}

#[gpui::test]
fn keys_program_ended(cx: &mut gpui::TestAppContext) {
    if !running_alone("keys_program_ended") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_with_remote(&view, &team, cx);
    assert_eq!(keys_go_to(&view, cx), ["t1"]);
    view.update_in(cx, |this, window, cx| {
        let ended = Ok(serde_json::json!({"state": "finished", "reason": "exited"}));
        this.checked_closed(this.core_generation, vec![("p1".into(), "t1".into(), ended)], window, cx);
    });
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"));
    let got = keys_go_to(&view, cx);
    assert!(got.is_empty(), "{got:?}");
}
