//! One agent conversation runs in one terminal: what Sessions and Workspaces do when it is open already, asleep,
//! ended or on another computer. Also the lists that are read again when their folder changes, and many tabs.
use super::render_tests::{
    Calls, Empty, SessionsHost, Staged, advance, block, core_error, core_ok, describe_sessions, describe_ws, fixture, git_ok, layout_values, module, notes, props, run_names, runs,
    session_list, session_target, sessions_host, sessions_module, sessions_values, stored_items, toasts, updates, with_cloud, write_probe, ws_item, ws_on, ws_store,
};
use gpui::TestAppContext;
use gpui_shell::{Capabilities, HostModule, HostValue, ShellRuntime, plugin::DescriptionSession, policy::Policy};
use serde_json::{Value, json};
use std::{cell::{Cell, RefCell}, collections::BTreeMap, rc::Rc};

const FOLDER: &str = "/fixture/project";

/// A Claude terminal with conversation `session`; `rest` says what is in front of it now.
fn claude(address: &str, session: &str, rest: Value) -> Value {
    let mut record = json!({"address":address, "argv":["claude"], "labels":{"h0x.agent":"claude", "h0x.session":session}, "state":"live", "program":{"key":"shell", "agent":false, "shell":true}});
    record.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
    record
}

fn front(argv: &[&str]) -> Value {
    json!({"foreground":{"name":argv[0], "argv":argv}})
}

/// Space s1 on `machine` with tab tb1, holding pane `p<n>` for each `t<n>` in `terminals`; one that sleeps, runs in
/// another tab (`t8`) or on another computer has no pane there.
fn space_values(machine: Value, terminals: &[Value]) -> BTreeMap<String, Value> {
    let mut values = sessions_values(machine.clone(), FOLDER, "linux");
    values.insert("spaces".into(), json!([{"id":"s1","index":1,"name":"Here","named":true,"folder":FOLDER,"machine":machine,"branch":null,"active":true,"status":null,"tabs":[{"id":"tb1"}]}]));
    let panes: Vec<Value> = terminals.iter().filter_map(|t| t["address"].as_str()).filter(|a| ["t1", "t2"].contains(a)).map(|a| json!({"pane":a.replace('t', "p"), "terminal":a, "tab":"tb1", "cwd":FOLDER})).collect();
    values.insert("panes".into(), json!(panes));
    values.insert("terminals".into(), json!(terminals));
    values
}

fn resume_reply() -> Value {
    core_ok(json!({"argv":["claude", "--resume", "a1"]}))
}

fn asked(host: &Rc<RefCell<SessionsHost>>) -> Vec<String> {
    host.borrow().cores.iter().filter(|a| a.get(1).is_some_and(|v| v == "resume")).filter_map(|a| a.last().cloned()).collect()
}

#[gpui::test]
fn sessions_resume_shows_an_open_conversation_and_starts_only_one_that_is_not(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let focus = |t: &str| Some(json!(["agent.focus", {"terminal":t}]));
    let asleep = json!({"asleep":true});
    let vim = front(&["vim", "notes.md"]);
    let cases: Vec<(&str, Option<&str>, Value, Option<Value>)> = vec![
        ("runs in a pane", None, claude("t1", "claude:a1", front(&["claude"])), Some(json!(["pane.focus", {"pane":"p1"}]))),
        ("runs without a pane", None, claude("t8", "claude:a1", front(&["claude"])), focus("t8")),
        ("another program is in front", None, claude("t8", "claude:a1", vim), focus("t8")),
        ("nobody can read what is in front", None, claude("t8", "claude:a1", json!({"foreground":null})), focus("t8")),
        ("only a name is known", None, claude("t8", "claude:a1", json!({"foreground":{"name":"bash", "argv":[]}})), focus("t8")),
        ("runs on that computer", Some("cloud"), claude("cloud/t8", "claude:a1", front(&["claude"])), focus("cloud/t8")),
        ("ended, its shell waits", None, claude("t1", "claude:a1", front(&["-zsh"])), None),
        ("ended, PowerShell waits after its command", None, claude("t1", "claude:a1", front(&["pwsh.exe", "-NoLogo", "-NoExit", "-Command", "claude"])), None),
        ("the terminal ended", None, claude("t1", "claude:a1", json!({"state":"exited"})), None),
        ("another conversation", None, claude("t1", "claude:a10", front(&["claude"])), None),
        ("another agent's", None, claude("t1", "codex:a1", front(&["codex"])), None),
        ("the same one on another computer", None, claude("cloud/t8", "claude:a1", front(&["claude"])), None),
        ("asleep on another computer", None, claude("cloud/t8", "claude:a1", asleep.clone()), None),
        ("the same one here", Some("cloud"), claude("t1", "claude:a1", front(&["claude"])), None),
        ("on a third computer", Some("cloud"), claude("cloud2/t1", "claude:a1", front(&["claude"])), None),
    ];
    for (label, on, terminal, shown) in cases {
        for command in ["resume", "resume-tab"] {
            let host = sessions_host(&[("list", core_ok(json!({"sessions":[]}))), ("resume", resume_reply())], &[]);
            let setup = format!("{} this.command('{command}', cx);", session_target(on, FOLDER, "claude", "a1", "/p/a1.jsonl"));
            describe_sessions(cx, &staged, "mods/sessions", space_values(json!(on), &[terminal.clone()]), &host, &setup);
            match &shown {
                Some(run) => {
                    assert_eq!(&runs(&host), std::slice::from_ref(run), "{label}, {command}");
                    assert!(asked(&host).is_empty(), "{label}, {command}");
                }
                None => {
                    assert_eq!(asked(&host), ["a1"], "{label}, {command}");
                    assert_eq!(run_names(&host), [if command == "resume" { "terminal.open" } else { "tab.new" }], "{label}");
                }
            }
        }
    }
    // Asleep and without a pane, it gets one, where the person asked for it.
    for (on, address) in [(None, "t8"), (Some("cloud"), "cloud/t8")] {
        for (command, place) in [("resume", "right"), ("resume-tab", "tab")] {
            let host = sessions_host(&[("list", core_ok(json!({"sessions":[]}))), ("resume", resume_reply())], &[]);
            let setup = format!("{} this.command('{command}', cx);", session_target(on, FOLDER, "claude", "a1", "/p/a1.jsonl"));
            describe_sessions(cx, &staged, "mods/sessions", space_values(json!(on), &[claude(address, "claude:a1", asleep.clone())]), &host, &setup);
            assert_eq!(runs(&host), [json!(["terminal.keep", {"terminal":address, "place":place}])], "{address} {command}");
            assert!(asked(&host).is_empty(), "{address} {command}");
        }
    }
}

#[gpui::test]
fn sessions_resume_all_is_offered_only_for_a_pane_known_to_wait_at_a_shell(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, rest, offered) in [
        ("a shell", front(&["-zsh"]), true),
        ("PowerShell after its command", front(&["pwsh", "-NoExit", "-Command", "claude"]), true),
        ("the terminal ended", json!({"state":"exited", "foreground":null}), true),
        ("a script in a shell", front(&["bash", "deploy.sh"]), false),
        ("an editor", front(&["vim"]), false),
        ("unreadable", json!({"foreground":null}), false),
        ("a name alone", json!({"foreground":{"name":"zsh", "argv":[]}}), false),
        ("a name and no list", json!({"foreground":{"name":"zsh", "argv":null}}), false),
        // An older core says only what the terminal was started with: that command may still run.
        ("started with a command", json!({"argv":["pwsh", "-NoExit", "-Command", "claude"]}), false),
        ("asleep", json!({"asleep":true}), false),
    ] {
        let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
        let tree = describe_sessions(cx, &staged, "mods/sessions", space_values(Value::Null, &[claude("t1", "claude:a1", rest)]), &host, "");
        assert_eq!(tree.contains("Resume all agents"), offered, "{label}");
    }
}

#[gpui::test]
fn sessions_resume_all_stops_and_keeps_the_panes_when_a_new_one_never_appears(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let values = space_values(Value::Null, &[claude("t1", "claude:a1", front(&["zsh"])), claude("t2", "claude:a2", front(&["zsh"]))]);
    let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
    host.borrow_mut().stuck = true;
    let tree = describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
    assert_eq!(runs(&host), [json!(["pane.split", {"direction":"right", "pane":"p1", "argv":["claude", "--resume", "a1"]}])], "nothing closes, and the next one is not tried");
    let said = notes(&host);
    assert_eq!((said.len(), said[0]["title"].clone(), said[0]["level"].clone()), (1, json!("Couldn't resume all agents"), json!("error")), "{said:?}");
    assert!(tree.contains("Resume all agents"), "it can be tried again");
}

#[gpui::test]
fn sessions_resume_all_keeps_a_pane_where_a_program_started_meanwhile(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let cases: [(&str, fn(&mut SessionsHost), bool); 4] = [
        ("still at its shell", |_| {}, true),
        ("an editor opened", |h| h.live.get_mut("terminals").unwrap()[0]["foreground"] = json!({"argv":["vim"]}), false),
        ("what runs cannot be read", |h| h.live.get_mut("terminals").unwrap()[0]["foreground"] = Value::Null, false),
        ("it ended", |h| h.live.get_mut("terminals").unwrap()[0]["state"] = json!("exited"), true),
    ];
    for (label, change, closes) in cases {
        let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
        host.borrow_mut().meanwhile = Some(change);
        describe_sessions(cx, &staged, "mods/sessions", space_values(Value::Null, &[claude("t1", "claude:a1", front(&["zsh"]))]), &host, "this.resumeAll(cx);");
        assert_eq!(run_names(&host), if closes { vec!["pane.split", "pane.close"] } else { vec!["pane.split"] }, "{label}");
    }
}

#[gpui::test]
fn sessions_resume_all_starts_an_agent_afresh_when_its_conversation_is_open_elsewhere(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, other) in [("running", front(&["claude"])), ("asleep", json!({"asleep":true})), ("unreadable", json!({"foreground":null}))] {
        let values = space_values(Value::Null, &[claude("t1", "claude:a1", front(&["zsh"])), claude("t8", "claude:a1", other)]);
        let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
        describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
        assert!(asked(&host).is_empty(), "{label}: t8 has it");
        assert_eq!(runs(&host)[0], json!(["pane.split", {"direction":"right", "pane":"p1", "argv":["claude"]}]), "{label}");
        let said = notes(&host);
        assert_eq!((said.len(), said[0]["title"].clone(), said[0]["level"].clone()), (1, json!("Not every conversation came back"), json!("warning")), "{label}: {said:?}");
        assert!(said[0]["body"].as_str().unwrap().contains("claude"), "{label}: {said:?}");
    }
    // Two panes with one conversation: the first gets it.
    let values = space_values(Value::Null, &[claude("t1", "claude:a1", front(&["zsh"])), claude("t2", "claude:a1", front(&["zsh"]))]);
    let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
    describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
    assert_eq!(asked(&host), ["a1"]);
    assert_eq!(toasts(&host), [json!("Not every conversation came back")]);
}

#[gpui::test]
fn sessions_resume_all_brings_back_a_conversation_whose_number_is_open_on_another_computer(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, other) in [("running", front(&["claude"])), ("asleep", json!({"asleep":true}))] {
        let values = space_values(Value::Null, &[claude("t1", "claude:a1", front(&["zsh"])), claude("cloud/t8", "claude:a1", other)]);
        let host = sessions_host(&[("list", session_list()), ("resume", resume_reply())], &[]);
        describe_sessions(cx, &staged, "mods/sessions", values, &host, "this.resumeAll(cx);");
        assert_eq!(asked(&host), ["a1"], "{label}: cloud's claude:a1 is another conversation");
        assert!(toasts(&host).is_empty(), "{label}: {:?}", toasts(&host));
    }
}

/// One saved Claude pane with conversation `session`, in a folder no open space has, on `machine`.
fn saved_agent(machine: Value, session: Value) -> Value {
    ws_on("w1", "Work", machine, "Saved", "/fixture/other", json!([{"name":"", "root":{"agent":"claude", "session":session, "argv":["claude"], "cwd":"/fixture/other", "terminal":"t70"}}]))
}

fn restore(cx: &mut TestAppContext, item: &Value, terminal: Option<Value>, resume: Value) -> Rc<RefCell<SessionsHost>> {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = layout_values(Value::Null, FOLDER, "linux", FOLDER);
    with_cloud(&mut values);
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().extend(terminal);
    let host = sessions_host(&[("list", session_list()), ("resume", resume)], &[("workspaces", ws_store(std::slice::from_ref(item)))]);
    describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
    host
}

#[gpui::test]
fn workspaces_restore_names_the_agents_that_came_back_without_their_conversation(cx: &mut TestAppContext) {
    const LOST: &str = "Started without their earlier conversation: claude";
    let a1 = saved_agent(Value::Null, json!("a1"));
    for (label, item, held, reply, lost) in [
        ("resumed", &a1, None, resume_reply(), false),
        ("gone", &a1, None, core_error("not_found"), true),
        ("no command came back", &a1, None, core_ok(json!({"argv":[]})), true),
        ("open elsewhere", &a1, Some(claude("t8", "claude:a1", front(&["claude"]))), resume_reply(), true),
        ("never had one", &saved_agent(Value::Null, Value::Null), None, resume_reply(), false),
    ] {
        let host = restore(cx, item, held, reply);
        let said = notes(&host);
        assert_eq!((said.len(), said[0]["title"].clone()), (1, json!("Restored “Work”")), "{label}: {said:?}");
        assert_eq!(said[0]["body"].as_str().unwrap().contains(LOST), lost, "{label}: {said:?}");
        assert_eq!(said[0]["level"], if lost { "warning" } else { "success" }, "{label}");
    }
}

#[gpui::test]
fn workspaces_restore_resumes_a_conversation_whose_number_is_open_on_another_computer(cx: &mut TestAppContext) {
    for (label, machine, holder) in [("here", Value::Null, "cloud/t8"), ("on cloud", json!("cloud"), "t8")] {
        for rest in [front(&["claude"]), json!({"asleep":true})] {
            let host = restore(cx, &saved_agent(machine.clone(), json!("a1")), Some(claude(holder, "claude:a1", rest)), resume_reply());
            assert_eq!(asked(&host), ["a1"], "saved {label}, open as {holder}: two conversations");
        }
    }
}

#[gpui::test]
fn workspaces_save_gives_a_pane_its_conversation_whatever_another_computer_has_open(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let mut values = layout_values(Value::Null, FOLDER, "linux", FOLDER);
    values.get_mut("terminals").unwrap().as_array_mut().unwrap().push(claude("cloud/t8", "claude:a2", front(&["claude"])));
    let host = sessions_host(&[("list", session_list())], &[]);
    describe_ws(cx, &staged, values, &host, "this.save('Work', cx);");
    let root = stored_items(&host)[0]["spaces"][0]["tabs"][0]["root"].clone();
    assert_eq!((root["children"][0]["session"].clone(), root["children"][1]["children"][0]["session"].clone()), (json!("a2"), json!("a1")), "{root}");
}

#[gpui::test]
fn workspaces_save_works_while_a_terminal_is_not_listed_or_says_nothing_about_itself(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (label, record) in [("not listed", None), ("no labels", Some(json!({"address":"t4", "argv":["bash"], "state":"live"}))), ("null labels", Some(json!({"address":"t4", "argv":["bash"], "labels":null, "state":"live"})))] {
        let mut values = layout_values(Value::Null, FOLDER, "linux", FOLDER);
        let terminals = values.get_mut("terminals").unwrap().as_array_mut().unwrap();
        terminals.truncate(3);
        terminals.extend(record);
        let host = sessions_host(&[("list", session_list())], &[]);
        describe_ws(cx, &staged, values, &host, "this.save('Work', cx);");
        assert_eq!(toasts(&host), [json!("Saved “Work”")], "{label}: {:?}", notes(&host));
        assert_eq!(stored_items(&host).len(), 1, "{label}");
    }
}

/// `entry` with a host made by the test.
fn load(cx: &mut TestAppContext, staged: &Staged, entry: &str, host: HostModule) -> (gpui::WindowHandle<Empty>, DescriptionSession) {
    let capabilities = Capabilities::new().storage(true).read_roots([staged.0.clone()]);
    let policy = Policy::new().with_storage_path(staged.0.join("store.json")).with_capabilities(capabilities).with_host_module(host).unwrap();
    let runtime = ShellRuntime::new_isolated().unwrap();
    let root = staged.wrapper(entry, "");
    let window = cx.add_window(|_, _| Empty);
    let session = window.update(cx, |_, window, cx| DescriptionSession::load(runtime, root, policy, window, cx)).unwrap().unwrap();
    cx.run_until_parked();
    (window, session)
}

#[gpui::test]
fn changes_reads_its_list_again_when_a_file_changed_while_it_was_reading(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for changes in [0, 1, 3] {
        let (statuses, waits) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        // The first file's diff is slow: the list is still being read until this opens.
        let (open, slow) = async_channel::bounded::<()>(1);
        let read = statuses.clone();
        let mut values = sessions_values(Value::Null, FOLDER, "linux");
        values.insert("layout".into(), super::render_tests::panel_layout(false, "changes"));
        let host = sessions_module(values, sessions_host(&[], &[]))
            .async_function("exec", move |a| {
                let args: Vec<String> = a.get(1).map(super::from_host).and_then(|v| serde_json::from_value(v).ok()).unwrap();
                let (is, slow) = (|word: &str| args.iter().any(|w| w == word), slow.clone());
                let mut diff = false;
                let out = if is("--show-toplevel") {
                    format!("{FOLDER}\n")
                } else if is("status") {
                    read.set(read.get() + 1);
                    if read.get() == 1 { " M a.txt\0".into() } else { " M a.txt\0 M late.txt\0".to_owned() }
                } else if is("HEAD") && is("rev-parse") {
                    "abc\n".into()
                } else if is("remote") || is("MERGE_HEAD") {
                    String::new()
                } else if is("symbolic-ref") {
                    "main\n".into()
                } else if is("--numstat") {
                    "1\t0\ta.txt\0".into()
                } else {
                    diff = true;
                    "@@ -0,0 +1 @@\n+one\n".into()
                };
                Ok(async move {
                    if diff {
                        let _ = slow.recv().await;
                    }
                    Ok(super::to_host(&git_ok(&out)))
                })
            })
            .async_function("watchFolder", move |_| {
                waits.set(waits.get() + 1);
                let come = waits.get() <= changes;
                Ok(async move {
                    if !come {
                        std::future::pending::<()>().await;
                    }
                    Ok(HostValue::Array(vec![]))
                })
            });
        let (window, mut session) = load(cx, &staged, "mods/changes", host);
        assert_eq!(statuses.get(), 1, "{changes} changes: one list at a time");
        open.close();
        advance(cx, 200);
        assert_eq!(statuses.get(), if changes == 0 { 1 } else { 2 }, "{changes} changes during one read ask for one more");
        let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
        assert_eq!(tree.contains("late.txt"), changes > 0, "{tree}");
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn worktree_removal_never_forces_changes_it_did_not_show_first(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/worktree", "export default class Probe extends Real { init(props, cx) { super.init(props, cx); for (const at of [500, 1000]) cx.timer.after(at, (cx) => this.go(cx)); } }");
    let listing = |dirty: bool| core_ok(json!({"default_branch":"main", "worktrees":[
        {"path":"/r", "branch":"main", "main":true, "dirty":false, "ahead":0, "behind":0, "integrated":null, "at":0},
        {"path":FOLDER, "branch":"topic", "main":false, "dirty":dirty, "ahead":0, "behind":0, "integrated":null, "at":0}
    ]}));
    let unpushed = json!({"code":1, "stdout":"", "stderr":json!({"error":{"kind":"unpushed", "message":"submodules with unpushed commits: libs/a"}}).to_string()});
    // The checkout became dirty after the dialog opened: the fresh look says so before a force.
    let mut asked = props();
    asked["action"] = json!("remove");
    asked["branch"] = json!("topic");
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies.extend([
        (format!("worktree list --json -- {FOLDER}"), listing(false)),
        ("worktree list --json -- /r".to_owned(), listing(true)),
        (format!("worktree remove --json -- {FOLDER}"), unpushed),
        (format!("worktree remove --json --force -- {FOLDER}"), core_ok(json!({}))),
    ]);
    let (window, mut session) = load(cx, &staged, "probe", module(fixture(true, asked, updates("current", "current")), calls.clone()));
    let mut tree = |cx: &mut TestAppContext| window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
    assert!(tree(cx).contains("Submodule libs/a has commits that aren't pushed anywhere. Enter again removes it anyway."));
    advance(cx, 700);
    let forced = |calls: &Rc<RefCell<Calls>>| calls.borrow().cores.iter().filter(|a| a.contains(&"--force".to_owned())).count();
    let shown = tree(cx);
    assert!(shown.contains("It changed since this opened. Enter again removes it anyway."), "{shown}");
    assert!(shown.contains("It has uncommitted changes: they will be lost.") && shown.contains("libs/a"), "both are named: {shown}");
    assert_eq!(forced(&calls), 0);
    assert!(calls.borrow().effects.iter().all(|(name, _)| name != "run"), "its space stays");
    advance(cx, 500);
    assert_eq!(forced(&calls), 1, "{:?}", calls.borrow().cores);
    assert!(calls.borrow().effects.iter().any(|(name, a)| name == "run" && a[0] == "space.close"), "{:?}", calls.borrow().effects);
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn two_hundred_tabs_look_the_panes_up_once_per_render(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/tabs", "export default class Probe extends Real { render(cx) { setShared('probe.render', 1); return super.render(cx); } }");
    for count in [0, 1, 200] {
        let mut values = fixture(true, props(), updates("current", "current"));
        let tab = |i: usize| json!({"id":format!("x{i}"), "index":i, "name":"", "active":i == count, "status":null, "panes":2, "zoomed":false, "settled":false, "settled_at":null, "changed_at":null, "working_since":null});
        values.get_mut("spaces").unwrap()[0]["tabs"] = (1..=count).map(tab).collect();
        // A shell first, then the tab's agent: the tab is called after the agent.
        let panes: Value = (1..=count).flat_map(|i| {
            let program = |name: String, agent: bool| json!({"key":"k", "name":name, "agent":agent, "shell":!agent, "icon":null, "tint":false});
            [json!({"pane":format!("s{i}"), "terminal":format!("ts{i}"), "tab":format!("x{i}"), "title":"", "program":program(format!("Shell {i}."), false)}),
             json!({"pane":format!("a{i}"), "terminal":format!("ta{i}"), "tab":format!("x{i}"), "title":"", "program":program(format!("Agent {i}."), true)})]
        }).collect();
        let looks = Rc::new(Cell::new(0));
        let (seen, started) = (looks.clone(), looks.clone());
        let host = module(values, Rc::new(RefCell::new(Calls::default())))
            .function("panes", move |_| {
                seen.set(seen.get() + 1);
                Ok(super::to_host(&panes))
            })
            // A render marks its start, so one retried on a slow computer isn't counted twice.
            .function("setShared", move |a| {
                if a.string(0)? == "probe.render" {
                    started.set(0);
                }
                Ok(HostValue::Null)
            });
        let (window, mut session) = load(cx, &staged, "probe", host);
        // CI's unoptimised build comes near the sandbox's 50 ms here: a render stopped by it is tried again.
        let mut drawn = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap();
        for _ in 0..10 {
            if !drawn.as_ref().is_err_and(|e| format!("{e:#}").starts_with("interrupted")) {
                break;
            }
            drawn = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap();
        }
        let tree = drawn.unwrap();
        assert_eq!(looks.get(), 1, "{count} tabs");
        for i in 1..=count {
            assert!(tree.contains(&format!("Str(\"tab-x{i}\")")) && tree.contains(&format!("\"Agent {i}.\"")), "tab {i} of {count}");
        }
        assert!(!tree.contains("Shell 1."), "{count} tabs");
        window.update(cx, |_, window, _| window.remove_window()).unwrap();
    }
}

#[gpui::test]
fn workspaces_close_a_restarted_agents_old_pane_when_powershell_is_back_at_its_prompt(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (argv, closes) in [
        (vec!["pwsh.exe", "-NoLogo", "-NoExit", "-Command", "claude"], true),
        (vec!["powershell", "-noexit", "-File", "x.ps1"], true),
        (vec!["pwsh.exe", "-NoLogo", "-Command", "claude"], false),
        // A word that only looks like it, and a program that is no shell.
        (vec!["pwsh.exe", "-NoExitCode"], false),
        (vec!["node", "-NoExit"], false),
    ] {
        let mut old = claude("t1", "claude:a1", front(&argv));
        // The core puts a shell in the place of an agent it lost, with its labels.
        (old["argv"], old["labels"]) = (json!(["pwsh.exe"]), json!({"h0x.agent":"claude"}));
        let mut values = space_values(Value::Null, &[old]);
        values.insert("trees".into(), json!([{"id":"s1", "tabs":[{"id":"tb1", "name":"", "root":block("p1", "t1")}]}]));
        let item = ws_item("w1", "Work", FOLDER, json!([{"name":"", "root":{"agent":"claude", "session":null, "argv":["claude"], "cwd":FOLDER, "terminal":"t1"}}]));
        let host = sessions_host(&[], &[("workspaces", ws_store(std::slice::from_ref(&item)))]);
        describe_ws(cx, &staged, values, &host, &format!("this.open({item}, cx);"));
        assert_eq!(run_names(&host).contains(&"pane.close".to_owned()), closes, "{argv:?}: {:?}", runs(&host));
    }
}

/// The Remove dialog of a clean worktree on Windows (on computer `on`, else this one), confirmed twice; `agent` works
/// in its space. `old`: a core without `remove --check`. Each step: what is shown, how many spaces were closed and how many removals were asked until then.
fn remove_on_windows(cx: &mut TestAppContext, on: Option<&str>, agent: bool, old: bool, removed: &Value) -> Vec<(String, usize, usize)> {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    write_probe(&staged, "mods/worktree", "export default class Probe extends Real { init(props, cx) { super.init(props, cx); for (const at of [500, 1000]) cx.timer.after(at, (cx) => this.go(cx)); } }");
    let (folder, top, main) = (r"C:\work\my topic", "C:/work/my topic", "C:/work/app");
    let mut asked = props();
    asked["action"] = json!("remove");
    let mut values = fixture(true, asked, updates("current", "current"));
    values.get_mut("window").unwrap()["platform"] = json!(if on.is_some() { "linux" } else { "windows" });
    let space = &mut values.get_mut("spaces").unwrap()[0];
    (space["folder"], space["machine"]) = (json!(folder), json!(on));
    let program = if agent { json!({"key":"claude", "name":"Claude", "agent":true, "shell":false, "icon":null, "tint":false}) } else { json!({"key":"shell", "name":"pwsh", "agent":false, "shell":true, "icon":null, "tint":false}) };
    for (list, key, id) in [("agents", "address", "t1"), ("panes", "pane", "p1"), ("terminals", "address", "t1")] {
        for x in values.get_mut(list).unwrap().as_array_mut().unwrap().iter_mut().filter(|x| x[key] == id) {
            (x["cwd"], x["program"], x["app"]) = (json!(folder), program.clone(), program["key"].clone());
            x["argv"] = json!([program["key"]]);
            if !agent { x["status"] = Value::Null; }
        }
    }
    if !agent { values.get_mut("agents").unwrap().as_array_mut().unwrap().retain(|x| x["address"] != "t1"); }
    let listing = core_ok(json!({"default_branch":"main", "worktrees":[
        {"path":main, "branch":"main", "main":true, "dirty":false, "ahead":0, "behind":0, "integrated":null, "at":0},
        {"path":top, "branch":"my topic", "main":false, "dirty":false, "ahead":0, "behind":0, "integrated":null, "at":0}
    ]}));
    let at = on.map(|m| format!(" --on {m}")).unwrap_or_default();
    let calls = Rc::new(RefCell::new(Calls::default()));
    calls.borrow_mut().replies.extend([
        (format!("worktree list --json{at} --"), listing),
        (format!("worktree remove --json{at} -- {top}"), removed.clone()),
        (format!("worktree remove --json{at} --force -- {top}"), core_ok(json!({}))),
    ]);
    let usage = json!({"code":2, "stdout":"", "stderr":json!({"error":{"kind":"usage", "message":"unexpected argument '--check'"}}).to_string()});
    for (flags, reply) in [("--check", removed.clone()), ("--check --force", core_ok(json!({})))] {
        calls.borrow_mut().replies.insert(format!("worktree remove --json{at} {flags} -- {top}"), if old { usage.clone() } else { reply });
    }
    let (window, mut session) = load(cx, &staged, "probe", module(values, calls.clone()));
    let mut steps = Vec::new();
    for ms in [0, 700, 500] {
        advance(cx, ms);
        let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
        let c = calls.borrow();
        let closed = c.effects.iter().filter(|(name, a)| name == "run" && a[0] == "space.close").count();
        let removals = c.cores.iter().filter(|a| a.get(1).is_some_and(|verb| verb == "remove") && !a.contains(&"--check".to_owned())).count();
        steps.push((tree, closed, removals));
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
    steps
}

#[gpui::test]
fn worktree_removal_on_windows_keeps_the_space_while_the_core_refuses(cx: &mut TestAppContext) {
    let unpushed = json!({"code":1, "stdout":"", "stderr":json!({"error":{"kind":"unpushed", "message":"submodules with unpushed commits: libs/a"}}).to_string()});
    for on in [None, Some("box")] {
        let steps = remove_on_windows(cx, on, false, false, &unpushed);
        assert!(steps[1].0.contains("libs/a"), "{on:?}: {}", steps[1].0);
        assert_eq!(steps[1].1, 0, "{on:?}: nothing was removed, yet its terminals are gone");
        assert_eq!(steps[2].1, 1, "{on:?}: removed after the second Enter");
    }
}

#[gpui::test]
fn worktree_removal_on_windows_names_an_agent_that_works_there_before_its_space_closes(cx: &mut TestAppContext) {
    for on in [None, Some("box")] {
        let steps = remove_on_windows(cx, on, true, false, &core_ok(json!({})));
        let closing = steps.iter().position(|s| s.1 > 0).unwrap_or_else(|| panic!("{on:?}: two Enters remove it: {}", steps[2].0));
        assert!(closing > 0 && steps[..closing].iter().any(|s| s.0.contains("Claude")), "{on:?}: {}", steps[0].0);
        assert_eq!((steps[2].1, steps[2].2), (1, 1), "{on:?}");
    }
}

#[gpui::test]
fn worktree_removal_on_windows_takes_one_enter_when_nobody_works_there(cx: &mut TestAppContext) {
    for on in [None, Some("box")] {
        let steps = remove_on_windows(cx, on, false, false, &core_ok(json!({})));
        assert_eq!((steps[0].1, steps[1].1, steps[1].2), (0, 1, 1), "{on:?}: {}", steps[1].0);
    }
}

#[gpui::test]
fn worktree_removal_on_windows_with_a_core_that_cannot_check_closes_then_removes(cx: &mut TestAppContext) {
    for on in [None, Some("box")] {
        let steps = remove_on_windows(cx, on, false, true, &core_ok(json!({})));
        assert_eq!((steps[0].1, steps[1].1, steps[1].2), (0, 1, 1), "{on:?}: {}", steps[1].0);
    }
}

#[gpui::test]
fn changes_keeps_its_list_and_says_that_it_may_be_old_when_git_fails_later(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    let broken = Rc::new(Cell::new(false));
    let (fails, waits) = (broken.clone(), Rc::new(Cell::new(0)));
    let (changed, change) = async_channel::unbounded::<()>();
    // Shown: a hidden panel waits with its reading.
    let mut values = sessions_values(Value::Null, FOLDER, "linux");
    values.insert("layout".into(), super::render_tests::panel_layout(false, "changes"));
    let host = sessions_module(values, sessions_host(&[], &[]))
        .async_function("exec", move |a| {
            let args: Vec<String> = a.get(1).map(super::from_host).and_then(|v| serde_json::from_value(v).ok()).unwrap();
            let is = |word: &str| args.iter().any(|w| w == word);
            let reply = if is("status") && fails.get() {
                json!({"code":128, "stdout":"", "stderr":"fatal: the index is damaged"})
            } else if is("--show-toplevel") {
                git_ok(&format!("{FOLDER}\n"))
            } else if is("status") {
                git_ok(" M a.txt\0")
            } else if is("HEAD") && is("rev-parse") {
                git_ok("abc\n")
            } else if is("--numstat") {
                git_ok("1\t0\ta.txt\0")
            } else {
                git_ok("@@ -0,0 +1 @@\n+one\n")
            };
            Ok(std::future::ready(Ok(super::to_host(&reply))))
        })
        .async_function("watchFolder", move |_| {
            waits.set(waits.get() + 1);
            let change = change.clone();
            Ok(async move {
                let _ = change.recv().await;
                Ok(HostValue::Array(vec![]))
            })
        });
    let (window, mut session) = load(cx, &staged, "mods/changes", host);
    for (fail, shown) in [(false, false), (true, true), (false, false)] {
        broken.set(fail);
        changed.try_send(()).unwrap();
        advance(cx, 200);
        let tree = window.update(cx, |_, window, cx| session.describe(window, cx)).unwrap().unwrap();
        assert!(tree.contains("change-a.txt"), "{tree}");
        assert_eq!(tree.contains("This list may be old: ") && tree.contains("the index is damaged"), shown, "{tree}");
        assert_eq!(tree.contains("may be old"), shown, "{tree}");
    }
    window.update(cx, |_, window, _| window.remove_window()).unwrap();
}

#[gpui::test]
fn workspaces_save_says_when_the_conversations_could_not_be_looked_up(cx: &mut TestAppContext) {
    cx.update(gpui_shell::init);
    let staged = Staged::new();
    for (list, level, body) in [
        (core_error("unavailable"), "warning", "The conversation of 2 agents could not be found"),
        (core_ok(json!({"sessions":null})), "warning", "The conversation of 2 agents could not be found"),
        (session_list(), "success", ""),
    ] {
        let host = sessions_host(&[("list", list)], &[]);
        describe_ws(cx, &staged, layout_values(Value::Null, FOLDER, "linux", FOLDER), &host, "this.save('Work', cx);");
        let said = notes(&host);
        assert_eq!((said.len(), &said[0]["title"], &said[0]["level"]), (1, &json!("Saved “Work”"), &json!(level)), "{said:?}");
        assert!(said[0]["body"].as_str().unwrap().starts_with(body), "{said:?}");
        assert_eq!(body.is_empty(), said[0]["body"] == "", "{said:?}");
        assert_eq!(stored_items(&host).len(), 1, "it is saved all the same");
    }
}
