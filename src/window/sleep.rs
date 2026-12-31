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
    for (_, rec) in live.iter().filter(|(a, r)| !a.contains('/') && !is_asleep(r)) {
        open.terminals += 1;
        let agent = rec["program"]["agent"] == true;
        if agent && rec["status"] == "working" {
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
        // The layout is saved while its terminals still run.
        self.drain_documents(window, cx);
        cx.notify();
        let core = self.core.clone();
        cx.spawn(async move |this, cx| {
            let slept = cx.background_executor().spawn(async move { core.call_timeout("terminal.sleep", json!({}), SLEEP_WAIT) }).await;
            if let Err(e) = slept {
                tracing::warn!("terminals not put to sleep: {e:#}");
            }
            let _ = this.update(cx, |this, cx| {
                this.sleep.leaving = Leaving::Done;
                cx.quit();
            });
        })
        .detach();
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
    use super::{HashMap, Open, Value, can_sleep, first_to_wake, json, open_terminals, question};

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
}
