//! The local core keeps the blocker's switch and decisions (`extensions.watch`). The app holds the
//! latest of what it keeps, to give a restarted core, and what was changed outside the app.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use serde_json::{Value, json};

use crate::core_link::Core;

const EVERY: Duration = Duration::from_secs(5);

struct State {
    last: Value,
    changed: Value,
    wake: Option<mpsc::Sender<()>>,
    /// Counts the links: an answer of an older one is not used.
    link: u64,
}

static STATE: Mutex<State> = Mutex::new(State { last: Value::Null, changed: Value::Null, wake: None, link: 0 });

/// Once for each link to the local core. Its thread ends when the link is lost or a newer one starts.
pub fn start(core: &Arc<Core>) {
    let (wake, woken) = mpsc::channel();
    let link = {
        let mut state = STATE.lock().unwrap();
        state.link += 1;
        state.link
    };
    if !core.hello["methods"].as_array().is_some_and(|all| all.iter().any(|m| m == "extensions.watch")) {
        let mut state = STATE.lock().unwrap();
        (state.changed, state.wake) = (Value::Null, None);
        return;
    }
    STATE.lock().unwrap().wake = Some(wake);
    let core = Arc::downgrade(core);
    std::thread::spawn(move || {
        let mut seen = Value::Null;
        while let Some(core) = core.upgrade().filter(|core| !core.is_lost()) {
            let params = match (&seen, &STATE.lock().unwrap().last) {
                (Value::Null, Value::Null) => json!({}),
                (Value::Null, last) => json!({ "last": last }),
                (seen, _) => json!({ "seen": seen }),
            };
            if let Ok(answer) = core.call("extensions.watch", params) {
                let mut state = STATE.lock().unwrap();
                if state.link != link {
                    break;
                }
                seen = answer.get("seen").cloned().unwrap_or_default();
                if !answer["last"].is_null() {
                    state.last = answer["last"].clone();
                }
                state.changed = answer["changed"].clone();
            }
            drop(core);
            if woken.recv_timeout(EVERY) == Err(mpsc::RecvTimeoutError::Disconnected) {
                break;
            }
        }
    });
}

/// Look again at once: the person has just decided something.
pub fn look() {
    if let Some(wake) = &STATE.lock().unwrap().wake {
        let _ = wake.send(());
    }
}

/// The unanswered change made outside the app, or null.
pub fn changed() -> Value {
    STATE.lock().unwrap().changed.clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// Each test has a process of its own: every window opened by another test starts a watch too.
    /// True in that process.
    fn alone(name: &str) -> bool {
        const CHILD: &str = "H0X_ADE_TEST_BLOCKER_WATCH";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = std::env::temp_dir().join(format!("h0x-blocker-watch-{}", std::process::id()));
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("blocker_watch::tests::{name}"), "--nocapture"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    type Asked = Arc<Mutex<Vec<Value>>>;

    /// A link whose core knows the watch, and the parameters of each call; `answer` gets the number of the call, from 0.
    fn link(answer: impl Fn(usize) -> Result<Value, Value> + Send + 'static) -> (Arc<Core>, Asked) {
        let asked = Asked::default();
        let calls = asked.clone();
        let core = crate::core_link::answering(move |method, params| {
            assert_eq!(method, "extensions.watch");
            let n = {
                let mut calls = calls.lock().unwrap();
                calls.push(params.clone());
                calls.len() - 1
            };
            Some(answer(n))
        });
        let mut core = Arc::into_inner(core).unwrap();
        core.hello = json!({"methods": ["terminal.list", "extensions.watch"]});
        (Arc::new(core), asked)
    }

    /// Less than `EVERY`, so what comes in this time did not wait for the next turn.
    fn soon(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(4), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn count(asked: &Asked) -> usize {
        asked.lock().unwrap().len()
    }

    fn change(time: u64) -> Value {
        json!({"off": false, "items": ["notes"], "more": 0, "time": time})
    }

    #[test]
    fn a_core_without_the_watch_is_not_asked_and_has_no_change() {
        if !alone("a_core_without_the_watch_is_not_asked_and_has_no_change") {
            return;
        }
        assert_eq!(changed(), Value::Null);
        look();
        for hello in [Value::Null, json!({}), json!({"methods": null}), json!({"methods": "extensions.watch"}), json!({"methods": []}), json!({"methods": ["extensions.watched", "extensions.list"]})] {
            let (known, _) = link(|_| Ok(json!({"seen": "s1", "last": {"n": 1}, "changed": change(1)})));
            start(&known);
            soon("the change of a core with the watch", || changed() == change(1));
            let (old, asked) = link(|_| Ok(json!({"seen": "s2"})));
            let mut old = Arc::into_inner(old).unwrap();
            old.hello = hello.clone();
            let old = Arc::new(old);
            start(&old);
            assert_eq!(changed(), Value::Null, "{hello}");
            look();
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!((count(&asked), changed()), (0, Value::Null), "{hello}");
        }
    }

    #[test]
    fn a_link_first_gives_the_last_that_is_known_and_then_only_what_it_has_seen() {
        if !alone("a_link_first_gives_the_last_that_is_known_and_then_only_what_it_has_seen") {
            return;
        }
        // As the core does: `last` only when it changed.
        let (first, asked) = link(|n| Ok(match n {
            0 => json!({"seen": "s1", "last": {"n": 1}}),
            1 => json!({"seen": "s1"}),
            _ => json!({"seen": "s2", "last": {"n": 2}, "changed": change(5)}),
        }));
        start(&first);
        for n in 1..=3 {
            soon("the first call, and one at once after each look", || count(&asked) == n);
            if n < 3 {
                // Its answer is known before the next one is asked for.
                soon("the first `last`", || STATE.lock().unwrap().last == json!({"n": 1}));
                std::thread::sleep(Duration::from_millis(50));
                look();
            }
        }
        soon("the change", || changed() == change(5));
        assert_eq!(*asked.lock().unwrap(), [json!({}), json!({"seen": "s1"}), json!({"seen": "s1"})]);
        drop(first);
        // Two more cores, one after the other: the same `last`, and the change has the same time.
        for round in 0..2 {
            let (next, asked) = link(|_| Ok(json!({"seen": "s2", "changed": change(5)})));
            start(&next);
            assert_eq!(changed(), change(5), "{round}: no gap while the new core is asked");
            soon("the first call of a new link", || count(&asked) == 1);
            std::thread::sleep(Duration::from_millis(50));
            look();
            soon("its second call", || count(&asked) == 2);
            assert_eq!(*asked.lock().unwrap(), [json!({"last": {"n": 2}}), json!({"seen": "s2"})], "{round}");
            assert_eq!(changed(), change(5), "{round}");
        }
        // Answered: nothing is open any more.
        let (answered, _) = link(|_| Ok(json!({"seen": "s3"})));
        start(&answered);
        soon("no change any more", || changed().is_null());
    }

    #[test]
    fn an_error_leaves_what_is_known_and_the_next_call_asks_the_same() {
        if !alone("an_error_leaves_what_is_known_and_the_next_call_asks_the_same") {
            return;
        }
        let fails = || Err(json!({"code": -32000, "message": "busy"}));
        let (first, asked) = link(move |n| if n == 0 { Ok(json!({"seen": "s1", "last": {"n": 1}, "changed": change(1)})) } else { fails() });
        start(&first);
        soon("the first answer", || changed() == change(1));
        for n in 2..=3 {
            std::thread::sleep(Duration::from_millis(50));
            look();
            soon("a call", || count(&asked) == n);
        }
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!((changed(), STATE.lock().unwrap().last.clone()), (change(1), json!({"n": 1})));
        assert_eq!(asked.lock().unwrap()[1..], [json!({"seen": "s1"}), json!({"seen": "s1"})]);
        // A new core that fails first has not got the `last` yet.
        let (next, asked) = link(move |n| if n == 0 { fails() } else { Ok(json!({"seen": "s2"})) });
        start(&next);
        soon("the first call", || count(&asked) == 1);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(changed(), change(1));
        look();
        soon("the second call", || count(&asked) == 2);
        assert_eq!(*asked.lock().unwrap(), [json!({"last": {"n": 1}}), json!({"last": {"n": 1}})]);
    }

    #[test]
    fn a_watch_ends_with_its_link_and_a_newer_link_takes_its_place() {
        if !alone("a_watch_ends_with_its_link_and_a_newer_link_takes_its_place") {
            return;
        }
        let (old, old_asked) = link(|_| Ok(json!({"seen": "s1", "last": {"n": 1}})));
        start(&old);
        soon("the first call", || count(&old_asked) == 1);
        let (new, new_asked) = link(|_| Ok(json!({"seen": "s2"})));
        start(&new);
        for n in 1..=3 {
            soon("the newer link is asked", || count(&new_asked) == n);
            std::thread::sleep(Duration::from_millis(50));
            look();
        }
        soon("one more", || count(&new_asked) == 4);
        assert_eq!(count(&old_asked), 1, "the older link is asked no more, although it is still there");
        drop(new);
        look();
        soon("the watch ended", || STATE.lock().unwrap().wake.as_ref().is_none_or(|wake| wake.send(()).is_err()));
        look();
        assert_eq!((count(&old_asked), count(&new_asked)), (1, 4));
        assert_eq!(STATE.lock().unwrap().last, json!({"n": 1}), "kept for the next core");
    }

    // The core before a restart answers late: what it says is older than what the new one said.
    #[test]
    fn a_late_answer_of_an_older_link_replaces_nothing() {
        if !alone("a_late_answer_of_an_older_link_replaces_nothing") {
            return;
        }
        let (go, wait) = mpsc::channel::<()>();
        let (old, old_asked) = link(move |_| {
            let _ = wait.recv();
            Ok(json!({"seen": "s1", "last": {"n": 1}, "changed": change(1)}))
        });
        start(&old);
        soon("the older link is asked", || count(&old_asked) == 1);
        let (new, _) = link(|_| Ok(json!({"seen": "s2", "last": {"n": 2}, "changed": change(2)})));
        start(&new);
        soon("the newer link answered", || changed() == change(2));
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!((changed(), STATE.lock().unwrap().last.clone()), (change(2), json!({"n": 2})));
    }
}
