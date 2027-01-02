//! Closing and opening again (plans/close-and-reopen.md): the question, putting
//! this computer's terminals to sleep, and waking them.

use super::*;
use crate::settings::OnClose;
use crate::terminal::Asleep;

const ASK: &str = "close-question";
const SLEEP_WAIT: Duration = Duration::from_secs(5);
const WAKE_AT_START: usize = 3;

#[derive(Default, PartialEq)]
enum Leaving {
    #[default]
    No,
    Sleeping,
    Done,
}

#[derive(Default)]
pub(super) struct State {
    leaving: Leaving,
    /// The terminals on screen at the last look; none before the first.
    shown: Option<HashSet<String>>,
    waking: HashSet<String>,
    errors: HashMap<String, String>,
}

/// What closing would stop: this computer's awake terminals.
#[derive(Debug, Default, PartialEq)]
struct Open {
    terminals: usize,
    agents: usize,
    programs: usize,
}

pub(super) fn is_asleep(record: &Value) -> bool {
    record["asleep"] == true
}

fn can_sleep(hello: &Value) -> bool {
    let has = |m: &str| hello["methods"].as_array().is_some_and(|all| all.iter().any(|x| x == m));
    has("terminal.sleep") && has("terminal.wake")
}

fn open_terminals(live: &HashMap<String, Value>) -> Open {
    let mut open = Open::default();
    let now = model::now_ms();
    // The core leaves the `h0x-bridge` ones running, so they are not asked about.
    for (_, rec) in live.iter().filter(|(a, r)| !a.contains('/') && !is_asleep(r) && r.pointer("/labels/h0x-bridge").is_none()) {
        open.terminals += 1;
        let agent = rec["program"]["agent"] == true;
        if agent && (rec["status"] == "working" || works_in_records(rec, now)) {
            open.agents += 1;
        }
        if !agent && rec["program"]["shell"] != true {
            open.programs += 1;
        }
    }
    open
}

fn question(open: &Open) -> String {
    let mut text = match open.terminals {
        1 => "1 terminal is open.".to_owned(),
        n => format!("{n} terminals are open."),
    };
    match open.agents {
        0 => {}
        1 => text.push_str(" 1 agent is still working and would stop."),
        n => text.push_str(&format!(" {n} agents are still working and would stop.")),
    }
    match open.programs {
        0 => {}
        1 => text.push_str(" 1 other program would stop."),
        n => text.push_str(&format!(" {n} other programs would stop.")),
    }
    text.push_str("\n\nClose all terminals: frees memory. They come back when you open the app.\nKeep them running: agents go on working in the background.");
    text
}

/// The agent whose conversation waking continues, as far as the record tells:
/// an agent that reports, or one whose session the app named.
fn resumes(record: &Value) -> Option<&str> {
    let off = record.pointer("/labels/h0x.resume").and_then(Value::as_str) == Some("off");
    let known = record.pointer("/report/app").is_some_and(Value::is_string) || record.pointer("/labels/h0x.session").is_some();
    record["program"]["name"].as_str().filter(|_| !off && known && record["program"]["agent"] == true)
}

/// The first few of `order` that sleep here and are nobody's sub-agent.
fn first_to_wake<'a>(order: impl Iterator<Item = &'a String>, live: &HashMap<String, Value>) -> Vec<String> {
    let mut picked = Vec::new();
    for addr in order {
        let sleeps = live.get(addr).is_some_and(|r| is_asleep(r) && r["parent"].as_str().is_none_or(str::is_empty));
        if picked.len() < WAKE_AT_START && !addr.contains('/') && sleeps && !picked.contains(addr) {
            picked.push(addr.clone());
        }
    }
    picked
}

fn saved_order() -> Vec<String> {
    std::fs::read_to_string(file("used.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

async fn stop_memory(cx: &mut AsyncApp) {
    if let Err(e) = cx.background_executor().spawn(async { crate::memory::stop_for_close() }).await {
        tracing::warn!("Pavii Memory: {e}");
    }
}

pub(super) fn closing_veil() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(crate::settings::color("background").opacity(0.9))
        .text_color(crate::settings::color("foreground"))
        .child("Closing your terminals…")
}

impl AppWindow {
    pub(super) fn closing(&self) -> bool {
        self.sleep.leaving != Leaving::No
    }

    /// Whether the app may close right now. Otherwise it is asking, or putting
    /// the terminals to sleep and then quits by itself.
    pub(crate) fn may_leave(&mut self, choice: Option<OnClose>, person: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.sleep.leaving {
            Leaving::Sleeping => return false,
            Leaving::Done => return true,
            Leaving::No => {}
        }
        let choice = choice.unwrap_or(self.person.on_close);
        let open = open_terminals(&self.live);
        if self.listed_once && open.terminals == 0 && crate::memory::running() {
            self.sleep.leaving = Leaving::Sleeping;
            cx.notify();
            cx.spawn(async move |this, cx| {
                stop_memory(cx).await;
                Self::quit_now(&this, cx);
            })
            .detach();
            return false;
        }
        if choice == OnClose::Keep || open.terminals == 0 || !can_sleep(&self.core.hello) || self.core.is_lost() {
            return true;
        }
        if choice == OnClose::Close {
            self.sleep_all(window, cx);
            return false;
        }
        // Scripts never get a dialog.
        if !person || self.runtime.is_none() {
            return true;
        }
        if let Some(asked) = self.overlays.iter().find(|o| o.id == ASK) {
            // A question that did not load must not keep the app open.
            return self.copies.get(&asked.slot).is_none_or(|c| c.root.is_none());
        }
        let buttons = json!([
            { "id": "close-all", "label": "Close all terminals", "primary": true, "command": { "name": "app.quit", "args": { "terminals": "close" } } },
            { "id": "keep-running", "label": "Keep them running", "command": { "name": "app.quit", "args": { "terminals": "keep" } } },
        ]);
        let spec = json!({ "mod": "confirm", "kind": "dialog", "width": 460, "props": { "title": "Close Hyper-0x ADE?", "detail": question(&open), "remember": true, "buttons": buttons } });
        self.open_overlay(ASK.into(), spec, window, cx);
        window.activate_window();
        false
    }

    fn sleep_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sleep.leaving = Leaving::Sleeping;
        cx.notify();
        let core = self.core.clone();
        cx.spawn_in(window, async move |this, cx| {
            // Saving can block: "Closing your terminals…" is drawn first.
            cx.background_executor().spawn(async { std::thread::sleep(Duration::from_millis(100)) }).await;
            // The layout is saved while its terminals still run.
            let _ = this.update_in(cx, |this, window, cx| this.drain_documents(window, cx));
            let slept = cx.background_executor().spawn(async move { core.call_timeout("terminal.sleep", json!({}), SLEEP_WAIT) }).await;
            match slept {
                // Only now: terminals that still run may still use it.
                Ok(_) => stop_memory(cx).await,
                Err(e) => tracing::warn!("terminals not put to sleep: {e:#}"),
            }
            Self::quit_now(&this, cx);
        })
        .detach();
    }

    fn quit_now(this: &WeakEntity<Self>, cx: &mut AsyncApp) {
        let _ = this.update(cx, |this, cx| {
            this.sleep.leaving = Leaving::Done;
            cx.quit();
        });
    }

    /// Terminals by last use: this run's focused panes, then the last run's.
    fn use_order(&self) -> Vec<String> {
        let mut order: Vec<String> = self.pane_history.iter().rev()
            .filter_map(|id| self.model.address_of(id).or_else(|| self.chrome.find(id).and_then(Node::terminal).map(str::to_owned)))
            .collect();
        order.extend(saved_order());
        let mut seen = HashSet::new();
        order.retain(|a| seen.insert(a.clone()));
        order
    }

    pub(super) fn save_use_order(&self) {
        if !self.listed_once {
            return;
        }
        let mut order = self.use_order();
        order.retain(|a| self.live.contains_key(a));
        write_atomic(&file("used.json"), &serde_json::to_string(&order).unwrap_or_default());
    }

    /// Marks a space and its tabs whose terminals all sleep, for the lists.
    pub(super) fn mark_asleep(&self, space: &model::Space, json: &mut Value) {
        let asleep = |tab: &model::Tab| {
            let mut all = tab.root.terminals().into_iter().filter_map(|n| n.terminal()).peekable();
            all.peek().is_some() && all.all(|a| self.live.get(a).is_some_and(is_asleep))
        };
        for (i, tab) in space.tabs.iter().enumerate() {
            if asleep(tab) {
                json["tabs"][i]["asleep"] = true.into();
            }
        }
        if !space.tabs.is_empty() && space.tabs.iter().all(asleep) {
            json["asleep"] = true.into();
        }
    }

    pub(super) fn asleep_card(&self, addr: &str) -> Option<Asleep> {
        let rec = self.live.get(addr).filter(|r| is_asleep(r))?;
        let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        Some(Asleep {
            name: given_name(rec).map(str::to_owned).or_else(|| text(&rec["title"])).or_else(|| text(&rec["program"]["name"])).unwrap_or_else(|| addr.to_owned()),
            folder: self.cwds.get(addr).cloned().or_else(|| text(&rec["cwd"])).unwrap_or_default(),
            comes_back: match resumes(rec) {
                Some(agent) => format!("Continues your {agent} conversation"),
                None => "Opens a shell in this folder".to_owned(),
            },
            error: self.sleep.errors.get(addr).cloned(),
            waking: self.sleep.waking.contains(addr),
        })
    }

    fn show_asleep(&self, cx: &mut Context<Self>) {
        for t in self.terms.values() {
            self.tell_term(&t.view, &t.address, cx);
        }
    }

    /// Wakes the most recently used at start, then whatever comes on screen.
    pub(super) fn wake_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let live = &self.live;
        self.sleep.waking.retain(|a| live.get(a).is_some_and(is_asleep));
        self.sleep.errors.retain(|a, _| live.get(a).is_some_and(is_asleep));
        let loaded = self.documents.get("").is_some_and(|s| s.document.is_some());
        if self.closing() || !self.listed_once || !loaded || !can_sleep(&self.core.hello) {
            return;
        }
        let mut visible = self.visible_addresses();
        if let Some(focused) = self.model.focused_pane().and_then(|p| self.model.address_of(&p))
            && let Some(at) = visible.iter().position(|a| *a == focused)
        {
            visible[..=at].rotate_right(1);
        }
        let due = match self.sleep.shown.replace(visible.iter().cloned().collect()) {
            None => {
                let used = self.use_order();
                let rest: Vec<String> = self.model.tabs().flat_map(|c| c.root.terminals()).filter_map(|n| n.terminal().map(str::to_owned)).collect();
                first_to_wake(visible.iter().chain(&used).chain(&rest), &self.live)
            }
            Some(before) => visible.into_iter().filter(|a| !before.contains(a) && self.live.get(a).is_some_and(is_asleep)).collect(),
        };
        self.wake(due, window, cx);
    }

    /// Wakes these, one after the other.
    pub(super) fn wake(&mut self, mut due: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        due.retain(|a| self.sleep.waking.insert(a.clone()));
        if due.is_empty() {
            return;
        }
        due.iter().for_each(|a| drop(self.sleep.errors.remove(a)));
        self.show_asleep(cx);
        let core = self.core.clone();
        cx.spawn_in(window, async move |this, cx| {
            for addr in due {
                // Closing meanwhile: nothing more is woken.
                if this.update(cx, |this, _| this.closing()).unwrap_or(true) {
                    break;
                }
                let (core, terminal) = (core.clone(), addr.clone());
                let woken = cx.background_executor().spawn(async move { core.call("terminal.wake", json!({ "terminal": terminal })) }).await;
                let Err(e) = woken else { continue };
                let told = this.update(cx, |this, cx| {
                    this.sleep.waking.remove(&addr);
                    this.sleep.errors.insert(addr, format!("{e:#}"));
                    this.show_asleep(cx);
                });
                if told.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: gpui has its own `test`.
    use super::super::tests::{open_window, running_alone};
    use super::{ASK, AppWindow, Arc, Axis, Core, Duration, HashMap, Instant, Leaving, Model, OnClose, Open, State, Tab, Value, can_sleep, file, first_to_wake, json, open_terminals, question};
    use crate::core_link::answering;
    use crate::mirror::Document;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn record(asleep: bool, parent: &str) -> Value {
        json!({ "asleep": asleep, "parent": parent })
    }

    #[test]
    fn the_question_counts_only_awake_terminals_on_this_computer() {
        let live: HashMap<String, Value> = [
            ("t1", json!({ "program": { "agent": true }, "status": "working" })),
            ("t2", json!({ "program": { "shell": true } })),
            ("t3", json!({ "program": {} })),
            ("t4", json!({ "asleep": true, "program": {} })),
            ("mac/t5", json!({ "program": {} })),
        ]
        .map(|(a, r)| (a.to_owned(), r))
        .into();
        let open = open_terminals(&live);
        assert_eq!(open, Open { terminals: 3, agents: 1, programs: 1 });
        assert!(question(&open).starts_with("3 terminals are open. 1 agent is still working and would stop. 1 other program would stop."));
    }

    #[test]
    fn the_question_leaves_out_bridges_but_not_look_alikes() {
        let mut live: HashMap<String, Value> = [
            ("t1", json!({ "labels": { "h0x-bridge": "web" }, "program": {} })),
            ("t2", json!({ "labels": { "h0x-bridge": "telegram", "ws": "x9" }, "program": { "agent": true }, "status": "working" })),
            ("t3", json!({ "labels": { "h0x-bridge": "" }, "program": { "shell": true } })),
        ]
        .map(|(a, r)| (a.to_owned(), r))
        .into();
        assert_eq!(open_terminals(&live), Open::default());
        live.extend(
            [
                ("t4", json!({ "labels": { "h0x-bridge2": "web" }, "program": {} })),
                ("t5", json!({ "labels": { "role": "h0x-bridge" }, "program": { "agent": true }, "status": "working" })),
                ("t6", json!({ "labels": {}, "program": { "shell": true } })),
                ("t7", json!({ "labels": null, "program": { "shell": true } })),
            ]
            .map(|(a, r)| (a.to_owned(), r)),
        );
        assert_eq!(open_terminals(&live), Open { terminals: 4, agents: 1, programs: 1 });
    }

    #[test]
    fn three_sleeping_terminals_wake_in_order_never_sub_agents() {
        let live: HashMap<String, Value> = [("t1", record(true, "")), ("t2", record(false, "")), ("t3", record(true, "t1")), ("t4", record(true, "")), ("t5", record(true, "")), ("t6", record(true, "")), ("mac/t7", record(true, ""))]
            .map(|(a, r)| (a.to_owned(), r))
            .into();
        let order: Vec<String> = ["mac/t7", "t3", "t2", "t5", "t5", "gone", "t1", "t4", "t6"].map(String::from).into();
        assert_eq!(first_to_wake(order.iter(), &live), ["t5", "t1", "t4"]);
    }

    #[test]
    fn a_core_without_both_methods_cannot_sleep() {
        assert!(can_sleep(&json!({ "methods": ["terminal.sleep", "terminal.wake"] })));
        assert!(!can_sleep(&json!({ "methods": ["terminal.sleep"] })));
        assert!(!can_sleep(&json!({})));
    }

    #[test]
    fn the_question_uses_one_or_many_and_leaves_out_what_would_not_stop() {
        let first = |terminals, agents, programs| question(&Open { terminals, agents, programs }).split("\n\n").next().unwrap().to_owned();
        assert_eq!(first(1, 0, 0), "1 terminal is open.");
        assert_eq!(first(2, 2, 2), "2 terminals are open. 2 agents are still working and would stop. 2 other programs would stop.");
    }

    // ---- the window

    type Calls = Arc<Mutex<Vec<(String, Value)>>>;
    type Reply = Option<Result<Value, Value>>;
    type View = gpui::Entity<AppWindow>;

    const BOTH: [&str; 2] = ["terminal.sleep", "terminal.wake"];

    /// Runs `window::sleep::tests::<name>` alone in a process of its own, on a fresh app home.
    fn in_own_process(name: &str) {
        let temp = if cfg!(target_os = "linux") { std::path::PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let home = temp.join(format!("h0x-sleep-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("window::sleep::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env("H0X_ADE_HOME", &home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_STATE_HOME", home.join("state"))
            .env_remove("H0X_CORE_SESSION")
            .env("H0X_ADE_TEST_WINDOW", name)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
    }

    /// A stand-in core with these methods; its sleeps, wakes and layout writes are noted and answered by `answer`.
    fn core(calls: &Calls, methods: &[&str], answer: impl Fn(&str, &Value) -> Reply + Send + 'static) -> Arc<Core> {
        let calls = calls.clone();
        let core = answering(move |method, params| match method {
            "terminal.sleep" | "terminal.wake" | "doc.set" => {
                calls.lock().unwrap().push((method.to_owned(), params.clone()));
                answer(method, params)
            }
            "terminal.label" => Some(Ok(Value::Null)),
            _ => Some(Err(json!({ "message": "not here" }))),
        });
        let mut core = Arc::into_inner(core).unwrap();
        core.hello = json!({ "methods": methods });
        Arc::new(core)
    }

    fn yes(_: &str, _: &Value) -> Reply {
        Some(Ok(json!({ "version": 2 })))
    }

    fn named(calls: &Calls, method: &str) -> Vec<Value> {
        calls.lock().unwrap().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }

    fn wakes(calls: &Calls) -> Vec<String> {
        named(calls, "terminal.wake").iter().map(|p| p["terminal"].as_str().unwrap().to_owned()).collect()
    }

    /// The window on `core` with `tabs`, each (space, its terminals); `tN` is in pane `pN`, a tab is `tb` and
    /// its first number. The first tab shows, with the keyboard in its last pane. The layout is loaded, nothing listed.
    fn open<'a>(cx: &'a mut gpui::TestAppContext, core: Arc<Core>, tabs: &[(&str, &[u8])]) -> (View, &'a mut gpui::VisualTestContext) {
        let probe = r#"import { View, div } from "gpui-kit";
import { agents, spaces, setShared } from "h0x";
export default class Probe extends View {
  render() {
    const all = spaces();
    setShared("probe.lists", {
      spaces: all.filter((s) => s.asleep).map((s) => s.id),
      tabs: all.flatMap((s) => s.tabs).filter((t) => t.asleep).map((t) => t.id),
      agents: agents().map((a) => [a.address, a.status, a.asleep === true]),
    });
    return div();
  }
}
"#;
        let layout = json!({ "id": "root", "type": "row", "children": [
            { "id": "probe", "type": "block", "size": { "px": 40 }, "content": { "mod": "sleep-probe" } },
            { "id": "context", "type": "block", "content": { "tab": "active" } },
        ] });
        let (view, cx) = open_window(cx, "sleep-probe", probe, layout);
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            this.core = core;
            this.model = Model::default();
            for (space, terms) in tabs {
                let first = terms[0];
                let tab = Tab::new(&format!("tb{first}"), "", &format!("p{first}"), &format!("t{first}"));
                if this.model.space(space).is_none() {
                    this.model.add_space(space, "", "/tmp", tab);
                } else {
                    assert!(this.model.add_tab_behind(space, tab));
                }
                for pair in terms.windows(2) {
                    assert!(this.model.split_behind(&format!("p{}", pair[0]), Axis::Row, &format!("p{}", pair[1]), &format!("t{}", pair[1])));
                }
            }
            this.model.select_tab(&format!("tb{}", tabs[0].1[0]));
            this.model.focus_pane(&format!("p{}", tabs[0].1.last().unwrap()));
            let document = Document::capture(&this.model, None);
            let slot = this.documents.entry(String::new()).or_default();
            (slot.connected, slot.available, slot.read_attempted, slot.version, slot.document) = (true, true, true, 1, Some(document));
            this.sync(window, cx);
            window.activate_window();
        });
        cx.run_until_parked();
        (view, cx)
    }

    fn list(view: &View, records: &[Value], cx: &mut gpui::VisualTestContext) {
        view.update_in(cx, |this, window, cx| this.terminals_listed(json!({ "terminals": records }), window, cx));
        cx.run_until_parked();
    }

    fn run(view: &View, name: &str, args: Value, person: bool, cx: &mut gpui::VisualTestContext) -> Value {
        let reply = view.update_in(cx, |this, window, cx| this.run_as(name, args, person, window, cx));
        cx.run_until_parked();
        reply
    }

    fn may_leave(view: &View, choice: Option<OnClose>, person: bool, cx: &mut gpui::VisualTestContext) -> bool {
        view.update_in(cx, |this, window, cx| this.may_leave(choice, person, window, cx))
    }

    /// The question's props, when it is on screen.
    fn asked(view: &View, cx: &mut gpui::VisualTestContext) -> Option<Value> {
        view.update(cx, |this, _| {
            let mut all = this.overlays.iter().filter(|o| o.id == ASK);
            let one = all.next().map(|o| this.copies[&o.slot].inst.props.clone());
            assert!(all.next().is_none(), "one question at a time");
            one
        })
    }

    /// The app is still open and is not on its way out.
    fn stays(view: &View, cx: &mut gpui::VisualTestContext) -> bool {
        view.update(cx, |this, _| this.sleep.leaving == Leaving::No)
    }

    fn keys(keys: &str, cx: &mut gpui::VisualTestContext) {
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
    }

    fn awake(addr: &str, argv: Value) -> Value {
        json!({ "address": addr, "state": "live", "argv": argv, "labels": {} })
    }

    fn sleeping(addr: &str) -> Value {
        json!({ "address": addr, "state": "live", "argv": ["bash"], "labels": {}, "asleep": true })
    }

    #[test]
    fn closing_asks_with_the_counts_and_escape_keeps_the_app_open() {
        in_own_process("ask_window");
    }

    #[gpui::test]
    fn ask_window(cx: &mut gpui::TestAppContext) {
        if !running_alone("ask_window") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        // Nothing is listed yet: nothing to ask about.
        assert!(may_leave(&view, None, true, cx));
        let mut working = awake("t1", json!(["claude"]));
        working["status"] = json!({ "state": "working", "app": "claude" });
        let mut idle = awake("t2", json!(["claude"]));
        idle["status"] = json!({ "state": "idle", "app": "claude" });
        let mut server = awake("t4", json!(["bash"]));
        server["foreground"] = json!({ "argv": ["node", "server.js"] });
        let mut remote = working.clone();
        remote["address"] = json!("mac/t5");
        let shell = awake("t3", json!([r"C:\Program Files\PowerShell\7\pwsh.exe"]));
        list(&view, &[working, idle, shell, server, remote, sleeping("t6")], cx);

        assert_eq!(run(&view, "app.quit", json!({}), true, cx), json!({ "ok": true }));
        let props = asked(&view, cx).expect("the question");
        assert_eq!(props["title"], "Close Hyper-0x ADE?");
        let detail = props["detail"].as_str().unwrap();
        assert!(detail.starts_with("4 terminals are open. 1 agent is still working and would stop. 1 other program would stop.\n"), "{detail}");
        assert_eq!(props["remember"], true);
        let labels: Vec<_> = props["buttons"].as_array().unwrap().iter().map(|b| (b["label"].as_str().unwrap(), b["primary"] == true)).collect();
        assert_eq!(labels, [("Close all terminals", true), ("Keep them running", false)]);
        assert!(!may_leave(&view, None, true, cx) && asked(&view, cx).is_some(), "closing again leaves the one question up");
        assert!(stays(&view, cx));

        keys("escape", cx);
        assert!(asked(&view, cx).is_none() && stays(&view, cx), "Esc closes the question alone");
        assert!(calls.lock().unwrap().iter().all(|(m, _)| m == "doc.set"), "{calls:?}");
        assert_eq!(crate::settings::load_person().unwrap().on_close, OnClose::Ask);

        // Asked again the next time; Enter is the first button.
        assert!(!may_leave(&view, None, true, cx));
        assert!(asked(&view, cx).is_some());
        keys("enter", cx);
        assert!(asked(&view, cx).is_none());
        assert_eq!(named(&calls, "terminal.sleep").len(), 1);
        assert!(view.update(cx, |this, _| this.sleep.leaving == Leaving::Done));
    }

    #[test]
    fn closing_without_an_awake_terminal_here_asks_nothing() {
        in_own_process("nothing_open");
    }

    #[gpui::test]
    fn nothing_open(cx: &mut gpui::TestAppContext) {
        if !running_alone("nothing_open") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        for records in [vec![], vec![sleeping("t1")], vec![sleeping("t1"), awake("mac/t2", json!(["claude"])), awake("a b/t3", json!(["vim"]))]] {
            list(&view, &records, cx);
            for choice in [None, Some(OnClose::Close), Some(OnClose::Keep)] {
                assert!(may_leave(&view, choice, true, cx), "{choice:?} {records:?}");
            }
            assert!(asked(&view, cx).is_none() && stays(&view, cx));
        }
        assert!(named(&calls, "terminal.sleep").is_empty());
    }

    #[test]
    fn a_script_quits_without_a_dialog_and_a_wrong_word_is_refused() {
        in_own_process("script_quit");
    }

    #[gpui::test]
    fn script_quit(cx: &mut gpui::TestAppContext) {
        if !running_alone("script_quit") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["claude"]))], cx);
        assert_eq!(run(&view, "app.quit", json!({}), false, cx), json!({ "ok": true }));
        assert!(may_leave(&view, None, false, cx));
        assert!(asked(&view, cx).is_none() && stays(&view, cx));
        for (person, word) in [(false, ""), (false, "Close"), (false, "close "), (true, "ask"), (true, r"C:\close")] {
            let reply = run(&view, "app.quit", json!({ "terminals": word, "remember": true }), person, cx);
            let error = reply["error"].as_str().unwrap_or_else(|| panic!("{word:?}: {reply}"));
            assert!(error.contains("close or keep") && error.contains(&format!("{word:?}")), "{error}");
            assert!(asked(&view, cx).is_none() && stays(&view, cx), "{word:?}");
        }
        assert_eq!(crate::settings::load_person().unwrap().on_close, OnClose::Ask, "a refused word is not remembered");
        assert!(named(&calls, "terminal.sleep").is_empty());
    }

    #[test]
    fn a_terminals_value_that_is_no_word_is_refused_too() {
        in_own_process("script_quit_types");
    }

    #[gpui::test]
    fn script_quit_types(cx: &mut gpui::TestAppContext) {
        if !running_alone("script_quit_types") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["claude"]))], cx);
        let accepted: Vec<Value> = [json!(true), json!(1), json!(["close"]), json!({ "close": true })]
            .into_iter()
            .filter(|odd| !run(&view, "app.quit", json!({ "terminals": odd }), false, cx)["error"].is_string())
            .collect();
        assert_eq!(accepted, Vec::<Value>::new(), "the app quit instead of refusing these");
    }

    #[test]
    fn a_choice_is_remembered_only_with_its_button_and_then_applies_unasked() {
        in_own_process("remember_choice");
    }

    #[gpui::test]
    fn remember_choice(cx: &mut gpui::TestAppContext) {
        if !running_alone("remember_choice") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["claude"]))], cx);
        let saved = || crate::settings::load_person().unwrap().on_close;
        for args in [json!({ "remember": true }), json!({ "terminals": null, "remember": true }), json!({ "terminals": "keep" }), json!({ "terminals": "keep", "remember": false }), json!({ "terminals": "keep", "remember": "true" })] {
            assert!(run(&view, "app.quit", args.clone(), false, cx)["error"].is_null(), "{args}");
            assert_eq!(saved(), OnClose::Ask, "{args}");
            assert!(view.update(cx, |this, _| this.person.on_close == OnClose::Ask), "{args}");
        }
        run(&view, "app.quit", json!({ "terminals": "keep", "remember": true }), true, cx);
        assert_eq!(saved(), OnClose::Keep);
        assert!(may_leave(&view, None, true, cx) && asked(&view, cx).is_none(), "kept running without a question");
        assert!(named(&calls, "terminal.sleep").is_empty());

        // Back to "Ask me", as Settings leaves the file.
        view.update_in(cx, |this, window, cx| this.write_person(|p| p.on_close = OnClose::Ask, window, cx));
        assert!(!may_leave(&view, None, true, cx) && asked(&view, cx).is_some());
        run(&view, "app.quit", json!({ "terminals": "close", "remember": true }), true, cx);
        assert_eq!(saved(), OnClose::Close);
        assert_eq!(named(&calls, "terminal.sleep").len(), 1);
    }

    #[test]
    fn a_remembered_close_puts_all_to_sleep_without_a_question() {
        in_own_process("remembered_close");
    }

    #[gpui::test]
    fn remembered_close(cx: &mut gpui::TestAppContext) {
        if !running_alone("remembered_close") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["bash"]))], cx);
        view.update(cx, |this, _| this.person.on_close = OnClose::Close);
        run(&view, "app.quit", json!({}), true, cx);
        assert!(asked(&view, cx).is_none());
        assert_eq!(named(&calls, "terminal.sleep"), [json!({})], "every terminal here");
    }

    #[test]
    fn close_all_saves_the_layout_first_and_a_second_close_does_nothing() {
        in_own_process("close_all");
    }

    #[gpui::test]
    fn close_all(cx: &mut gpui::TestAppContext) {
        if !running_alone("close_all") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1, 2]), ("sp1", &[3])]);
        list(&view, &[awake("t1", json!(["claude"])), awake("t2", json!(["bash"])), sleeping("t3")], cx);
        calls.lock().unwrap().clear();
        view.update_in(cx, |this, window, cx| {
            assert!(this.model.add_tab_behind("sp1", Tab::new("tb9", "", "p9", "t9")), "a change not saved yet");
            this.run_as("app.quit", json!({ "terminals": "close" }), true, window, cx);
            assert!(this.sleep.leaving == Leaving::Sleeping && this.closing());
            // Pressed again, in every way, while the terminals go to sleep.
            for choice in [None, Some(OnClose::Close), Some(OnClose::Keep)] {
                assert!(!this.may_leave(choice, true, window, cx), "{choice:?}");
                assert!(!this.may_leave(choice, false, window, cx), "{choice:?}");
            }
            // Meanwhile the core ends and lists them; the third tab is shown.
            for pane in ["p1", "p2"] {
                this.terminal_ended(pane, window, cx);
            }
            this.model.select_tab("tb3");
            this.terminals_listed(json!({ "terminals": [sleeping("t1"), sleeping("t2"), sleeping("t3")] }), window, cx);
        });
        cx.run_until_parked();
        assert!(view.update(cx, |this, _| this.sleep.leaving == Leaving::Done && this.overlays.iter().all(|o| o.id != ASK)));
        let names: Vec<String> = calls.lock().unwrap().iter().map(|(m, _)| m.clone()).collect();
        assert_eq!(names, ["doc.set", "terminal.sleep"], "the layout first, one sleep, nothing woken");
        assert!(calls.lock().unwrap()[0].1["value"].to_string().contains("tb9"));
        view.update(cx, |this, _| {
            for addr in ["t1", "t2", "t3", "t9"] {
                assert!(this.model.pane_of(addr).is_some(), "{addr} keeps its pane");
            }
        });
        assert!(may_leave(&view, None, true, cx), "then the window may go");
    }

    #[test]
    fn the_app_closes_when_the_core_refuses_or_does_not_answer() {
        in_own_process("core_trouble");
    }

    #[gpui::test]
    fn core_trouble(cx: &mut gpui::TestAppContext) {
        if !running_alone("core_trouble") {
            return;
        }
        let calls = Calls::default();
        let refusing = core(&calls, &BOTH, |_, _| Some(Err(json!({ "message": "the disk is full" }))));
        let (view, cx) = open(cx, refusing, &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["bash"]))], cx);
        let silent = core(&calls, &BOTH, |_, _| None);
        for next in [None, Some(silent)] {
            if let Some(next) = next {
                view.update(cx, |this, _| (this.core, this.sleep) = (next, State::default()));
            }
            let started = Instant::now();
            run(&view, "app.quit", json!({ "terminals": "close" }), true, cx);
            assert!(view.update(cx, |this, _| this.sleep.leaving == Leaving::Done), "the app goes on closing");
            assert!(started.elapsed() < Duration::from_secs(8), "{:?}", started.elapsed());
            assert!(view.update(cx, |this, _| this.model.pane_of("t1").is_some()));
        }
        assert_eq!(named(&calls, "terminal.sleep").len(), 2);
    }

    #[test]
    fn close_all_stops_the_memory_engine_after_the_terminals_and_never_waits_long() {
        in_own_process("close_memory");
    }

    #[gpui::test]
    fn close_memory(cx: &mut gpui::TestAppContext) {
        if !running_alone("close_memory") {
            return;
        }
        // Before the window, which would make the real one.
        let engine = Arc::new(crate::memory::tests::Stand::of_this_process("closing", cx));
        let calls = Calls::default();
        let seen = Arc::downgrade(&engine);
        let agreeing = core(&calls, &BOTH, move |method, params| {
            if method == "terminal.sleep" {
                // Takes what was noted so far: a stop before the sleep is then missing below.
                seen.upgrade().unwrap().calls();
            }
            yes(method, params)
        });
        let refusing = core(&calls, &BOTH, |_, _| Some(Err(json!({ "message": "the disk is full" }))));
        let (view, cx) = open(cx, agreeing.clone(), &[("sp1", &[1])]);
        list(&view, &[awake("t1", json!(["claude"]))], cx);
        let gone = |cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.sleep.leaving == Leaving::Done);

        run(&view, "app.quit", json!({ "terminals": "keep" }), true, cx);
        assert!(stays(&view, cx) && engine.calls().is_empty(), "kept running");
        view.update(cx, |this, _| this.core = refusing);
        run(&view, "app.quit", json!({ "terminals": "close" }), true, cx);
        assert!(gone(cx) && engine.calls().is_empty(), "the terminals may still run");
        assert!(!engine.takes_mark());

        // The stand-in leaves server.pid: a failed stop.
        view.update(cx, |this, _| (this.core, this.sleep) = (agreeing, State::default()));
        run(&view, "app.quit", json!({ "terminals": "close" }), true, cx);
        assert!(gone(cx), "the app goes on closing");
        assert_eq!(engine.calls(), ["stop"]);
        assert!(engine.takes_mark(), "for the next start");

        let hang = engine.flag("stop.hang");
        view.update(cx, |this, _| (this.person.on_close, this.sleep) = (OnClose::Close, State::default()));
        let started = Instant::now();
        run(&view, "app.quit", json!({}), true, cx);
        assert!(gone(cx) && started.elapsed() < Duration::from_secs(25), "{:?}", started.elapsed());
        assert_eq!(engine.calls(), ["stop"], "remembered");
        assert!(engine.takes_mark());
        assert_eq!(named(&calls, "terminal.sleep").len(), 3);

        std::fs::remove_file(engine.server_pid()).unwrap();
        std::fs::remove_file(hang).unwrap();
        assert_eq!(crate::memory::stop_for_close(), Ok(()), "after the one that hung");
        assert!(!engine.takes_mark());
    }

    #[test]
    fn a_core_that_cannot_sleep_or_is_gone_closes_without_a_question() {
        in_own_process("older_core");
    }

    #[gpui::test]
    fn older_core(cx: &mut gpui::TestAppContext) {
        if !running_alone("older_core") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &[], yes), &[("sp1", &[1, 2])]);
        // Nothing is woken on such a core either.
        list(&view, &[awake("t1", json!(["claude"])), sleeping("t2")], cx);
        let mut lost = Arc::into_inner(crate::core_link::offline()).unwrap();
        lost.hello = json!({ "methods": BOTH });
        for (what, core) in [("old", None), ("sleep only", Some(core(&calls, &BOTH[..1], yes))), ("wake only", Some(core(&calls, &BOTH[1..], yes))), ("lost", Some(Arc::new(lost)))] {
            if let Some(core) = core {
                view.update(cx, |this, _| this.core = core);
            }
            for choice in [None, Some(OnClose::Close)] {
                assert!(may_leave(&view, choice, true, cx), "{what} {choice:?}");
            }
            assert!(asked(&view, cx).is_none() && stays(&view, cx), "{what}");
        }
        assert!(named(&calls, "terminal.sleep").is_empty() && wakes(&calls).is_empty(), "{calls:?}");
    }

    #[test]
    fn opening_wakes_three_the_shown_first_then_by_last_use_whatever_used_json_holds() {
        in_own_process("wake_order");
    }

    #[gpui::test]
    fn wake_order(cx: &mut gpui::TestAppContext) {
        if !running_alone("wake_order") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1, 2]), ("sp1", &[3]), ("sp1", &[4]), ("sp2", &[5]), ("sp2", &[6])]);
        let all_asleep = || {
            let mut child = sleeping("t4");
            child["parent"] = json!("t3");
            vec![sleeping("t1"), sleeping("t2"), sleeping("t3"), child, sleeping("t5"), sleeping("t6"), sleeping("mac/t9")]
        };
        let mut shown_awake = all_asleep();
        shown_awake[0] = awake("t1", json!(["bash"]));
        shown_awake[1] = awake("t2", json!(["bash"]));
        let used = file("used.json");
        let cases: [(Option<&[u8]>, Vec<Value>, [&str; 3]); 10] = [
            // Unknown, remote and sub-agent terminals and doubles are passed over.
            (Some(br#"["mac/t9","t4","gone","t5","t5"]"#), all_asleep(), ["t2", "t1", "t5"]),
            (Some(br#"["t1","t6","t3"]"#), all_asleep(), ["t2", "t1", "t6"]),
            (Some(br#"["t2","t6","t5"]"#), shown_awake, ["t6", "t5", "t3"]),
            // No use to go by: the panes' order.
            (None, all_asleep(), ["t2", "t1", "t3"]),
            (Some(b""), all_asleep(), ["t2", "t1", "t3"]),
            (Some(br#"["t6""#), all_asleep(), ["t2", "t1", "t3"]),
            (Some(br#"{"t6":1}"#), all_asleep(), ["t2", "t1", "t3"]),
            (Some(br#"["t6",7]"#), all_asleep(), ["t2", "t1", "t3"]),
            (Some(b"null"), all_asleep(), ["t2", "t1", "t3"]),
            (Some(b"\xff\xfe\x00"), all_asleep(), ["t2", "t1", "t3"]),
        ];
        for (saved, records, want) in cases {
            let shown = saved.map(String::from_utf8_lossy);
            match saved {
                Some(text) => std::fs::write(&used, text).unwrap(),
                None => std::fs::remove_file(&used).unwrap(),
            }
            view.update(cx, |this, _| (this.sleep, this.listed_once) = (State::default(), false));
            calls.lock().unwrap().clear();
            list(&view, &records, cx);
            assert_eq!(wakes(&calls), want, "{shown:?}");
            list(&view, &records, cx);
            assert_eq!(wakes(&calls), want, "{shown:?}: listed again, still starting");
        }
    }

    #[test]
    fn a_shown_sleeping_terminal_starts_once_and_continue_tries_a_failed_one_again() {
        in_own_process("show_and_continue");
    }

    #[gpui::test]
    fn show_and_continue(cx: &mut gpui::TestAppContext) {
        if !running_alone("show_and_continue") {
            return;
        }
        let calls = Calls::default();
        let tries = AtomicUsize::new(0);
        let core = core(&calls, &BOTH, move |_, p| {
            let fails = p["terminal"] == "t5" && tries.fetch_add(1, Ordering::SeqCst) == 0;
            Some(if fails { Err(json!({ "message": r"C:\gone is no folder" })) } else { Ok(Value::Null) })
        });
        // A tab added behind goes right after the shown one: this makes tb1 to tb6 in order.
        let (view, cx) = open(cx, core, &[("sp1", &[1]), ("sp1", &[6]), ("sp1", &[5]), ("sp1", &[4]), ("sp1", &[3]), ("sp1", &[2])]);
        let six: Vec<Value> = (1..=6).map(|n| sleeping(&format!("t{n}"))).collect();
        list(&view, &six, cx);
        assert_eq!(wakes(&calls), ["t1", "t2", "t3"]);
        calls.lock().unwrap().clear();
        let card = |addr: &str, cx: &mut gpui::VisualTestContext| view.update(cx, |this, _| this.asleep_card(addr)).expect("a card");
        assert!(!card("t4", cx).waking && card("t4", cx).error.is_none());

        for tab in ["tb4", "tb1", "tb4"] {
            run(&view, "tab.select", json!({ "id": tab }), true, cx);
        }
        assert_eq!(wakes(&calls), ["t4"], "that one alone, and once");
        assert!(card("t4", cx).waking);

        // The start fails: the card says why, and nothing tries again by itself.
        run(&view, "tab.select", json!({ "id": "tb5" }), true, cx);
        assert_eq!(wakes(&calls), ["t4", "t5"]);
        let failed = card("t5", cx);
        assert!(!failed.waking && failed.error.as_deref().is_some_and(|e| e.contains(r"C:\gone is no folder")), "{:?}", failed.error);
        list(&view, &six, cx);
        assert!(card("t5", cx).error.is_some());
        keys("a", cx);
        keys("shift-enter", cx);
        assert_eq!(wakes(&calls), ["t4", "t5"], "typing does not start it");
        keys("enter", cx);
        assert_eq!(wakes(&calls), ["t4", "t5", "t5"]);
        assert!(card("t5", cx).waking && card("t5", cx).error.is_none());
        keys("enter", cx);
        assert_eq!(wakes(&calls), ["t4", "t5", "t5"], "it is starting already");

        // Awake: the card goes, and nothing is left behind for the next sleep.
        let mut woken = six.clone();
        woken[4] = awake("t5", json!(["bash"]));
        list(&view, &woken, cx);
        view.update(cx, |this, _| {
            assert!(this.asleep_card("t5").is_none());
            assert!(!this.sleep.waking.contains("t5") && this.sleep.errors.is_empty());
        });
    }

    #[test]
    fn the_card_names_the_terminal_its_folder_and_what_comes_back() {
        in_own_process("card_text");
    }

    #[gpui::test]
    fn card_text(cx: &mut gpui::TestAppContext) {
        if !running_alone("card_text") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        let folder = r"C:\Users\me\my app";
        let mut t1 = awake("t1", json!(["claude"]));
        t1["foreground"] = json!({ "argv": ["claude"], "cwd": folder });
        list(&view, &[t1], cx);
        // Asleep it runs nowhere: the core still knows only the folder it was started in.
        let mut t1 = sleeping("t1");
        t1["cwd"] = json!("/started/here");
        list(&view, std::slice::from_ref(&t1), cx);
        view.update_in(cx, |this, window, cx| this.terminal_ended("p1", window, cx));
        view.update(cx, |this, _| assert!(this.model.pane_of("t1").is_some(), "asleep, it keeps its pane"));
        // As after a start: only the pane remembers.
        view.update(cx, |this, _| (this.cwds, this.folders_checked) = Default::default());
        list(&view, std::slice::from_ref(&t1), cx);

        let agent = json!({ "name": "Claude Code", "agent": true, "shell": false });
        let (resumes, shell) = ("Continues your Claude Code conversation", "Opens a shell in this folder");
        for (record, name, comes_back) in [
            (json!({ "asleep": true, "program": agent, "labels": { "h0x.session": "claude:a1", "h0x.name": "docs" }, "title": "x" }), "docs", resumes),
            (json!({ "asleep": true, "program": agent, "labels": {}, "report": { "app": "claude" }, "title": "fix it" }), "fix it", resumes),
            (json!({ "asleep": true, "program": agent, "labels": { "h0x.session": "claude:a1", "h0x.resume": "off" } }), "Claude Code", shell),
            (json!({ "asleep": true, "program": agent, "labels": {}, "report": null, "title": "" }), "Claude Code", shell),
            (json!({ "asleep": true, "program": { "name": "bash", "shell": true }, "labels": {} }), "bash", shell),
            (json!({ "asleep": true }), "t1", shell),
        ] {
            let card = view.update(cx, |this, _| {
                this.live.insert("t1".into(), record.clone());
                this.asleep_card("t1").unwrap()
            });
            assert_eq!((card.name.as_str(), card.folder.as_str(), card.comes_back.as_str()), (name, folder, comes_back), "{record}");
        }
        assert!(view.update(cx, |this, _| this.asleep_card("gone").is_none()));
    }

    #[test]
    fn lists_say_asleep_for_a_tab_or_space_only_when_all_of_it_sleeps() {
        in_own_process("asleep_lists");
    }

    #[gpui::test]
    fn asleep_lists(cx: &mut gpui::TestAppContext) {
        if !running_alone("asleep_lists") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1, 2]), ("sp1", &[3]), ("sp2", &[4]), ("sp2", &[5, 6])]);
        let lists = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..2 {
                cx.update(|window, cx| window.draw(cx).clear(cx));
                cx.run_until_parked();
            }
            crate::mods::shared("probe.lists").expect("the mod has drawn")
        };
        let mut agent = sleeping("t3");
        agent["labels"]["h0x.agent"] = json!("claude");
        let mut rest = vec![sleeping("t4"), sleeping("t5"), sleeping("t6")];
        let mut records = vec![awake("t1", json!(["bash"])), sleeping("t2"), agent];
        records.append(&mut rest);
        list(&view, &records, cx);
        assert_eq!(lists(cx), json!({ "spaces": ["sp2"], "tabs": ["tb3", "tb4", "tb5"], "agents": [["t3", "idle", true]] }));
        // One wakes: its tab and its space are awake again.
        records[5] = awake("t6", json!(["bash"]));
        records[2]["asleep"] = json!(false);
        records[2]["status"] = json!({ "state": "working", "app": "claude" });
        list(&view, &records, cx);
        assert_eq!(lists(cx), json!({ "spaces": [], "tabs": ["tb4"], "agents": [["t3", "working", false]] }));
    }

    #[test]
    fn the_use_order_is_saved_newest_first_and_never_before_the_terminals_are_known() {
        in_own_process("save_use");
    }

    #[gpui::test]
    fn save_use(cx: &mut gpui::TestAppContext) {
        if !running_alone("save_use") {
            return;
        }
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1]), ("sp1", &[2]), ("sp1", &[3]), ("sp1", &[4])]);
        let used = file("used.json");
        let before = r#"["t4","gone","t3"]"#;
        std::fs::write(&used, before).unwrap();
        view.update(cx, |this, _| this.save_use_order());
        assert_eq!(std::fs::read_to_string(&used).unwrap(), before, "closed before the first listing");
        list(&view, &(1..=4).map(|n| awake(&format!("t{n}"), json!(["bash"]))).collect::<Vec<_>>(), cx);
        for tab in ["tb3", "tb2"] {
            run(&view, "tab.select", json!({ "id": tab }), true, cx);
        }
        view.update(cx, |this, _| this.save_use_order());
        let saved: Vec<String> = serde_json::from_str(&std::fs::read_to_string(&used).unwrap()).unwrap();
        assert_eq!(saved, ["t2", "t3", "t1", "t4"], "this run's, then the last run's, without the gone one");
    }

    #[test]
    fn the_question_counts_an_idle_agent_whose_sub_agent_still_works() {
        let now = crate::model::now_ms();
        let record = |rest: Value| {
            let mut rec = json!({ "program": { "agent": true }, "status": "idle", "status_ms": now, "records": { "a": { "state": "working" } } });
            rec.as_object_mut().unwrap().extend(rest.as_object().unwrap().clone());
            rec
        };
        for (what, addr, rest, agents) in [
            ("a sub-agent at work", "t1", json!({}), 1),
            ("one of two", "t1", json!({ "records": { "a": { "state": "done" }, "b": { "state": "working" } } }), 1),
            ("both at work", "t1", json!({ "status": "working" }), 1),
            ("just below the limit", "t1", json!({ "status_ms": now - 29 * 60_000 }), 1),
            ("left by a crash", "t1", json!({ "status_ms": now - 31 * 60_000 }), 0),
            ("its time is not known", "t1", json!({ "status_ms": null }), 0),
            ("done", "t1", json!({ "records": { "a": { "state": "done" } } }), 0),
            ("no records", "t1", json!({ "records": null }), 0),
            ("empty records", "t1", json!({ "records": {} }), 0),
            ("odd records", "t1", json!({ "records": ["working"] }), 0),
            ("asleep", "t1", json!({ "asleep": true }), 0),
            ("another computer's", "mac/t1", json!({}), 0),
            ("no agent", "t1", json!({ "program": { "shell": true } }), 0),
        ] {
            let live: HashMap<String, Value> = [(addr.to_owned(), record(rest))].into();
            assert_eq!(open_terminals(&live).agents, agents, "{what}");
        }
    }

    #[test]
    fn closing_with_nothing_open_stops_the_memory_engine_too() {
        in_own_process("close_memory_nothing_open");
    }

    #[gpui::test]
    fn close_memory_nothing_open(cx: &mut gpui::TestAppContext) {
        if !running_alone("close_memory_nothing_open") {
            return;
        }
        // Before the window, which would make the real one.
        let engine = crate::memory::tests::Stand::of_this_process("closing-empty", cx);
        let calls = Calls::default();
        let (view, cx) = open(cx, core(&calls, &BOTH, yes), &[("sp1", &[1])]);
        run(&view, "app.quit", json!({}), true, cx);
        assert!(engine.calls().is_empty(), "nothing is listed yet: terminals may run");
        for records in [vec![], vec![sleeping("t1")], vec![awake("mac/t2", json!(["claude"]))]] {
            view.update(cx, |this, _| this.sleep = State::default());
            list(&view, &records, cx);
            run(&view, "app.quit", json!({}), true, cx);
            let (mut noted, started) = (Vec::new(), Instant::now());
            while noted.is_empty() && started.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(20));
                cx.run_until_parked();
                noted = engine.calls();
            }
            assert_eq!(noted, ["stop"], "{records:?}");
            assert!(asked(&view, cx).is_none());
            engine.takes_mark();
        }
        assert!(named(&calls, "terminal.sleep").is_empty());
    }
}
