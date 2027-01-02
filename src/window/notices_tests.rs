// Several agents that need the person or finish within 2 s make one notice, and `agent.waiting`
// goes round those that wait. `t1` is in view; `t2` to `t6` and `m/t1` have a workspace each.

const NOTICES_ALL: [&str; 7] = ["t1", "t2", "t3", "t4", "t5", "t6", "m/t1"];

/// Sounds and desktop notices are off.
fn notices_open(cx: &mut gpui::TestAppContext) -> (TeamView, &mut gpui::VisualTestContext, Team) {
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_set(&view, |p| (p.sounds.enabled, p.notifications.desktop) = (false, false), cx);
    view.update_in(cx, |this, window, cx| {
        for n in 2..=6 {
            this.model.add_space(&format!("sp{n}"), "", "/tmp", super::Tab::new(&format!("tb{n}"), "", &format!("p{n}"), &format!("t{n}")));
        }
        this.model.add_space("m/sp1", "", "/tmp", super::Tab::new("m/tb1", "", "m/p1", "m/t1"));
        this.model.space_mut("m/sp1").unwrap().machine = Some("m".into());
        this.model.active = Some("sp1".into());
        this.sync(window, cx);
    });
    team_open_machine(&view, "m", cx);
    // The window's own tick sees that it is in front.
    notices_pass(1000, cx);
    assert!(view.update_in(cx, |this, window, _| window.is_window_active() && this.window_active));
    notices_say(&view, &team, &[], &[], cx);
    (view, cx, team)
}

/// One listing: these agents say this, the others work; `more` is listed as it is.
fn notices_say(view: &TeamView, team: &Team, states: &[(&str, &str)], more: &[serde_json::Value], cx: &mut gpui::VisualTestContext) {
    let mut recs = more.to_vec();
    for addr in NOTICES_ALL.into_iter().filter(|a| more.iter().all(|r| r["address"] != *a)) {
        let state = states.iter().find(|(a, _)| *a == addr).map_or("working", |(_, s)| *s);
        let mut rec = team_with_status(addr, None, if matches!(state, "asleep" | "finished") { "blocked" } else { state });
        match state {
            "gone" => continue,
            "asleep" => rec["asleep"] = true.into(),
            "finished" => rec["state"] = "finished".into(),
            "shell" => {
                rec["argv"] = serde_json::json!(["zsh"]);
                rec.as_object_mut().unwrap().remove("status");
            }
            _ => {}
        }
        recs.push(rec);
    }
    team_list(view, team, &recs, cx);
    cx.run_until_parked();
}

fn notices_pass(ms: u64, cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(ms));
    cx.run_until_parked();
}

/// The toasts about agents, oldest first: the overlay and its title, with the names when it is about several.
fn notices_toasts(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<(String, String)> {
    view.update(cx, |this, _| {
        this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).filter_map(|o| {
            let props = &this.copies[&o.slot].inst.props;
            let title = props["title"].as_str().unwrap_or_default();
            if ![" needs you", " need you", " finished"].iter().any(|end| title.ends_with(end)) { return None; }
            let several = title.starts_with(|c: char| c.is_ascii_digit());
            Some((o.id.clone(), if several { format!("{title}: {}", props["body"].as_str().unwrap()) } else { title.to_owned() }))
        }).collect()
    })
}

fn notices_said(view: &TeamView, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    notices_toasts(view, cx).into_iter().map(|(_, said)| said).collect()
}

/// Everyone works again, nothing is being collected and no toast is left.
fn notices_reset(view: &TeamView, team: &Team, cx: &mut gpui::VisualTestContext) {
    notices_say(view, team, &[], &[], cx);
    notices_pass(2000, cx);
    view.update_in(cx, |this, window, cx| {
        for id in this.overlays.iter().map(|o| o.id.clone()).collect::<Vec<_>>() { this.close_overlay(&id, window, cx); }
    });
    assert!(view.update(cx, |this, _| this.bursts.is_empty()));
}

fn notices_in_front(view: &TeamView, front: bool, cx: &mut gpui::VisualTestContext) {
    if front { cx.update(|window, _| window.activate_window()); } else { cx.deactivate_window(); }
    cx.run_until_parked();
    view.update(cx, |this, _| this.window_active = front);
}

fn notices_click(view: &TeamView, said: &str, cx: &mut gpui::VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let id = notices_toasts(view, cx).into_iter().find(|(_, s)| s == said).unwrap_or_else(|| panic!("no {said:?}")).0;
    // The stack lists the newest first.
    let at = view.update(cx, |this, _| {
        let index = this.overlays.iter().rev().filter(|o| o.kind == super::OverlayKind::Toast).position(|o| o.id == id).unwrap();
        this.toast_scroll.bounds_for_item(index).expect("the toast is laid out").center()
    });
    cx.simulate_click(at, gpui::Modifiers::default());
    cx.run_until_parked();
    assert!(notices_toasts(view, cx).iter().all(|(i, _)| *i != id), "the click dismisses {said:?}");
}

fn notices_inbox_open(view: &TeamView, cx: &mut gpui::VisualTestContext) -> bool {
    view.update(cx, |this, _| this.overlays.iter().any(|o| o.id == "mod-inbox"))
}

#[test]
fn agents_that_need_you_within_two_seconds_of_the_first_make_one_notice_for_those_that_still_wait() {
    in_own_process("notices_need_you");
}

#[gpui::test]
fn notices_need_you(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_need_you") { return; }
    let (view, cx, team) = notices_open(cx);
    // Each listing comes 400 ms after the one before; the last word is what is said once the 2 s are over.
    let cases: &[(&str, &[&[(&str, &str)]], &[&str])] = &[
        ("one alone", &[&[("t2", "blocked")]], &["agent t2 needs you"]),
        ("two", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "error")]], &["2 agents need you: agent t2, agent t3"]),
        ("three, in the order they came", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t4", "blocked")], &[("t2", "blocked"), ("t4", "blocked"), ("t3", "blocked")]],
            &["3 agents need you: agent t2, agent t4, agent t3"]),
        ("more than three, one on another computer", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[("t2", "blocked"), ("t3", "blocked"), ("t4", "error")],
            &[("t2", "blocked"), ("t3", "blocked"), ("t4", "error"), ("m/t1", "blocked")]], &["4 agents need you: agent t2, agent t3, agent t4 +1"]),
        ("the first is answered, one left", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[("t3", "blocked")]], &["agent t3 needs you"]),
        ("the first has ended, one left", &[&[("t2", "blocked")], &[("t2", "blocked"), ("m/t1", "blocked")], &[("t2", "gone"), ("m/t1", "blocked")]], &["agent m/t1 needs you"]),
        ("the first is answered, two left", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked"), ("t4", "working")], &[("t3", "blocked"), ("t4", "blocked")]],
            &["2 agents need you: agent t3, agent t4"]),
        ("the second goes to sleep", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[("t2", "blocked"), ("t3", "asleep")]], &["agent t2 needs you"]),
        ("the second ends", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[("t2", "blocked"), ("t3", "finished")]], &["agent t2 needs you"]),
        ("the first sleeps, one left", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[("t2", "asleep"), ("t3", "blocked")]], &["agent t3 needs you"]),
        // Its own toast was right when it came; nothing more is said.
        ("nobody left", &[&[("t2", "blocked")], &[("t2", "blocked"), ("t3", "blocked")], &[]], &["agent t2 needs you"]),
        ("the same one twice", &[&[("t2", "blocked")], &[], &[("t2", "blocked")]], &["agent t2 needs you"]),
    ];
    for (what, listings, want) in cases {
        for states in *listings {
            notices_say(&view, &team, states, &[], cx);
            assert_eq!(notices_said(&view, cx), ["agent t2 needs you"], "{what}: the first at once, the others silent");
            notices_pass(400, cx);
        }
        notices_pass(2000 - 400 * listings.len() as u64, cx);
        assert_eq!(notices_said(&view, cx), *want, "{what}");
        notices_pass(3000, cx);
        assert_eq!(notices_said(&view, cx), *want, "{what}: nothing later");
        notices_reset(&view, &team, cx);
    }
    // The one left is the one the person went to meanwhile: no notice about it.
    notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
    notices_say(&view, &team, &[("t2", "blocked"), ("t3", "blocked")], &[], cx);
    team_run(&view, "space.select", serde_json::json!({"id": "sp3"}), cx);
    notices_say(&view, &team, &[("t3", "blocked")], &[], cx);
    notices_pass(2000, cx);
    assert_eq!(notices_said(&view, cx), ["agent t2 needs you"]);
}

#[test]
fn the_two_seconds_never_grow_and_one_that_comes_right_after_them_rings_at_once() {
    in_own_process("notices_boundary");
}

#[gpui::test]
fn notices_boundary(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_boundary") { return; }
    let (view, cx, team) = notices_open(cx);
    notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
    notices_pass(1999, cx);
    notices_say(&view, &team, &[("t2", "blocked"), ("t3", "blocked")], &[], cx);
    assert_eq!(notices_said(&view, cx), ["agent t2 needs you"], "in the last millisecond");
    notices_pass(1, cx);
    let first = "2 agents need you: agent t2, agent t3";
    assert_eq!(notices_said(&view, cx), [first], "the late one did not make it longer");
    // Exactly 2 s after the first: a new first one.
    let mut waiting = vec![("t2", "blocked"), ("t3", "blocked"), ("t4", "blocked")];
    notices_say(&view, &team, &waiting, &[], cx);
    assert_eq!(notices_said(&view, cx), [first, "agent t4 needs you"]);
    waiting.push(("t5", "blocked"));
    notices_say(&view, &team, &waiting, &[], cx);
    notices_pass(1999, cx);
    assert_eq!(notices_said(&view, cx), [first, "agent t4 needs you"]);
    notices_pass(1, cx);
    assert_eq!(notices_said(&view, cx), [first, "2 agents need you: agent t4, agent t5"], "only those of the second time");
}

#[test]
fn finished_agents_are_collected_apart_from_those_that_need_you() {
    in_own_process("notices_done");
}

#[gpui::test]
fn notices_done(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_done") { return; }
    let (view, cx, team) = notices_open(cx);
    let sorted = |cx: &mut gpui::VisualTestContext| {
        let mut said = notices_said(&view, cx);
        said.sort();
        said
    };
    // Both kinds at once: each has its first notice and its own collecting.
    let mut states = vec![("t2", "blocked"), ("t3", "idle")];
    notices_say(&view, &team, &states, &[], cx);
    assert_eq!(sorted(cx), ["agent t2 needs you", "agent t3 finished"]);
    states.push(("t4", "blocked"));
    notices_say(&view, &team, &states, &[], cx);
    states.push(("t5", "done"));
    notices_say(&view, &team, &states, &[], cx);
    assert_eq!(sorted(cx), ["agent t2 needs you", "agent t3 finished"]);
    notices_pass(2000, cx);
    assert_eq!(sorted(cx), ["2 agents finished: agent t3, agent t5", "2 agents need you: agent t2, agent t4"]);
    notices_reset(&view, &team, cx);
    // One that works again, needs the person or ended has not finished.
    for other in ["working", "blocked", "gone"] {
        notices_say(&view, &team, &[("t3", "idle")], &[], cx);
        notices_say(&view, &team, &[("t3", "idle"), ("t5", "idle")], &[], cx);
        notices_say(&view, &team, &[("t3", other), ("t5", "idle")], &[], cx);
        notices_pass(2000, cx);
        let mut want = vec!["agent t5 finished"];
        if other == "blocked" { want.insert(0, "agent t3 needs you"); }
        assert_eq!(sorted(cx), want, "{other}");
        notices_reset(&view, &team, cx);
    }
}

#[test]
fn a_first_toast_the_person_closed_is_no_error_and_nothing_is_said_while_quitting() {
    in_own_process("notices_closed");
}

#[gpui::test]
fn notices_closed(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_closed") { return; }
    let (view, cx, team) = notices_open(cx);
    for quitting in [false, true] {
        notices_reset(&view, &team, cx);
        notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
        let first = notices_toasts(&view, cx)[0].0.clone();
        view.update_in(cx, |this, window, cx| this.close_overlay(&first, window, cx));
        notices_say(&view, &team, &[("t2", "blocked"), ("t3", "blocked")], &[], cx);
        assert_eq!(team_toasts(&view, cx), 0, "a closed one does not come back early");
        if quitting { super::QUITTING.store(true, std::sync::atomic::Ordering::SeqCst); }
        notices_pass(2000, cx);
        let want: &[&str] = if quitting { &[] } else { &["2 agents need you: agent t2, agent t3"] };
        assert_eq!(notices_said(&view, cx), want);
        assert_eq!(team_toasts(&view, cx), want.len(), "and no other toast");
        assert!(view.update(cx, |this, _| this.bursts.is_empty()));
    }
}

#[test]
fn a_click_on_the_toast_about_several_opens_the_inbox_or_the_last_finished_agent() {
    in_own_process("notices_clicked");
}

#[gpui::test]
fn notices_clicked(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_clicked") { return; }
    let (view, cx, team) = notices_open(cx);
    notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
    notices_say(&view, &team, &[("t2", "blocked"), ("t3", "blocked")], &[], cx);
    notices_pass(2000, cx);
    notices_click(&view, "2 agents need you: agent t2, agent t3", cx);
    assert!(notices_inbox_open(&view, cx), "the inbox opens");
    // Another one while it is up: it stays up.
    let mut waiting = vec![("t2", "blocked"), ("t3", "blocked"), ("t4", "blocked")];
    notices_say(&view, &team, &waiting, &[], cx);
    waiting.push(("t5", "blocked"));
    notices_say(&view, &team, &waiting, &[], cx);
    notices_pass(2000, cx);
    notices_click(&view, "2 agents need you: agent t4, agent t5", cx);
    assert!(notices_inbox_open(&view, cx), "an open inbox stays open");
    notices_reset(&view, &team, cx);
    notices_say(&view, &team, &[("t3", "idle")], &[], cx);
    notices_say(&view, &team, &[("t3", "idle"), ("m/t1", "idle")], &[], cx);
    notices_pass(2000, cx);
    notices_click(&view, "2 agents finished: agent t3, agent m/t1", cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("m/p1"), "the last one that finished, on its computer");
    assert!(!notices_inbox_open(&view, cx));
}

// macOS keeps osascript, which a test must not run.
#[cfg(not(target_os = "macos"))]
#[test]
fn the_desktop_notice_about_several_has_its_own_tag_and_a_click_goes_where_its_toast_goes() {
    in_own_process("notices_desktop");
}

#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn notices_desktop(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_desktop") { return; }
    let (view, cx, team) = notices_open(cx);
    cx.update(|_, cx| cx.set_app_identity(crate::os_notice::APP_ID, "Hyper-0x ADE"));
    team_set(&view, |p| p.notifications.desktop = true, cx);
    notices_in_front(&view, false, cx);
    let shown = |cx: &mut gpui::VisualTestContext| cx.shown_system_notifications().iter().map(|n| format!("{} | {} | {}", n.tag, n.title, n.actions.len())).collect::<Vec<_>>();
    let answer = |tag: &str, cx: &mut gpui::VisualTestContext| {
        let response = super::SystemNotificationResponse { tag: tag.to_owned().into(), action_id: None };
        view.update_in(cx, |this, window, cx| this.notice_answered(&response, window, cx));
        cx.run_until_parked();
    };
    notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
    notices_say(&view, &team, &[("t2", "blocked"), ("t3", "blocked")], &[], cx);
    let mut want = vec!["t2 | agent t2 needs you | 1", "agents:blocked | 2 agents need you | 1"];
    assert_eq!(shown(cx), want[..1], "the second waits, silent");
    notices_pass(2000, cx);
    assert_eq!(shown(cx), want);
    for _ in 0..2 {
        answer("agents:blocked", cx);
        assert!(notices_inbox_open(&view, cx), "it opens, and a second click leaves it open");
    }
    assert!(cx.update(|window, _| window.is_window_active()), "the window comes forward");
    notices_reset(&view, &team, cx);

    notices_in_front(&view, false, cx);
    notices_say(&view, &team, &[("t2", "idle")], &[], cx);
    notices_say(&view, &team, &[("t2", "idle"), ("t3", "idle")], &[], cx);
    notices_pass(2000, cx);
    want.extend(["t2 | agent t2 finished | 1", "agents:done | 2 agents finished | 1"]);
    assert_eq!(shown(cx), want);
    answer("agents:done", cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p3"));
    // It ended before the click: said so, no wrong place.
    notices_say(&view, &team, &[("t2", "idle"), ("t3", "gone")], &[], cx);
    let toasts = team_toasts(&view, cx);
    answer("agents:done", cx);
    assert_eq!(team_toasts(&view, cx), toasts + 1);
    assert!(view.update(cx, |this, _| this.copies[&this.overlays.last().unwrap().slot].inst.props["title"] == "That terminal has ended"));
}

#[test]
fn an_agent_in_front_gives_no_notice_alone_or_among_several_and_does_in_the_background() {
    in_own_process("notices_front");
}

#[gpui::test]
fn notices_front(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_front") { return; }
    let (view, cx, team) = notices_open(cx);
    // `t1` is the one shown.
    for state in ["blocked", "error", "idle"] {
        notices_say(&view, &team, &[("t1", state)], &[], cx);
        notices_pass(2000, cx);
        assert!(notices_said(&view, cx).is_empty(), "{state}, alone");
        notices_reset(&view, &team, cx);
    }
    notices_say(&view, &team, &[("t2", "blocked")], &[], cx);
    notices_say(&view, &team, &[("t1", "blocked"), ("t2", "blocked")], &[], cx);
    notices_pass(2000, cx);
    assert_eq!(notices_said(&view, cx), ["agent t2 needs you"], "not counted with another");
    notices_reset(&view, &team, cx);

    notices_in_front(&view, false, cx);
    notices_say(&view, &team, &[("t1", "blocked")], &[], cx);
    assert_eq!(notices_said(&view, cx), ["agent t1 needs you"], "in the background");
    notices_say(&view, &team, &[("t1", "blocked"), ("t2", "blocked")], &[], cx);
    notices_pass(2000, cx);
    assert_eq!(notices_said(&view, cx), ["2 agents need you: agent t1, agent t2"]);

    // The person comes back before the 2 s are over: what they see now is not counted.
    for (first, second, want) in [("t2", "t1", "agent t2 needs you"), ("t1", "t2", "agent t2 needs you")] {
        notices_reset(&view, &team, cx);
        notices_in_front(&view, false, cx);
        notices_say(&view, &team, &[(first, "blocked")], &[], cx);
        notices_say(&view, &team, &[(first, "blocked"), (second, "blocked")], &[], cx);
        notices_in_front(&view, true, cx);
        notices_pass(2000, cx);
        assert_eq!(notices_said(&view, cx), [want], "{first} then {second}");
    }
}

/// One listing whose new children were there before: they get no pane.
fn notices_family(view: &TeamView, team: &Team, states: &[(&str, &str)], more: &[serde_json::Value], cx: &mut gpui::VisualTestContext) {
    view.update(cx, |this, _| this.rebaseline = true);
    notices_say(view, team, states, more, cx);
}

#[test]
fn working_sub_agents_change_neither_who_waits_for_you_nor_the_way_there() {
    in_own_process("notices_family_waits");
}

#[gpui::test]
fn notices_family_waits(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_family_waits") { return; }
    let (view, cx, team) = notices_open(cx);
    let child = [team_with_status("t8", Some("t2"), "working")];
    let waiting = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| super::waiting_order(&this.live));
    notices_family(&view, &team, &[("t2", "blocked")], &child, cx);
    assert_eq!(waiting(cx), ["t2"]);
    assert_eq!(notices_said(&view, cx), ["agent t2 needs you"], "its sub-agent works, it still waits");
    team_run(&view, "agent.waiting", serde_json::json!({}), cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p2"));
    notices_family(&view, &team, &[("t2", "idle")], &child, cx);
    assert!(waiting(cx).is_empty());
    notices_reset(&view, &team, cx);
    // It finished, then its new sub-agent works: it has not finished when the 2 s are over.
    notices_family(&view, &team, &[("t2", "idle")], &[], cx);
    notices_family(&view, &team, &[("t2", "idle"), ("t3", "idle")], &[], cx);
    notices_family(&view, &team, &[("t2", "idle"), ("t3", "idle")], &child, cx);
    notices_pass(2000, cx);
    assert_eq!(notices_said(&view, cx), ["agent t3 finished"], "t2 shows as working");
}

#[test]
fn agent_waiting_goes_from_the_longest_wait_to_the_shortest_and_round_again() {
    in_own_process("notices_waiting");
}

/// `addr` waits since `since` (none: unknown).
fn notices_waits(addr: &str, status: &str, since: Option<u64>) -> serde_json::Value {
    let mut rec = team_with_status(addr, None, status);
    if let Some(ms) = since { rec["status_ms"] = ms.into(); }
    rec
}

#[gpui::test]
fn notices_waiting(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_waiting") { return; }
    let (view, cx, team) = notices_open(cx);
    let go = |cx: &mut gpui::VisualTestContext| {
        assert_eq!(team_run(&view, "agent.waiting", serde_json::json!({}), cx).get("error"), None);
        keys_shown(&view, cx).unwrap()
    };
    // Nobody: a short notice, and the screen stays. One that sleeps or ended does not count.
    notices_say(&view, &team, &[("t2", "asleep"), ("t3", "finished")], &[], cx);
    assert_eq!(go(cx), "p1");
    assert!(view.update(cx, |this, _| this.copies[&this.overlays.last().unwrap().slot].inst.props["title"] == "No agent needs you"));

    let waits = [
        notices_waits("t2", "blocked", None),
        notices_waits("t3", "error", Some(300)),
        notices_waits("t4", "blocked", Some(100)),
        notices_waits("t5", "blocked", None),
        notices_waits("t6", "blocked", Some(300)),
        notices_waits("m/t1", "blocked", Some(200)),
    ];
    notices_say(&view, &team, &[], &waits, cx);
    let walked: Vec<_> = (0..7).map(|_| go(cx)).collect();
    assert_eq!(walked, ["p4", "m/p1", "p3", "p6", "p2", "p5", "p4"], "equal and unknown times by address");
    // The one in view was answered: back to the longest wait.
    notices_say(&view, &team, &[], &[&waits[..2], &waits[3..]].concat(), cx);
    assert_eq!(go(cx), "m/p1");
    // Only one: it stays there.
    notices_say(&view, &team, &[], &waits[5..], cx);
    assert_eq!((go(cx), go(cx)), ("m/p1".into(), "m/p1".into()));
}

#[test]
fn agent_waiting_from_a_plain_shell_starts_with_the_longest_wait() {
    in_own_process("notices_waiting_from_shell");
}

#[gpui::test]
fn notices_waiting_from_shell(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_waiting_from_shell") { return; }
    let (view, cx, team) = notices_open(cx);
    notices_say(&view, &team, &[("t1", "shell")], &[notices_waits("t2", "blocked", Some(100)), notices_waits("t3", "blocked", Some(200))], cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p1"));
    team_run(&view, "agent.waiting", serde_json::json!({}), cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p2"), "t2 waits longest and was not in view");
}

#[test]
fn agent_waiting_shows_a_sub_agent_that_has_no_pane() {
    in_own_process("notices_waiting_no_pane");
}

#[gpui::test]
fn notices_waiting_no_pane(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_waiting_no_pane") { return; }
    let (view, cx, team) = notices_open(cx);
    let mut child = team_with_status("t9", Some("t1"), "blocked");
    child["status_ms"] = 100.into();
    notices_family(&view, &team, &[], &[child, notices_waits("t2", "blocked", Some(200))], cx);
    assert_eq!(view.update(cx, |this, _| this.model.pane_of("t9")), None);
    team_run(&view, "agent.waiting", serde_json::json!({}), cx);
    assert!(view.update(cx, |this, _| this.visible_addresses().iter().any(|a| a == "t9") || this.overlays.iter().any(|o| o.id == "terminal-peek")), "t9 is on screen");
    team_run(&view, "agent.waiting", serde_json::json!({}), cx);
    assert_eq!(keys_shown(&view, cx).as_deref(), Some("p2"), "again: the next");
}

#[test]
fn only_a_live_awake_agent_that_is_blocked_or_has_an_error_waits() {
    use serde_json::json;
    for (rec, want) in [
        (json!({"state": "live", "status": "blocked"}), true),
        (json!({"state": "live", "status": "error", "asleep": false}), true),
        (json!({"state": "live", "status": "blocked", "asleep": true}), false),
        (json!({"state": "finished", "status": "blocked"}), false),
        (json!({"status": "blocked"}), false),
        (json!({"state": "live", "status": "working"}), false),
        (json!({"state": "live", "status": null}), false),
        (json!({}), false),
        (serde_json::Value::Null, false),
    ] {
        assert_eq!(super::waits(&rec), want, "{rec}");
    }
    assert!(super::waiting_order(&std::collections::HashMap::new()).is_empty());
    let waits = |ms: serde_json::Value| json!({"state": "live", "status": "blocked", "status_ms": ms});
    let live = [("t1", waits(json!("5"))), ("t10", waits(json!(0))), ("m/t1", waits(json!(null))), ("t2", waits(json!(0)))].map(|(a, r)| (a.to_owned(), r));
    assert_eq!(super::waiting_order(&live.into()), ["t10", "t2", "m/t1", "t1"], "0 is a time, a text is none");
}

#[test]
fn several_agents_without_a_name_of_their_own_are_told_by_their_space_and_tab() {
    in_own_process("notices_places");
}

#[gpui::test]
fn notices_places(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_places") { return; }
    let (view, cx, team) = notices_open(cx);
    view.update(cx, |this, _| {
        for (space, tab) in [("sp2", "login"), ("sp3", "docs")] { this.model.space_mut(space).unwrap().tabs[0].name = tab.into(); }
    });
    let nameless = |addr: &str| {
        let mut rec = team_with_status(addr, None, "blocked");
        rec.as_object_mut().unwrap().remove("name");
        rec
    };
    notices_say(&view, &team, &[("t4", "blocked")], &[nameless("t2"), nameless("t3")], cx);
    notices_pass(2000, cx);
    let said = notices_said(&view, cx);
    assert_eq!(said.len(), 1, "{said:?}");
    let mut who: Vec<_> = said[0].strip_prefix("3 agents need you: ").unwrap_or_else(|| panic!("{said:?}")).split(", ").collect();
    who.sort_unstable();
    let mut want = vec!["tmp / login", "tmp / docs", "agent t4"];
    want.sort_unstable();
    assert_eq!(who, want, "by place, the named one by its name");
}

#[test]
fn agent_waiting_leaves_out_a_computer_that_is_out_of_reach() {
    in_own_process("notices_waiting_away");
}

#[gpui::test]
fn notices_waiting_away(cx: &mut gpui::TestAppContext) {
    if !running_alone("notices_waiting_away") { return; }
    let (view, cx, team) = notices_open(cx);
    let machine = |state: &str, cx: &mut gpui::VisualTestContext| {
        let list = serde_json::json!({"machines": [{"name": "m", "state": state, "since_ms": 1}]});
        view.update_in(cx, |this, window, cx| { this.documents_updated(Some(list), vec![], window, cx); });
    };
    let go = |cx: &mut gpui::VisualTestContext| {
        team_run(&view, "agent.waiting", serde_json::json!({}), cx);
        keys_shown(&view, cx).unwrap()
    };
    let far = notices_waits("m/t1", "blocked", Some(100));
    let both = [far.clone(), notices_waits("t2", "blocked", Some(200))];
    for state in ["connecting", "unavailable", "needs_login"] {
        machine(state, cx);
        notices_say(&view, &team, &[], &both, cx);
        assert_eq!((go(cx), go(cx)), ("p2".into(), "p2".into()), "{state}");
        notices_say(&view, &team, &[], std::slice::from_ref(&far), cx);
        assert_eq!(go(cx), "p2", "{state}: nobody else to go to");
        assert!(view.update(cx, |this, _| this.copies[&this.overlays.last().unwrap().slot].inst.props["title"] == "No agent needs you"), "{state}");
        notices_reset(&view, &team, cx);
    }
    machine("connected", cx);
    team_open_machine(&view, "m", cx);
    notices_say(&view, &team, &[], &both, cx);
    assert_eq!(go(cx), "m/p1", "back: the longest wait again");
}
