// What the window says when something did not happen, and what it keeps of a newer version's files.

/// The toasts that name `word`, in their title or text.
fn told_about(view: &TeamView, word: &str, cx: &mut gpui::VisualTestContext) -> usize {
    view.update(cx, |this, _| {
        this.overlays.iter().filter(|o| o.kind == super::OverlayKind::Toast).filter(|o| {
            let props = &this.copies[&o.slot].inst.props;
            ["title", "body"].iter().any(|k| props[*k].as_str().is_some_and(|t| t.contains(word)))
        }).count()
    })
}

/// Waits up to 3 seconds for a toast that names `word`, then a little for a second one.
fn told_soon(view: &TeamView, word: &str, cx: &mut gpui::VisualTestContext) -> usize {
    let mut left = 60;
    while left > 0 {
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| this.tell_problems(window, cx));
        if told_about(view, word, cx) > 0 { left = left.min(6); }
        left -= 1;
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    told_about(view, word, cx)
}

#[test]
fn a_clicked_file_that_does_not_open_is_told_once() {
    in_own_process("told_not_opened");
}

#[gpui::test]
fn told_not_opened(cx: &mut gpui::TestAppContext) {
    if !running_alone("told_not_opened") { return; }
    let (view, cx, _team) = open_team(cx, 1800.0, 900.0);
    // A device, not a file of this computer: refused before any program starts.
    let refused = |name: &str| std::path::PathBuf::from(format!(r"\\.\h0x-none\{name}"));
    view.update_in(cx, |this, window, cx| this.open_in_files(refused("clicked.py"), None, window, cx));
    assert_eq!(told_soon(&view, "clicked.py", cx), 1, "a click that opens nothing says so");

    // The Files panel never listens: after its last try the file goes to the system, which refuses it.
    view.update(cx, |this, cx| this.deliver_open(refused("waited.py"), None, cx));
    for _ in 0..50 {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
    }
    assert_eq!(told_soon(&view, "waited.py", cx), 1, "nor does one that waited for the panel");

    // No program to open it with.
    #[cfg(unix)]
    {
        // SAFETY: the process runs this test alone.
        unsafe { std::env::set_var("PATH", crate::mods::app_dir().join("no programs")) };
        let dir = std::env::temp_dir().join(format!("h0x-told-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("local.md"), "text").unwrap();
        view.update_in(cx, |this, window, cx| this.open_in_files(dir.join("local.md"), None, window, cx));
        let told = told_soon(&view, "local.md", cx);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(told, 1, "the program is missing");
    }
}

#[test]
fn panes_left_out_of_a_connected_computers_layout_are_told_once() {
    in_own_process("told_left_out");
}

#[gpui::test]
fn told_left_out(cx: &mut gpui::TestAppContext) {
    use serde_json::{Value, json};
    if !running_alone("told_left_out") { return; }
    let (view, cx) = open_window(cx, "unused", "", json!({"id": "root", "type": "block", "content": {"agent": "focused"}}));
    cx.run_until_parked();
    let terminal = json!({"id": "p1", "type": "block", "content": {"terminal": "t1"}});
    let files = json!({"id": "p2", "type": "block", "content": {"mod": "files", "props": {}}});
    let doc = |panes: &[&Value]| json!({"spaces": [{"id": "s1", "name": "Work", "folder": "/w", "tabs": [{"id": "tb1", "name": "", "root": {"id": "r1", "type": "row", "children": panes}}]}]});
    let (whole, plain) = (doc(&[&terminal, &files]), doc(&[&terminal]));
    view.update(cx, |this, _| {
        this.core = crate::core_link::answering(move |method, params| match (method, params["on"].as_str()) {
            ("doc.get", Some("cloud")) => Some(Ok(json!({"version": 3, "value": whole}))),
            ("doc.get", Some("plain")) => Some(Ok(json!({"version": 3, "value": plain}))),
            ("doc.get", _) => Some(Ok(json!({"version": 1, "value": null}))),
            ("doc.set", _) => Some(Ok(json!({"version": 4}))),
            _ => Some(Err(json!({"message": "not here"}))),
        });
        this.documents_watching = true;
        for machine in ["cloud", "plain"] {
            this.documents.entry(machine.into()).or_default().connection(true, Some(1), None);
        }
    });
    let round = |cx: &mut gpui::VisualTestContext| {
        view.update_in(cx, |this, window, cx| {
            this.flush_documents(true, window, cx);
            this.tell_problems(window, cx);
        });
        cx.run_until_parked();
    };
    for _ in 0..3 { round(cx); }
    assert!(view.update(cx, |this, _| this.model.space("cloud/s1").is_some() && this.model.space("plain/s1").is_some()), "both layouts are shown");
    assert_eq!(told_about(&view, "cloud", cx), 1, "its Files pane is not shown here and nobody says it");
    // A change from here, and looks after it, say nothing new.
    view.update(cx, |this, _| this.model.space_mut("cloud/s1").unwrap().name = "Renamed".into());
    for _ in 0..4 { round(cx); }
    assert_eq!((told_about(&view, "cloud", cx), told_about(&view, "plain", cx)), (1, 0));
}

#[test]
fn a_saved_view_keeps_what_a_newer_version_wrote() {
    in_own_process("told_newer_view");
}

#[gpui::test]
fn told_newer_view(cx: &mut gpui::TestAppContext) {
    use crate::mirror_sync::Outcome;
    use serde_json::{Value, json};
    if !running_alone("told_newer_view") { return; }
    let file = crate::mods::app_dir().join("view.json");
    std::fs::create_dir_all(crate::mods::app_dir()).unwrap();
    let before = json!({
        "active": "sp1", "spaces": {"sp1": "tb1"}, "recent": [], "attention": {}, "future": {"a": [1, null]},
        "tabs": {"tb1": {"focused": "p1", "before": [], "zoomed": null, "settled": null, "future": "tab"}}
    }).to_string();
    std::fs::write(&file, &before).unwrap();
    let (view, cx) = open_window(cx, "unused", "", json!({"id": "root", "type": "block", "content": {"agent": "focused"}}));
    cx.run_until_parked();
    let doc = json!({"spaces": [{"id": "sp1", "name": "Work", "folder": "/w", "tabs": [{"id": "tb1", "name": "", "root": {"id": "p1", "type": "block", "content": {"terminal": "t1"}}}]}]});
    view.update_in(cx, |this, window, cx| {
        this.documents.entry(String::new()).or_default().connection(true, None, None);
        this.documents_updated(None, vec![(String::new(), Outcome::Read(serde_json::from_value(doc).unwrap(), 1))], window, cx);
        this.save_view();
    });
    let after = std::fs::read_to_string(&file).unwrap();
    assert_ne!(after, before, "it was written again");
    let after: Value = serde_json::from_str(&after).unwrap();
    assert_eq!((&after["active"], &after["tabs"]["tb1"]["focused"]), (&json!("sp1"), &json!("p1")), "{after}");
    assert_eq!(after["future"], json!({"a": [1, null]}), "{after}");
    assert_eq!(after["tabs"]["tb1"]["future"], "tab", "{after}");
}

#[test]
fn a_core_that_does_not_answer_is_told_with_a_restart_until_it_answers() {
    in_own_process("told_silent_core");
}

#[gpui::test]
fn told_silent_core(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("told_silent_core") { return; }
    let (view, cx, _team) = open_team(cx, 1800.0, 900.0);
    view.update_in(cx, |this, window, cx| {
        let count = |this: &super::AppWindow| this.overlays.iter().filter(|o| o.id == super::CORE_SILENT).count();
        for missed in 1..=2 { this.core_silent(missed, window, cx); }
        assert_eq!(count(this), 0, "a slow answer is no silence");
        for missed in 3..=5 { this.core_silent(missed, window, cx); }
        assert_eq!(count(this), 1);
        let slot = this.overlays.iter().find(|o| o.id == super::CORE_SILENT).unwrap().slot.clone();
        let props = this.copies[&slot].inst.props.clone();
        assert_eq!(props["title"], "h0x-core doesn't answer");
        assert_eq!(props["actions"], json!([{"label": "Restart h0x-core", "name": "app.restart_core"}]));
        // Closed by the person: it stays away for a while.
        this.close_overlay(super::CORE_SILENT, window, cx);
        for missed in 6..=14 { this.core_silent(missed, window, cx); }
        assert_eq!(count(this), 0);
        this.core_silent(15, window, cx);
        assert_eq!(count(this), 1);
        this.core_silent(0, window, cx);
        assert_eq!(count(this), 0, "it answers again");
    });
}

#[test]
fn an_agent_in_a_split_keeps_a_shell_around_it_like_one_in_a_tab() {
    in_own_process("told_split_shell");
}

#[gpui::test]
fn told_split_shell(cx: &mut gpui::TestAppContext) {
    use serde_json::json;
    if !running_alone("told_split_shell") { return; }
    let (view, cx, team) = open_team(cx, 1800.0, 900.0);
    let argv = |name: &str, args: serde_json::Value, cx: &mut gpui::VisualTestContext| {
        team_reset(&view, &team, cx);
        let reply = team_run(&view, name, args, cx);
        assert!(reply["error"].is_null(), "{name}: {reply}");
        let runs = team.lock().unwrap().runs.clone();
        assert_eq!(runs.len(), 1, "{name}");
        runs[0]["argv"].clone()
    };
    // Claude gets a new session id each time: only the shell is compared.
    let (tab, split) = (argv("tab.new", json!({"argv": ["claude"]}), cx), argv("pane.split", json!({"pane": "p1", "direction": "right", "argv": ["claude"]}), cx));
    assert!(tab[0] != "claude" && tab[0] == split[0] && tab.as_array().unwrap().len() == split.as_array().unwrap().len(), "{tab} {split}");
    for agent in [json!(["claude", "--resume", "a1"]), json!(["codex"])] {
        let tab = argv("tab.new", json!({"argv": agent}), cx);
        assert_ne!(tab, agent, "the shell stays when the agent ends");
        for direction in ["right", "down"] {
            assert_eq!(argv("pane.split", json!({"pane": "p1", "direction": direction, "argv": agent}), cx), tab, "{direction} {agent}");
        }
    }
    for program in [json!(["htop"]), json!(["bash"])] {
        assert_eq!(argv("pane.split", json!({"pane": "p1", "direction": "right", "argv": program}), cx), program);
    }
}
