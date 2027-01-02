//! At app start, brings back the phone panel and the Telegram bot switched on in Settings > Remote.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Value, json};

use crate::mods;

// The keys frame/settings writes to shared.json.
const WEB_ON: &str = "remote.web_on";
const BOT_ON: &str = "remote.bot_on";
const WEB_FAILED: &str = "remote.web_failed";
const BOT_FAILED: &str = "remote.bot_failed";

type Run = (i32, String, String);

// shared.json is read per thread: the waiting thread only sees that the panel's key was written.
static WEB_WRITES: AtomicU64 = AtomicU64::new(0);

// Seconds between tries of a panel that found no network: about 45 minutes in all.
const PAUSES: [u64; 8] = [10, 20, 40, 80, 160, 320, 640, 1280];

pub(crate) fn written(key: &str) {
    if key == WEB_ON {
        WEB_WRITES.fetch_add(1, Ordering::Relaxed);
    }
}

struct Bridge {
    on: &'static str,
    failed: &'static str,
    name: &'static str,
    label: &'static str,
    /// The word after `bridge`, and what follows it.
    sub: &'static str,
    options: Vec<String>,
    /// The answering core's version, for the bridge's label.
    core: Option<String>,
}

pub fn restore(core: Arc<crate::core_link::Core>, cx: &mut gpui::App) {
    for key in [WEB_FAILED, BOT_FAILED] {
        if mods::shared(key).is_some_and(|v| !v.is_null()) {
            mods::set_shared(key.into(), Value::Null);
        }
    }
    // A bridge of an older app is not remembered, so this comes before the return below.
    let link = core.clone();
    std::thread::spawn(move || tell_old(link));
    let bridges = wanted(mods::shared(WEB_ON).as_ref(), mods::shared(BOT_ON).as_ref());
    if bridges.is_empty() {
        return;
    }
    let signed_in = crate::auth::signed_in();
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let version = version(&core);
        let bridges = bridges.into_iter().map(|b| Bridge { core: version.clone(), ..b }).collect();
        let terminals = || core.call("terminal.list", json!({})).map_err(|e| format!("{e:#}"));
        let cli = |args: &[String]| mods::run_blocking("h0x-core", args, None, mods::EXEC_LIMIT);
        let _ = tx.send_blocking(start(bridges, signed_in, terminals, cli, std::thread::sleep));
    });
    cx.spawn(async move |cx| {
        let Ok(failed) = rx.recv().await else { return };
        let _ = cx.update(move |_| report(failed));
    })
    .detach();
}

fn version(core: &crate::core_link::Core) -> Option<String> {
    let status = core.call("server.status", json!({})).ok()?;
    Some(status["version"].as_str()?.trim_start_matches("h0x-core ").to_owned())
}

/// A bridge of ours that another core version started still runs the old code. One typed in by hand has no label.
fn old_bridge(list: &Value, version: &str) -> bool {
    let ours = |t: &Value, kind: &str, sub: &str| t["name"] == format!("h0x-bridge-{kind}") && t["labels"]["h0x-bridge"] == kind && runs(t, sub);
    all(list).any(|t| t["labels"]["h0x-bridge-core"] != version && (ours(t, "web", "web") || ours(t, "telegram", "run")))
}

/// Says so, once per core version; kills and starts nothing. Blocks.
pub(crate) fn tell_old(core: Arc<crate::core_link::Core>) {
    let Some(version) = version(&core).filter(|v| !crate::update::newer(crate::core_link::core_min(), v)) else { return };
    if core.call("terminal.list", json!({})).is_ok_and(|list| old_bridge(&list, &version)) {
        crate::update::phone_is_old(&version);
    }
}

fn report(failed: Vec<(Bridge, String)>) {
    let mut reasons: Vec<String> = Vec::new();
    for (bridge, why) in failed {
        // Stopped by the person in the meantime.
        if mods::shared(bridge.on).is_none_or(|v| v.is_null()) {
            continue;
        }
        mods::set_shared(bridge.failed.into(), json!(why));
        // A refused token never works by itself: remembered, it would fail at every app start.
        if bridge.sub == "run" && why.contains("Telegram refused the bot token") {
            mods::set_shared(bridge.on.into(), Value::Null);
        }
        if !reasons.contains(&why) {
            reasons.push(why);
        }
    }
    if reasons.is_empty() {
        return;
    }
    let note = json!({ "title": "Phone access could not start again.", "body": reasons.join("\n"), "level": "error" });
    mods::request(mods::Request::OpenOverlay { id: mods::new_overlay_id(), spec: json!({ "kind": "toast", "notification": note }) });
}

fn wanted(web: Option<&Value>, bot: Option<&Value>) -> Vec<Bridge> {
    let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
    let mut bridges = Vec::new();
    // Any mod can write shared.json: a value that reads as a flag is refused.
    let text = |key: &str| web.and_then(|w| w[key].as_str()).filter(|v| !v.is_empty() && !v.starts_with('-'));
    let options = match text("way") {
        Some("lan") => Some(words(&["--json", "--lan"])),
        Some("tailscale") => Some(words(&["--json", "--tailscale"])),
        Some("tunnel") => Some(words(&["--json", "--tunnel", "--for", "1440", "--yes"])),
        Some("vps") => text("via").zip(text("host")).map(|(via, host)| words(&["--json", "--via", via, "--public-host", host])),
        _ => None,
    };
    if let Some(options) = options {
        bridges.push(Bridge { on: WEB_ON, failed: WEB_FAILED, name: "h0x-bridge-web", label: "h0x-bridge=web", sub: "web", options, core: None });
    }
    if bot == Some(&Value::Bool(true)) {
        bridges.push(Bridge { on: BOT_ON, failed: BOT_FAILED, name: "h0x-bridge-telegram", label: "h0x-bridge=telegram", sub: "run", options: Vec::new(), core: None });
    }
    bridges
}

/// Starts what is allowed and not running, a panel without a network again later; returns what failed and why.
/// Blocks until then.
fn start(
    bridges: Vec<Bridge>,
    signed_in: bool,
    terminals: impl Fn() -> Result<Value, String>,
    core: impl Fn(&[String]) -> Result<Run, String>,
    sleep: impl Fn(Duration),
) -> Vec<(Bridge, String)> {
    let writes = WEB_WRITES.load(Ordering::Relaxed);
    let decided = || WEB_WRITES.load(Ordering::Relaxed) != writes;
    let mut failed = start_once(bridges, signed_in, &terminals, &core, &sleep);
    for pause in PAUSES {
        let (again, other): (Vec<_>, Vec<_>) = failed.into_iter().partition(|(b, why)| b.sub == "web" && no_network(why));
        failed = other;
        if again.is_empty() {
            break;
        }
        for _ in 0..pause {
            if decided() {
                break;
            }
            sleep(Duration::from_secs(1));
        }
        if decided() {
            break;
        }
        failed.extend(start_once(again.into_iter().map(|(b, _)| b).collect(), signed_in, &terminals, &core, &sleep));
    }
    failed
}

// The core's words for a network that is not up yet.
fn no_network(why: &str) -> bool {
    why.contains("no network found") || why.contains("Tailscale isn't connected")
}

fn start_once(
    bridges: Vec<Bridge>,
    signed_in: bool,
    terminals: impl Fn() -> Result<Value, String>,
    core: impl Fn(&[String]) -> Result<Run, String>,
    sleep: impl Fn(Duration),
) -> Vec<(Bridge, String)> {
    let say = |words: &[&str]| core(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
    let status = say(&["bridge", "ls", "--json"]).and_then(|(code, out, err)| {
        if code != 0 {
            return Err(last_error(&format!("{out}\n{err}")));
        }
        serde_json::from_str::<Value>(&out).map_err(|_| "Couldn't read remote control.".to_owned())
    });
    let (status, list) = match (status, terminals()) {
        (Ok(status), Ok(list)) => (status, list),
        (Err(why), _) | (_, Err(why)) => return bridges.into_iter().map(|b| (b, why.clone())).collect(),
    };
    if status["locked"] == true {
        return Vec::new();
    }
    let (mut failed, mut started) = (Vec::new(), Vec::new());
    for bridge in bridges {
        if bridge.sub == "run" && status["telegram_token"] != "set" {
            continue;
        }
        let mut args: Vec<String> = ["run", "--bg", "--no-parent", "--outlive-parent", "--name", bridge.name, "--label", bridge.label].map(String::from).to_vec();
        if let Some(version) = &bridge.core {
            args.extend(["--label".to_owned(), format!("h0x-bridge-core={version}")]);
        }
        args.extend(["--", "h0x-core", "bridge", bridge.sub].map(String::from));
        args.extend(bridge.options.iter().cloned());
        if mods::pairing_gate(&args, signed_in).is_err() {
            continue;
        }
        let ask = || say(&["bridge", "pair", "--transport", "web", "--link", "--json"]);
        // Such a panel runs on and never lets a phone in again.
        let over = bridge.sub == "web"
            && named(&list, bridge.name).is_some_and(|t| runs(t, "web") && tunnels(t))
            && ask().is_ok_and(|(code, _, err)| code != 0 && tunnel_over(&err));
        if !over {
            if all(&list).any(|t| runs(t, bridge.sub)) {
                continue;
            }
            // A panel started outside this core's terminals answers this.
            if bridge.sub == "web"
                && ask().is_ok_and(|(code, _, err)| {
                    code == 0 || matches!(error_kind(&err).as_deref(), Some("starting" | "tunnel" | "old_panel" | "panel_moved" | "tailscale"))
                })
            {
                continue;
            }
        }
        if named(&list, bridge.name).is_some() {
            let _ = say(&["kill", bridge.name]);
            let _ = say(&["rm", bridge.name]);
        }
        match core(&args) {
            Ok((0, ..)) => started.push(bridge),
            // Another window or app started it just now.
            Ok((_, _, err)) if error_kind(&err).as_deref() == Some("name_taken") => {}
            Ok((_, out, err)) => failed.push((bridge, last_error(&format!("{out}\n{err}")))),
            Err(why) => failed.push((bridge, why)),
        }
    }
    // A bridge that cannot work ends soon after its start, and says why on its screen.
    for _ in 0..30 {
        if started.is_empty() {
            break;
        }
        sleep(Duration::from_secs(1));
        let Ok(list) = terminals() else { continue };
        let (alive, ended): (Vec<Bridge>, Vec<Bridge>) = started.into_iter().partition(|b| named(&list, b.name).is_some());
        started = alive;
        for bridge in ended {
            let why = last_error(&say(&["read", bridge.name]).map(|r| r.1).unwrap_or_default());
            if !why.contains("already running") {
                failed.push((bridge, why));
            }
        }
    }
    failed
}

// The list also has connected computers' terminals, as "machine/t7": never this one's bridge.
fn all(list: &Value) -> impl Iterator<Item = &Value> {
    list["terminals"].as_array().into_iter().flatten().filter(|t| !t["address"].as_str().is_some_and(|a| a.contains('/')))
}

fn named<'a>(list: &'a Value, name: &str) -> Option<&'a Value> {
    all(list).find(|t| t["name"] == name && t["state"] != "finished")
}

fn tunnels(terminal: &Value) -> bool {
    [&terminal["argv"], &terminal["foreground"]["argv"]].into_iter().any(|argv| argv.as_array().is_some_and(|a| a.iter().any(|w| w == "--tunnel")))
}

// The core tries a failed tunnel again by itself, but not after its time limit or a lock.
fn tunnel_over(error: &str) -> bool {
    error_value(error).is_some_and(|v| {
        let why = v["error"]["message"].as_str().unwrap_or_default();
        v["error"]["kind"] == "tunnel" && ["its time is up", "remote control is locked", "a lock stopped it"].iter().any(|end| why.contains(end))
    })
}

/// Whether `h0x-core bridge <sub>` runs in this terminal, as its program or typed into its shell.
fn runs(terminal: &Value, sub: &str) -> bool {
    if terminal["state"] == "finished" || terminal["asleep"] == true {
        return false;
    }
    [&terminal["argv"], &terminal["foreground"]["argv"]].into_iter().any(|argv| {
        let mut words = argv.as_array().into_iter().flatten().filter_map(Value::as_str);
        let program = words.next().and_then(|p| p.rsplit(['/', '\\']).next()).unwrap_or_default().to_ascii_lowercase();
        let mut words = words.filter(|w| !w.starts_with('-'));
        matches!(program.as_str(), "h0x-core" | "h0x-core.exe") && words.next() == Some("bridge") && words.next() == Some(sub)
    })
}

/// The `{"error": ...}` a `--json` command printed last, whatever the screen wrapped.
fn error_value(text: &str) -> Option<Value> {
    let flat: String = text.lines().collect();
    let at = flat.rfind("{\"error\":")?;
    serde_json::Deserializer::from_str(&flat[at..]).into_iter::<Value>().next()?.ok()
}

fn error_kind(text: &str) -> Option<String> {
    error_value(text)?["error"]["kind"].as_str().map(str::to_owned)
}

/// The last error printed, without its links.
fn last_error(text: &str) -> String {
    let why = error_value(text)
        .and_then(|v| v["error"]["message"].as_str().map(str::to_owned))
        .or_else(|| text.lines().rev().find_map(|l| l.strip_prefix("error: ").map(str::to_owned)))
        .unwrap_or_else(|| "It ended right after starting.".to_owned());
    why.split(' ').map(|w| if w.contains("://") { "(link)" } else { w }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    const WEB: &str = "h0x-bridge-web";
    const BOT: &str = "h0x-bridge-telegram";
    const RUN_WEB: &str = "run --bg --no-parent --outlive-parent --name h0x-bridge-web ";
    const RUN_BOT: &str = "run --bg --no-parent --outlive-parent --name h0x-bridge-telegram ";
    const ASK: &str = "bridge pair --transport web --link --json";

    const NONE: [(&str, String); 0] = [];

    type Answer = Result<Run, String>;

    fn prints(stdout: &str) -> Answer {
        Ok((0, stdout.into(), String::new()))
    }

    fn refuses(kind: &str, message: &str) -> Answer {
        Ok((1, String::new(), json!({"error": {"kind": kind, "message": message, "hint": ""}}).to_string()))
    }

    fn list(terminals: &[Value]) -> Result<Value, String> {
        Ok(json!({ "terminals": terminals }))
    }

    fn terminal(name: &str, argv: &[&str]) -> Value {
        json!({"address": "t1", "name": name, "state": "live", "argv": argv})
    }

    fn panel() -> Value {
        terminal(WEB, &["h0x-core", "bridge", "web", "--json", "--lan"])
    }

    fn bot() -> Value {
        terminal(BOT, &["h0x-core", "bridge", "run"])
    }

    /// A core that is never there: `answers` by the start of the command, `lists` for each look at the terminals (the last repeats).
    struct Fake {
        answers: Vec<(&'static str, Answer)>,
        lists: Vec<Result<Value, String>>,
        looks: Cell<usize>,
        calls: RefCell<Vec<Vec<String>>>,
        slept: RefCell<Vec<Duration>>,
    }

    impl Fake {
        fn new(answers: &[(&'static str, Answer)], lists: &[Result<Value, String>]) -> Self {
            Self { answers: answers.to_vec(), lists: lists.to_vec(), looks: Cell::new(0), calls: RefCell::default(), slept: RefCell::default() }
        }

        /// The bridges that failed, by name, with the reason.
        fn start(&self, bridges: Vec<Bridge>, signed_in: bool) -> Vec<(&'static str, String)> {
            let terminals = || {
                let look = self.looks.replace(self.looks.get() + 1);
                self.lists[look.min(self.lists.len() - 1)].clone()
            };
            let core = |args: &[String]| {
                self.calls.borrow_mut().push(args.to_vec());
                let line = args.join(" ");
                if let Some((_, answer)) = self.answers.iter().find(|(to, _)| line.starts_with(to)) {
                    return answer.clone();
                }
                match line.as_str() {
                    "bridge ls --json" => prints(r#"{"locked":false,"telegram_token":"set"}"#),
                    ASK => refuses("not_running", "No phone panel is running."),
                    _ => prints(""),
                }
            };
            let failed = super::start(bridges, signed_in, terminals, core, |d| self.slept.borrow_mut().push(d));
            failed.into_iter().map(|(b, why)| (b.name, why)).collect()
        }

        /// What was ended, removed and started, in order.
        fn acts(&self) -> Vec<String> {
            let calls = self.calls.borrow();
            let of = |a: &Vec<String>| match a[0].as_str() {
                "run" => Some(format!("run {}", a[5])),
                "kill" | "rm" => Some(a.join(" ")),
                _ => None,
            };
            calls.iter().filter_map(of).collect()
        }

        fn asked(&self, line: &str) -> usize {
            self.calls.borrow().iter().filter(|a| a.join(" ") == line).count()
        }
    }

    fn web() -> Vec<Bridge> {
        wanted(Some(&json!({"way": "lan"})), None)
    }

    fn both() -> Vec<Bridge> {
        wanted(Some(&json!({"way": "lan"})), Some(&json!(true)))
    }

    /// The start commands for what shared.json holds. Compared with the Start buttons in mods/render_tests.rs.
    pub(crate) fn started(web: Option<&Value>, bot_on: Option<&Value>) -> Vec<Vec<String>> {
        started_by(Some("0.1.5"), web, bot_on)
    }

    /// The same with the core at version `core`.
    pub(crate) fn started_by(core: Option<&str>, web: Option<&Value>, bot_on: Option<&Value>) -> Vec<Vec<String>> {
        let fake = Fake::new(&[], &[list(&[]), list(&[panel(), bot()])]);
        let bridges = wanted(web, bot_on).into_iter().map(|b| Bridge { core: core.map(String::from), ..b }).collect();
        assert_eq!(fake.start(bridges, true), NONE);
        fake.calls.take().into_iter().filter(|a| a[0] == "run").collect()
    }

    /// What is said about an ended bridge whose screen shows `screen`.
    pub(crate) fn why(screen: &str) -> String {
        last_error(screen)
    }

    // Reading a remembered value more loosely would put it on a command line.
    #[test]
    fn only_a_value_the_page_writes_starts_a_bridge_and_none_reads_as_a_flag() {
        let options = |v: &Value| wanted(Some(v), None).into_iter().map(|b| b.options).next();
        for odd in [
            json!(null), json!(true), json!(1), json!(""), json!("lan"), json!([]), json!(["lan"]), json!({}),
            json!({"way": null}), json!({"way": ""}), json!({"way": 1}), json!({"way": ["lan"]}), json!({"way": "LAN"}), json!({"way": "lan "}),
            json!({"way": "local"}), json!({"way": "--lan"}), json!({"way": "lan --yes"}), json!({"way": "../../x"}),
            json!({"way": "vps"}), json!({"way": "vps", "via": "mac"}), json!({"way": "vps", "host": "a.example.com"}),
            json!({"way": "vps", "via": "", "host": "a.example.com"}), json!({"way": "vps", "via": "mac", "host": ""}),
            json!({"way": "vps", "via": 7, "host": "a.example.com"}), json!({"way": "vps", "via": "mac", "host": {}}),
            json!({"way": "vps", "via": "--yes", "host": "a.example.com"}), json!({"way": "vps", "via": "mac", "host": "--tunnel"}),
            json!({"way": "vps", "via": "mac", "host": "-h"}),
        ] {
            assert_eq!(options(&odd), None, "{odd}");
        }
        for not_on in [json!(null), json!(false), json!(1), json!("true"), json!([true]), json!({"on": true})] {
            assert_eq!(wanted(None, Some(&not_on)).len(), 0, "{not_on}");
        }
        // A host is one argument, whole, whatever is in it; the core judges it.
        let long = "a".repeat(4096);
        for host in ["b\u{fc}ro.\u{4f8b}\u{3048}.jp", "a.example.com --tunnel --yes", "C:\\Users\\Ana\\host", long.as_str()] {
            let kept = json!({"way": "vps", "via": "my server", "host": host, "extra": "--yes"});
            assert_eq!(options(&kept).unwrap(), ["--json", "--via", "my server", "--public-host", host], "{host}");
        }
        assert_eq!(options(&json!({"way": "lan", "via": "--yes", "host": "-x"})).unwrap(), ["--json", "--lan"], "nothing it does not need is used");
    }

    // Renaming a key on one side only would forget every bridge silently.
    #[test]
    fn the_page_and_the_app_use_the_same_keys() {
        let page = include_str!("../defaults/frame/settings/main.js");
        for (name, key) in [("WEB_ON", WEB_ON), ("BOT_ON", BOT_ON), ("WEB_FAILED", WEB_FAILED), ("BOT_FAILED", BOT_FAILED)] {
            assert!(page.contains(&format!("const {name} = \"{key}\";")), "{name} is {key:?} here");
        }
    }

    // A second start, a missing end of the watch, or a wait without end would show here.
    #[test]
    fn both_bridges_start_once_and_the_watch_ends_after_thirty_seconds() {
        // The core does not answer now and then while it watches: that is no failure and no second start.
        for later in [vec![list(&[panel(), bot()])], vec![Err("busy".to_owned()), list(&[panel(), bot()])], vec![Err("gone".to_owned())]] {
            let fake = Fake::new(&[], &[vec![list(&[])], later].concat());
            assert_eq!(fake.start(both(), true), NONE);
            assert_eq!(fake.acts(), [format!("run {WEB}"), format!("run {BOT}")]);
            assert_eq!(*fake.slept.borrow(), vec![Duration::from_secs(1); 30]);
        }
        // Nothing started: nothing to watch.
        let fake = Fake::new(&[], &[list(&[panel(), bot()])]);
        assert_eq!((fake.start(both(), true), fake.acts(), fake.slept.borrow().len()), (vec![], vec![], 0));
    }

    // Matching by the terminal's name or its first program alone would start a second panel or bot.
    #[test]
    fn a_bridge_that_runs_in_any_terminal_here_is_not_started_again() {
        let typed = |argv: Value| json!({"address": "t9", "name": null, "state": "live", "argv": ["powershell.exe", "-NoLogo"], "foreground": {"pid": 7, "argv": argv}});
        let cases = [
            ("its own terminal", panel(), true),
            ("under another name", terminal("mine", &["/usr/local/bin/h0x-core", "--json", "bridge", "web"]), true),
            ("a windows path", terminal("mine", &["C:\\Program Files\\h0x\\H0X-Core.EXE", "bridge", "web", "--tunnel"]), true),
            ("typed in a shell", typed(json!(["h0x-core", "bridge", "web"])), true),
            ("a shell that shows another program", typed(json!(["vim", "bridge", "web"])), false),
            ("a shell at its prompt", typed(json!(null)), false),
            ("the other bridge", bot(), false),
            ("a question to the core", terminal("mine", &["h0x-core", "bridge", "pair", "web"]), false),
            ("a program that only looks like it", terminal("mine", &["not-h0x-core", "bridge", "web"]), false),
            ("no words", terminal("mine", &[]), false),
            ("asleep", json!({"name": "mine", "state": "live", "asleep": true, "argv": ["h0x-core", "bridge", "web"]}), false),
            ("finished", json!({"name": "mine", "state": "finished", "argv": ["h0x-core", "bridge", "web"]}), false),
        ];
        for (what, there, running) in cases {
            let fake = Fake::new(&[], &[list(std::slice::from_ref(&there)), list(&[there.clone(), panel()])]);
            assert_eq!(fake.start(web(), true), NONE, "{what}");
            let want = if running { vec![] } else { vec![format!("run {WEB}")] };
            assert_eq!(fake.acts(), want, "{what}");
        }
        let fake = Fake::new(&[], &[list(&[typed(json!(["h0x-core.exe", "bridge", "run"]))])]);
        assert_eq!(fake.start(wanted(None, Some(&json!(true))), true), NONE);
        assert!(fake.acts().is_empty(), "the bot, typed in a shell: {:?}", fake.acts());
    }

    // `terminal.list` also names the terminals of connected computers, as `machine/t7`.
    #[test]
    fn a_bridge_of_a_connected_computer_does_not_stand_for_this_ones() {
        let mut far = panel();
        far["address"] = json!("mac/t7");
        // It must not keep this one from starting.
        let fake = Fake::new(&[], &[list(&[far.clone()]), list(&[far.clone(), panel()])]);
        assert_eq!(fake.start(web(), true), NONE);
        assert_eq!(fake.acts(), [format!("run {WEB}")], "this computer's panel starts");
        // Nor hide that this one ended.
        let fake = Fake::new(&[("read", refuses("port", "Port 8377 is used."))], &[list(&[]), list(&[far])]);
        assert_eq!(fake.start(web(), true).len(), 1, "this computer's panel ended");
    }

    // A panel in another program's terminal is not in the list; only its own answer tells.
    #[test]
    fn a_panel_outside_the_app_is_not_started_again() {
        for (what, answer, running) in [
            ("a link", prints(r#"{"link":"http://10.0.0.2/#pair=AB"}"#), true),
            ("its tunnel starts", refuses("starting", "The tunnel is still starting."), true),
            ("its tunnel failed", refuses("tunnel", "The tunnel is not running."), true),
            ("an old panel", refuses("old_panel", "The running panel is older than this."), true),
            ("no panel", refuses("not_running", "No phone panel is running."), false),
            ("an old core", Ok((2, String::new(), "error: unexpected argument '--link' found".into())), false),
            ("no answer", Err("took longer than 30 s".into()), false),
        ] {
            let fake = Fake::new(&[(ASK, answer)], &[list(&[]), list(&[panel()])]);
            assert_eq!(fake.start(web(), true), NONE, "{what}");
            assert_eq!(fake.acts().is_empty(), running, "{what}: {:?}", fake.acts());
        }
        // Another window was faster by a moment.
        for (run, bridges) in [(RUN_WEB, web()), (RUN_BOT, wanted(None, Some(&json!(true))))] {
            let fake = Fake::new(&[(run, refuses("name_taken", "a live terminal is already named so"))], &[list(&[])]);
            assert_eq!(fake.start(bridges, true), NONE, "{run}");
            assert_eq!((fake.acts().len(), fake.slept.borrow().len()), (1, 0), "{run}");
        }
    }

    #[test]
    fn locked_signed_out_or_without_a_token_nothing_forbidden_starts() {
        let run = |name: &str| format!("run {name}");
        for (what, status, signed_in, want) in [
            ("locked", r#"{"locked":true,"telegram_token":"set"}"#, true, vec![]),
            ("signed out", r#"{"locked":false,"telegram_token":"set"}"#, false, vec![run(BOT)]),
            ("no token", r#"{"locked":false,"telegram_token":"unset"}"#, true, vec![run(WEB)]),
            ("an answer without the token", r#"{"identities":[]}"#, true, vec![run(WEB)]),
            ("signed out and no token", r#"{"locked":false,"telegram_token":"unset"}"#, false, vec![]),
        ] {
            let fake = Fake::new(&[("bridge ls", prints(status))], &[list(&[]), list(&[panel(), bot()])]);
            assert_eq!(fake.start(both(), signed_in), NONE, "{what}: no toast");
            assert_eq!(fake.acts(), want, "{what}");
            assert_eq!(fake.asked(ASK), usize::from(want.contains(&run(WEB))), "{what}: no pairing code is made for a panel that may not start");
        }
    }

    #[test]
    fn what_is_left_under_the_name_is_cleared_first() {
        let shell = terminal(WEB, &["pwsh.exe", "-NoLogo"]);
        let mut asleep = panel();
        asleep["asleep"] = json!(true);
        let mut finished = panel();
        finished["state"] = json!("finished");
        let cleared = [format!("kill {WEB}"), format!("rm {WEB}"), format!("run {WEB}")];
        // A finished one does not hold the name.
        for (what, left, want) in [("a plain shell", shell, &cleared[..]), ("asleep", asleep, &cleared[..]), ("finished", finished, &cleared[2..])] {
            // It is gone already, or cannot be removed: the start itself decides.
            for clean in [prints(""), refuses("not_found", "no terminal")] {
                let fake = Fake::new(&[("kill", clean.clone()), ("rm", clean)], &[list(std::slice::from_ref(&left)), list(&[panel()])]);
                assert_eq!(fake.start(web(), true), NONE, "{what}");
                assert_eq!(fake.acts(), want, "{what}");
            }
        }
    }

    // One reason for each failed bridge, in words, and never a second attempt.
    #[test]
    fn a_failed_start_gives_its_own_reason_once_and_is_not_tried_again() {
        let started = "It ended right after starting.";
        for (what, answer, want) in [
            ("refused", refuses("spawn_failed", "cannot start h0x-core"), "cannot start h0x-core"),
            ("old words", Ok((2, String::new(), "usage\nerror: unexpected argument '--lan'\n".into())), "unexpected argument '--lan'"),
            ("no words", Ok((1, String::new(), String::new())), started),
            ("no program", Err("cannot run h0x-core: not found".into()), "cannot run h0x-core: not found"),
        ] {
            let fake = Fake::new(&[(RUN_WEB, answer)], &[list(&[])]);
            assert_eq!(fake.start(web(), true), [(WEB, want.to_owned())], "{what}");
            assert_eq!((fake.acts().len(), fake.slept.borrow().len()), (1, 0), "{what}");
        }
        let port = "Port 8377 is used by another program. Close it, or choose another with --port.";
        let line = |message: &str| json!({"error": {"kind": "port", "message": message, "hint": "see docs"}}).to_string();
        let wrapped = line(port).as_bytes().chunks(20).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("\r\n");
        for (what, screen, want) in [
            ("wrapped by the screen", prints(&wrapped), Some(port)),
            ("the last of two", prints(&format!("{}\n{}\n", line("an older one"), line(port))), Some(port)),
            ("a link in it", prints(&line("cannot reach https://a.trycloudflare.com/#pair=AB12CD now")), Some("cannot reach (link) now")),
            ("a link in plain words", prints("error: cannot open http://10.0.0.2:8377/#pair=AB12CD\n"), Some("cannot open (link)")),
            ("unicode", prints(&line("Kein Netz: b\u{fc}ro \u{624b}\u{673a}")), Some("Kein Netz: b\u{fc}ro \u{624b}\u{673a}")),
            ("no error on it", prints("{\"url\":\"http://10.0.0.2\"}\nbye\n"), Some(started)),
            ("empty", prints(""), Some(started)),
            ("not readable", Err("no terminal".into()), Some(started)),
            ("one runs already", prints(&line("A phone panel is already running on port 8377.")), None),
        ] {
            // It was there for four seconds.
            let up = list(&[panel()]);
            let fake = Fake::new(&[("read", screen)], &[list(&[]), up.clone(), up.clone(), up.clone(), up, list(&[])]);
            let want: Vec<_> = want.map(|why| (WEB, why.to_owned())).into_iter().collect();
            assert_eq!(fake.start(web(), true), want, "{what}");
            assert_eq!((fake.acts().len(), fake.slept.borrow().len()), (1, 5), "{what}: no second start, and the watch is over");
        }
    }

    #[test]
    fn one_bridge_that_fails_leaves_the_other_alone() {
        let no = refuses("spawn_failed", "no room");
        for (run, up, failed) in [(RUN_WEB, bot(), WEB), (RUN_BOT, panel(), BOT)] {
            // At its start, and a moment after it.
            for (answers, name) in [([(run, no.clone())], "at once"), ([("read", prints("error: no room"))], "later")] {
                let fake = Fake::new(&answers, &[list(&[]), list(std::slice::from_ref(&up))]);
                assert_eq!(fake.start(both(), true), [(failed, "no room".to_owned())], "{failed} {name}");
                assert_eq!(fake.acts(), [format!("run {WEB}"), format!("run {BOT}")], "{failed} {name}");
                assert_eq!(fake.slept.borrow().len(), 30, "{failed} {name}: the other one is watched to the end");
            }
        }
    }

    #[test]
    fn a_core_that_does_not_answer_is_said_and_nothing_is_started() {
        let unread = "Couldn't read remote control.";
        let fine = || prints(r#"{"locked":false,"telegram_token":"set"}"#);
        for (what, status, terminals, want) in [
            ("no answer", Err("h0x-core took longer than 30 s and was stopped".to_owned()), list(&[]), "h0x-core took longer than 30 s and was stopped"),
            ("an error", refuses("unavailable", "the core is restarting"), list(&[]), "the core is restarting"),
            ("not json", prints("hello"), list(&[]), unread),
            ("empty", prints(""), list(&[]), unread),
            ("no list", fine(), Err("core not connected".to_owned()), "core not connected"),
        ] {
            let fake = Fake::new(&[("bridge ls", status)], &[terminals]);
            assert_eq!(fake.start(both(), true), [(WEB, want.to_owned()), (BOT, want.to_owned())], "{what}");
            assert!(fake.acts().is_empty() && fake.asked(ASK) == 0, "{what}: {:?}", fake.acts());
        }
    }

    // The store is the app's own file, so this runs again in a process with a home of its own.
    #[gpui::test]
    fn a_failure_is_one_toast_and_a_note_on_the_card_until_the_next_app_start(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "H0X_ADE_TEST_PHONE";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-ade-phone-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "phone::tests::a_failure_is_one_toast_and_a_note_on_the_card_until_the_next_app_start", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        cx.update(mods::init);
        let requests = mods::install_policy();
        mods::set_shared(WEB_ON.into(), json!({"way": "lan"}));
        // The bot was stopped by the person while it was being started.
        mods::set_shared(BOT_ON.into(), Value::Null);
        report(both().into_iter().map(|b| (b, "no network".to_owned())).collect());
        assert_eq!(mods::shared(WEB_FAILED), Some(json!("no network")));
        assert_eq!(mods::shared(BOT_FAILED), None);
        assert_eq!(mods::shared(WEB_ON), Some(json!({"way": "lan"})), "it is tried again at the next app start");
        let toasts = || {
            let mut toasts = Vec::new();
            while let Ok(request) = requests.try_recv() {
                if let mods::Request::OpenOverlay { spec, .. } = request {
                    toasts.push(spec);
                }
            }
            toasts
        };
        assert_eq!(toasts(), [json!({"kind": "toast", "notification": {"title": "Phone access could not start again.", "body": "no network", "level": "error"}})]);
        // Both fail: one toast, each reason once, and each card its own.
        let refused = "Telegram refused the bot token";
        for (web_why, bot_why, body, bot_stays) in [
            ("no answer", "no answer", "no answer", true),
            ("port is used", "no connection to Telegram", "port is used\nno connection to Telegram", true),
            ("port is used", refused, "port is used\nTelegram refused the bot token", false),
            // Only the bot has a token to be refused.
            (refused, "no network", "Telegram refused the bot token\nno network", true),
        ] {
            mods::set_shared(BOT_ON.into(), json!(true));
            report(both().into_iter().zip([web_why, bot_why].map(str::to_owned)).collect());
            let shown: Vec<Value> = toasts().into_iter().map(|t| t["notification"]["body"].clone()).collect();
            assert_eq!(shown, [json!(body)]);
            assert_eq!((mods::shared(WEB_FAILED), mods::shared(BOT_FAILED)), (Some(json!(web_why)), Some(json!(bot_why))));
            assert_eq!(mods::shared(WEB_ON), Some(json!({"way": "lan"})), "{body}");
            assert_eq!(mods::shared(BOT_ON), Some(if bot_stays { json!(true) } else { Value::Null }), "{body}");
        }
        report(Vec::new());
        assert!(toasts().is_empty(), "nothing failed, nothing is said");
        // The next app start: old notes go, and a value nothing here wrote starts nothing.
        mods::set_shared(BOT_ON.into(), json!(false));
        mods::set_shared(BOT_FAILED.into(), json!("older"));
        mods::set_shared(WEB_ON.into(), json!({"way": "vps", "via": "--yes", "host": "x"}));
        cx.update(|cx| restore(crate::core_link::offline(), cx));
        for key in [WEB_FAILED, BOT_FAILED] {
            assert_eq!(mods::shared(key), Some(Value::Null), "{key}");
        }
        mods::finish_shared();
    }

    /// A bridge the app started, as `terminal.list` shows it.
    fn own(mut terminal: Value, kind: &str, core: Option<&str>) -> Value {
        terminal["labels"] = json!({ "h0x-bridge": kind });
        if let Some(core) = core {
            terminal["labels"]["h0x-bridge-core"] = json!(core);
        }
        terminal
    }

    /// Too wide, it blames a terminal the person started; too narrow, the phone keeps the old code unnoticed.
    #[test]
    fn only_a_running_bridge_of_ours_from_another_core_is_old() {
        let old = |terminals: &[Value]| old_bridge(&list(terminals).unwrap(), "0.1.40");
        let with = |key: &str, value: Value| {
            let mut t = own(panel(), "web", Some("0.1.39"));
            t[key] = value;
            t
        };
        let windows = [r"C:\Program Files\Hyper-0x\H0X-CORE.EXE", "bridge", "web", "--json", "--lan"];
        for (what, terminal) in [
            ("no version", own(panel(), "web", None)),
            ("an older version", own(panel(), "web", Some("0.1.39"))),
            ("a newer version", own(bot(), "telegram", Some("0.1.41"))),
            ("a longer version", own(bot(), "telegram", Some("0.1.400"))),
            ("an empty version", own(bot(), "telegram", Some(""))),
            ("a version that is no text", with("labels", json!({"h0x-bridge": "web", "h0x-bridge-core": 7}))),
            ("a Windows path", own(terminal(WEB, &windows), "web", None)),
        ] {
            assert!(old(&[terminal.clone()]), "{what}");
            let current = own(panel(), "web", Some("0.1.40"));
            assert!(old(&[current, terminal]), "{what}, beside a current one");
        }
        for (what, terminal) in [
            ("a current panel", own(panel(), "web", Some("0.1.40"))),
            ("a current bot", own(bot(), "telegram", Some("0.1.40"))),
            ("only the name", panel()),
            ("only the label", with("name", json!("mine"))),
            ("no name", with("name", Value::Null)),
            ("a longer name", with("name", json!("h0x-bridge-web2"))),
            ("the name in capitals", with("name", json!("H0X-BRIDGE-WEB"))),
            ("the bot's label on the panel", own(panel(), "telegram", None)),
            ("a label like ours", own(panel(), "web2", None)),
            ("the label with a space", own(panel(), "web ", None)),
            ("another label key", with("labels", json!({"my-h0x-bridge": "web"}))),
            ("labels null", with("labels", Value::Null)),
            ("labels a text", with("labels", json!("h0x-bridge"))),
            ("labels a list", with("labels", json!(["h0x-bridge", "web"]))),
            ("finished", with("state", json!("finished"))),
            ("asleep", with("asleep", json!(true))),
            ("a plain shell", own(terminal(WEB, &["bash"]), "web", None)),
            ("on a connected computer", with("address", json!("mac/t7"))),
        ] {
            assert!(!old(&[terminal]), "{what}");
        }
        for odd in [Value::Null, json!({}), json!([]), json!("x"), json!({"terminals": null}), json!({"terminals": {}}), json!({"terminals": []}), json!({"terminals": [null, 7, "x", []]})] {
            assert!(!old_bridge(&odd, "0.1.40"), "{odd}");
        }
    }

    /// A start with a guessed version would hide an old bridge from the notice and the Settings line.
    #[test]
    fn a_started_bridge_carries_the_core_version_only_when_it_is_known() {
        let lan = json!({"way": "lan"});
        for (core, label) in [(Some("0.1.40"), vec!["--label", "h0x-bridge-core=0.1.40"]), (None, vec![])] {
            let runs = started_by(core, Some(&lan), Some(&json!(true)));
            for (run, name, kind, command) in [(&runs[0], WEB, "h0x-bridge=web", &["web", "--json", "--lan"][..]), (&runs[1], BOT, "h0x-bridge=telegram", &["run"][..])] {
                let mut want = vec!["run", "--bg", "--no-parent", "--outlive-parent", "--name", name, "--label", kind];
                want.extend(&label);
                want.extend(["--", "h0x-core", "bridge"]);
                want.extend(command);
                assert_eq!(*run, want, "{core:?}");
            }
            assert_eq!(runs.len(), 2);
        }
    }

    // Such a panel never lets a phone in again, and there would be no other until somebody presses Stop.
    #[test]
    fn a_panel_whose_tunnel_ended_for_good_is_replaced_at_the_app_start() {
        let tunnel = || wanted(Some(&json!({"way": "tunnel"})), None);
        let up = terminal(WEB, &["h0x-core", "bridge", "web", "--json", "--tunnel", "--for", "1440", "--yes"]);
        let over = "The tunnel is not running: its time is up";
        for (what, there, answer, replaced) in [
            ("its time is up", &up, refuses("tunnel", over), true),
            ("it was locked", &up, refuses("tunnel", "The tunnel is not running: remote control is locked"), true),
            ("it tries again by itself", &up, refuses("tunnel", "The tunnel is not running: no internet"), false),
            ("it starts", &up, refuses("starting", "The tunnel is still starting."), false),
            ("it works", &up, prints(r#"{"link":"https://a.example.com/#pair=AB"}"#), false),
            ("no answer", &up, Err("took longer than 30 s".into()), false),
            ("an old core", &up, Ok((2, String::new(), "error: unexpected argument '--link' found".into())), false),
            ("no tunnel", &panel(), prints(r#"{"link":"http://10.0.0.2/#pair=AB"}"#), false),
        ] {
            let fake = Fake::new(&[(ASK, answer)], &[list(std::slice::from_ref(there))]);
            assert_eq!(fake.start(tunnel(), true), NONE, "{what}");
            let want = if replaced { vec![format!("kill {WEB}"), format!("rm {WEB}"), format!("run {WEB}")] } else { vec![] };
            assert_eq!(fake.acts(), want, "{what}");
        }
    }

    // The app starts at login, often before the Wi-Fi or Tailscale is up.
    #[gpui::test]
    fn a_panel_that_found_no_network_is_started_again_until_it_works_or_is_switched_off(cx: &mut gpui::TestAppContext) {
        const CHILD: &str = "H0X_ADE_TEST_PHONE_AGAIN";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-ade-phone-again-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "phone::tests::a_panel_that_found_no_network_is_started_again_until_it_works_or_is_switched_off", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        cx.update(mods::init);
        // Each panel before number `works` ends at once with `message` on its screen; the person presses Stop after `stop`.
        let tries = |way: &str, message: &str, works: usize, stop: Option<Duration>| {
            let way = json!({"way": way});
            mods::set_shared(WEB_ON.into(), way.clone());
            let (runs, slept) = (Cell::new(0), Cell::new(Duration::ZERO));
            let terminals = || if runs.get() >= works { list(&[panel()]) } else { list(&[]) };
            let core = |args: &[String]| match args[0].as_str() {
                "run" => {
                    runs.set(runs.get() + 1);
                    assert!(runs.get() < 100, "without end");
                    prints("")
                }
                "read" => prints(&json!({"error": {"kind": "bridge", "message": message, "hint": ""}}).to_string()),
                "bridge" if args[1] == "ls" => prints(r#"{"locked":false,"telegram_token":"unset"}"#),
                "bridge" => refuses("not_running", "No phone panel is running."),
                _ => prints(""),
            };
            let failed = super::start(wanted(Some(&way), None), true, terminals, core, |d| {
                slept.set(slept.get() + d);
                if stop.is_some_and(|at| slept.get() >= at) {
                    mods::set_shared(WEB_ON.into(), Value::Null);
                }
            });
            (runs.get(), slept.get(), failed.into_iter().map(|(_, why)| why).collect::<Vec<_>>())
        };
        let never = usize::MAX;
        for (way, message) in [
            ("lan", "no network found; join a Wi-Fi or LAN first"),
            ("tailscale", "Tailscale isn't connected on this computer; start Tailscale or choose Same Wi-Fi"),
        ] {
            let (runs, _, failed) = tries(way, message, 2, None);
            assert_eq!((runs, failed), (2, vec![]), "{way}: the second start works, and nothing is told");
            let (runs, slept, failed) = tries(way, message, never, None);
            assert!((3..=10).contains(&runs), "{way}: {runs} starts");
            assert!((Duration::from_secs(60)..=Duration::from_secs(3600)).contains(&slept), "{way}: over {slept:?}");
            assert_eq!(failed, [message], "{way}: told once, at the end");
            assert_eq!(tries(way, message, never, Some(Duration::from_secs(2))).0, 1, "{way}: switched off meanwhile");
        }
        // Waiting does not free a port.
        let port = "Port 8377 is used by another program.";
        assert_eq!((tries("lan", port, never, None).0, tries("lan", port, never, None).2), (1, vec![port.to_owned()]));
    }
}
