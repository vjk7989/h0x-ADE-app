// An agent whose turn is over shows as working, and does not ring "finished", while what it
// started still works. `t1` is in view; the parents `t2` and `m/t1` have a workspace each.

const IDLE_HALF_HOUR: u64 = 30 * 60 * 1000;

/// Sounds and desktop notices are off.
fn idle_open(cx: &mut gpui::TestAppContext) -> (TeamView, &mut gpui::VisualTestContext, Team) {
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    team_set(&view, |p| (p.sounds.enabled, p.notifications.desktop) = (false, false), cx);
    view.update_in(cx, |this, window, cx| {
        this.model.add_space("sp2", "", "/tmp", super::Tab::new("tb2", "", "p2", "t2"));
        this.model.add_space("m/sp1", "", "/tmp", super::Tab::new("m/tb1", "", "m/p1", "m/t1"));
        this.model.space_mut("m/sp1").unwrap().machine = Some("m".into());
        this.model.active = Some("sp1".into());
        this.sync(window, cx);
    });
    team_open_machine(&view, "m", cx);
    idle_again(&view, &team, cx);
    (view, cx, team)
}

/// One listing: `recs`, and those of `t1`, `t2` and `m/t1` that are not among them, working.
/// New children were there before, so they get no pane.
fn idle_list(view: &TeamView, team: &Team, recs: &[serde_json::Value], cx: &mut gpui::VisualTestContext) {
    let mut all = recs.to_vec();
    all.extend(["t1", "t2", "m/t1"].iter().filter(|a| recs.iter().all(|r| r["address"] != **a)).map(|a| team_with_status(a, None, "working")));
    view.update(cx, |this, _| this.rebaseline = true);
    team_list(view, team, &all, cx);
    team_ticks(view, 2, cx);
}

/// `parent` with the turn over, above `children`.
fn idle_family(parent: serde_json::Value, children: &[serde_json::Value]) -> Vec<serde_json::Value> {
    [vec![parent], children.to_vec()].concat()
}

/// Everyone works, and no toast is left.
fn idle_again(view: &TeamView, team: &Team, cx: &mut gpui::VisualTestContext) {
    idle_list(view, team, &[], cx);
    // Whatever waits to be said about the last case is said now.
    cx.executor().advance_clock(std::time::Duration::from_secs(3));
    cx.run_until_parked();
    view.update_in(cx, |this, window, cx| {
        for id in this.overlays.iter().map(|o| o.id.clone()).collect::<Vec<_>>() { this.close_overlay(&id, window, cx); }
    });
}

/// What the lists show of `addr`, and the notices so far.
fn idle_seen(view: &TeamView, addr: &str, cx: &mut gpui::VisualTestContext) -> (Option<&'static str>, Vec<String>) {
    view.update(cx, |this, _| {
        let titles = this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast)
            .filter_map(|o| this.copies[&o.slot].inst.props["title"].as_str().map(str::to_owned))
            .filter(|t| t.ends_with(" finished") || t.ends_with(" needs you")).collect();
        (this.model.status(addr), titles)
    })
}

/// `addr` says `status` and has these 7501 sub-records.
fn idle_records(addr: &str, status: &str, records: serde_json::Value) -> serde_json::Value {
    let mut rec = team_with_status(addr, None, status);
    rec["status_ms"] = crate::model::now_ms().into();
    rec["records"] = records;
    rec
}

#[test]
fn a_parent_whose_turn_is_over_works_until_the_last_one_below_it_stops_and_then_finishes_once() {
    in_own_process("idle_parent_lifted");
}

#[gpui::test]
fn idle_parent_lifted(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("idle_parent_lifted") { return; }
    let (view, cx, team) = idle_open(cx);
    let child = |addr: &str, parent: &str, status: &str| team_with_status(addr, Some(parent), status);
    let with = |key: &str, value: serde_json::Value| {
        let mut rec = child("t8", "t2", "working");
        rec[key] = value;
        rec
    };
    let parent = |addr: &str| team_with_status(addr, None, "idle");
    let many = |last: &str| (0..99).map(|n| child(&format!("t{}", 100 + n), "t2", if n == 57 { last } else { "idle" })).collect::<Vec<_>>();
    // The parent, the listing that lifts it, and the one in which the last one stopped.
    let cases = [
        ("a child", "t2", idle_family(parent("t2"), &[child("t8", "t2", "working")]), idle_family(parent("t2"), &[child("t8", "t2", "idle")])),
        ("a child that needs the person", "t2", idle_family(parent("t2"), &[child("t8", "t2", "blocked")]), idle_family(parent("t2"), &[child("t8", "t2", "done")])),
        ("the second of two", "t2", idle_family(parent("t2"), &[child("t8", "t2", "idle"), child("t9", "t2", "working")]), idle_family(parent("t2"), &[child("t8", "t2", "idle"), child("t9", "t2", "idle")])),
        ("one of 99", "t2", idle_family(parent("t2"), &many("working")), idle_family(parent("t2"), &many("idle"))),
        ("a grandchild", "t2", idle_family(parent("t2"), &[child("t8", "t2", "idle"), child("t9", "t8", "working")]), idle_family(parent("t2"), &[child("t8", "t2", "idle"), child("t9", "t8", "idle")])),
        ("on another computer", "m/t1", idle_family(parent("m/t1"), &[child("m/t8", "m/t1", "working")]), idle_family(parent("m/t1"), &[child("m/t8", "m/t1", "idle")])),
        ("a sub-record", "t2", vec![idle_records("t2", "idle", json!({"a": {"state": "done"}, "a/b": {"state": "working"}}))], vec![idle_records("t2", "idle", json!({"a": {"state": "done"}, "a/b": {"state": "done"}}))]),
        ("a sub-record that needs the person", "t2", vec![idle_records("t2", "done", json!({"a": {"state": "blocked", "kind": "permission"}}))], vec![idle_records("t2", "done", json!({}))]),
        // It can stop without a word, too.
        ("its program ended", "t2", idle_family(parent("t2"), &[child("t8", "t2", "working")]), vec![parent("t2")]),
        ("it sleeps", "t2", idle_family(parent("t2"), &[child("t8", "t2", "working")]), idle_family(parent("t2"), &[with("asleep", json!(true))])),
        ("its status is lost with the connection", "t2", idle_family(parent("t2"), &[child("t8", "t2", "working")]), idle_family(parent("t2"), &[with("status", json!(null))])),
        ("it has an error", "t2", idle_family(parent("t2"), &[child("t8", "t2", "working")]), idle_family(parent("t2"), &[child("t8", "t2", "error")])),
    ];
    for (what, addr, busy, quiet) in &cases {
        // Only the person can answer it.
        let told = if *what == "a child that needs the person" { vec!["agent t8 needs you".to_owned()] } else { vec![] };
        for _ in 0..2 { idle_list(&view, &team, busy, cx); }
        assert_eq!(idle_seen(&view, addr, cx), (Some("working"), told.clone()), "{what}");
        for _ in 0..3 {
            idle_list(&view, &team, quiet, cx);
            cx.executor().advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        let (status, said) = idle_seen(&view, addr, cx);
        assert_eq!(said, [&told[..], &[format!("agent {addr} finished")]].concat(), "{what}: once");
        assert_ne!(status, Some("working"), "{what}");
        idle_again(&view, &team, cx);
        // The parent goes on by itself before the last one stops: nothing finished.
        idle_list(&view, &team, busy, cx);
        idle_list(&view, &team, &busy.iter().filter(|r| r["address"] != *addr).cloned().collect::<Vec<_>>(), cx);
        idle_list(&view, &team, &quiet.iter().filter(|r| r["address"] != *addr).cloned().collect::<Vec<_>>(), cx);
        assert_eq!(idle_seen(&view, addr, cx), (Some("working"), told), "{what}: it works again");
        idle_again(&view, &team, cx);
    }
}

#[test]
fn nothing_else_makes_a_parent_work() {
    in_own_process("idle_parent_not_lifted");
}

#[gpui::test]
fn idle_parent_not_lifted(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("idle_parent_not_lifted") { return; }
    let (view, cx, team) = idle_open(cx);
    let child = |addr: &str, parent: &str| team_with_status(addr, Some(parent), "working");
    let idle = || team_with_status("t2", None, "idle");
    let own = |records: serde_json::Value| vec![idle_records("t2", "idle", records)];
    let mut cases = vec![
        ("no records", own(json!(null))),
        ("records of another shape", own(json!(["working"]))),
        ("records as a text", own(json!("working"))),
        ("records without a state", own(json!({"a": null, "b": {}, "c": "working"}))),
        ("a sub-record with an error", own(json!({"a": {"state": "error"}}))),
        ("a sub-agent with an error", idle_family(idle(), &[team_with_status("t8", Some("t2"), "error")])),
        ("a parent loop elsewhere", idle_family(idle(), &[child("t8", "t9"), child("t9", "t8")])),
        ("its own parent", idle_family(idle(), &[child("t8", "t8")])),
        ("a parent that is not listed", idle_family(idle(), &[child("t8", "t77")])),
        ("an empty parent", idle_family(idle(), &[child("t8", "")])),
        ("the same number on another computer", idle_family(idle(), &[child("m/t8", "m/t2")])),
    ];
    let mut no_time = own(json!({"a": {"state": "working"}}));
    no_time[0].as_object_mut().unwrap().remove("status_ms");
    cases.push(("a sub-record and no time", no_time));
    for (what, recs) in &cases {
        idle_list(&view, &team, recs, cx);
        let (status, said) = idle_seen(&view, "t2", cx);
        assert_ne!(status, Some("working"), "{what}");
        assert_eq!(said, ["agent t2 finished"], "{what}");
        idle_again(&view, &team, cx);
    }
    // The parent's own "needs you" wins over what works below it.
    for word in ["blocked", "error"] {
        idle_list(&view, &team, &idle_family(team_with_status("t2", None, word), &[child("t8", "t2")]), cx);
        assert_eq!(idle_seen(&view, "t2", cx), (Some("blocked"), vec!["agent t2 needs you".to_owned()]), "{word}");
        idle_again(&view, &team, cx);
    }
    // One that never said a word is not an agent at work, and one that sleeps does not work.
    let mut asleep = idle();
    asleep["asleep"] = true.into();
    for (what, rec, want) in [("no word", team_rec("t2", None), None), ("asleep", asleep, Some("idle"))] {
        idle_list(&view, &team, &idle_family(rec, &[child("t8", "t2")]), cx);
        let status = idle_seen(&view, "t2", cx).0;
        assert_eq!(status.map(|s| if s == "done" { "idle" } else { s }), want, "{what}");
        idle_again(&view, &team, cx);
    }
}

#[test]
fn a_sub_record_that_never_ends_holds_the_parent_for_half_an_hour_only() {
    in_own_process("idle_parent_half_hour");
}

#[gpui::test]
fn idle_parent_half_hour(cx: &mut gpui::TestAppContext) {
    if !running_alone("idle_parent_half_hour") { return; }
    let (view, cx, team) = idle_open(cx);
    // The turn ended `ago` ms ago.
    let ended = |ago: u64| {
        let mut rec = idle_records("t2", "idle", serde_json::json!({"a": {"state": "working"}}));
        rec["status_ms"] = (crate::model::now_ms() - ago).into();
        vec![rec]
    };
    for ago in [IDLE_HALF_HOUR, IDLE_HALF_HOUR + 1000, 100 * IDLE_HALF_HOUR] {
        idle_list(&view, &team, &ended(ago), cx);
        let (status, said) = idle_seen(&view, "t2", cx);
        assert_ne!(status, Some("working"), "{ago}");
        assert_eq!(said, ["agent t2 finished"], "{ago}");
        idle_again(&view, &team, cx);
    }
    // Five seconds are left; then the window's own tick, without a new listing, sees that they are over.
    let started = std::time::Instant::now();
    idle_list(&view, &team, &ended(IDLE_HALF_HOUR - 5000), cx);
    let before = idle_seen(&view, "t2", cx);
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "this computer is too slow for the test");
    assert_eq!(before, (Some("working"), vec![]));
    std::thread::sleep(std::time::Duration::from_millis(5100).saturating_sub(started.elapsed()));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    team_ticks(&view, 2, cx);
    let (status, said) = idle_seen(&view, "t2", cx);
    assert_ne!(status, Some("working"));
    assert_eq!(said, ["agent t2 finished"], "once");
    idle_again(&view, &team, cx);
    // A sub-agent is a terminal of its own: no such limit.
    let mut long = team_with_status("t2", None, "idle");
    long["status_ms"] = (crate::model::now_ms() - 2 * IDLE_HALF_HOUR).into();
    idle_list(&view, &team, &idle_family(long, &[team_with_status("t8", Some("t2"), "working")]), cx);
    assert_eq!(idle_seen(&view, "t2", cx), (Some("working"), vec![]));
}

#[test]
fn a_child_that_needs_the_person_under_an_idle_parent_is_told_once_each_time() {
    in_own_process("idle_parent_child_waits");
}

#[gpui::test]
fn idle_parent_child_waits(cx: &mut gpui::TestAppContext) {
    if !running_alone("idle_parent_child_waits") { return; }
    let (view, cx, team) = idle_open(cx);
    let list = |parent: &str, child: &str, cx: &mut gpui::VisualTestContext| {
        for _ in 0..3 {
            idle_list(&view, &team, &[team_with_status("t2", None, parent), team_with_status("t8", Some("t2"), child)], cx);
            cx.executor().advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        idle_seen(&view, "t2", cx).1
    };
    let needs = |n: usize| vec!["agent t8 needs you".to_owned(); n];

    assert_eq!(list("idle", "working", cx), needs(0));
    assert_eq!(list("idle", "blocked", cx), needs(1), "once, however often it is listed");
    assert_eq!(list("idle", "working", cx), needs(1), "answered");
    assert_eq!(list("idle", "blocked", cx), needs(2), "another question");
    idle_again(&view, &team, cx);

    // A parent at work answers its child; once its turn is over, only the person can.
    assert_eq!(list("working", "working", cx), needs(0));
    assert_eq!(list("working", "blocked", cx), needs(0), "the parent works");
    assert_eq!(list("idle", "blocked", cx), needs(1), "the parent ended its turn");
    idle_again(&view, &team, cx);

    // In front of the person, as for any other agent.
    view.update_in(cx, |this, window, cx| {
        assert!(this.model.split("p1", super::Axis::Row, "p8", "t8"));
        this.sync(window, cx);
    });
    for (front, n) in [(true, 0), (false, 1)] {
        notices_in_front(&view, front, cx);
        assert_eq!(list("idle", "working", cx), needs(0));
        assert_eq!(list("idle", "blocked", cx), needs(n), "the window is in front: {front}");
        idle_again(&view, &team, cx);
    }
}

#[test]
fn a_parent_does_not_finish_while_the_computer_of_its_child_is_out_of_reach() {
    in_own_process("idle_parent_child_away");
}

#[gpui::test]
fn idle_parent_child_away(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("idle_parent_child_away") { return; }
    let (view, cx, team) = idle_open(cx);
    let machines = |list: serde_json::Value, cx: &mut gpui::VisualTestContext| {
        view.update_in(cx, |this, window, cx| { this.documents_updated(Some(json!({"machines": list})), vec![], window, cx); });
    };
    let list = |child: Option<serde_json::Value>, cx: &mut gpui::VisualTestContext| {
        let recs: Vec<_> = [team_with_status("t2", None, "idle")].into_iter().chain(child.map(|status| {
            let mut rec = team_rec("m/t8", Some("t2"));
            rec["status"] = status;
            rec
        })).collect();
        for _ in 0..3 {
            idle_list(&view, &team, &recs, cx);
            cx.executor().advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
        }
        idle_seen(&view, "t2", cx)
    };
    let works = (Some("working"), vec![]);
    for back in [true, false] {
        assert_eq!(list(Some(json!("working")), cx), works);
        for state in ["connecting", "unavailable"] {
            machines(json!([{"name": "m", "state": state, "since_ms": 1}]), cx);
            assert_eq!(list(Some(json!(null)), cx), works, "{state}: nobody knows that it ended");
        }
        let (status, said) = if back {
            machines(json!([{"name": "m", "state": "connected", "since_ms": 1}]), cx);
            team_open_machine(&view, "m", cx);
            assert_eq!(list(Some(json!("working")), cx), works, "it worked on");
            list(Some(json!("idle")), cx)
        } else {
            // The computer was removed: nothing below the parent is left to wait for.
            machines(json!([]), cx);
            list(None, cx)
        };
        assert_ne!(status, Some("working"), "back: {back}");
        assert_eq!(said, ["agent t2 finished"], "back: {back}");
        idle_again(&view, &team, cx);
    }
}
