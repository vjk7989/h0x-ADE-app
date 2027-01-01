//! Pavii Memory: agents remember past decisions and fixes. Everything of it is under `<app_dir>/pavii-memory`.
//! Here the engine and setup meet the app: the window's poll calls `tick`, Settings calls `page` and `act`, and
//! whatever can block runs on a thread of its own.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use gpui::App;
use serde_json::{Value, json};

pub mod engine;
pub mod setup;

use engine::{Engine, Project};
use setup::{Setup, State};

/// The app's engine port.
const PORT: u16 = 9177;
/// The page shows memory if it asked this lately: it draws again every 5 s while on 0x Modes.
const SEEN: Duration = Duration::from_secs(12);
/// How often the engine is asked how it is, while the page shows it and while only an agent works.
const SHOWN_EVERY: Duration = Duration::from_secs(5);
const AGENT_EVERY: Duration = Duration::from_secs(30);
/// The mark a failed stop at close leaves in the memory folder.
const NOT_STOPPED: &str = "not-stopped";

/// One for the process: a second window starts no second engine or setup.
static MEMORY: OnceLock<Arc<Memory>> = OnceLock::new();

fn shared() -> &'static Arc<Memory> {
    MEMORY.get_or_init(|| Arc::new(Memory::new(crate::mods::app_dir())))
}

/// What `memory()` gives the page, which is therefore on screen.
pub fn page() -> Value {
    let memory = shared();
    *locked(&memory.seen) = Some(Instant::now());
    memory.view(crate::settings::get().pavii_memory)
}

/// What `page` would give now.
pub fn view() -> Value {
    shared().view(crate::settings::get().pavii_memory)
}

/// For each poll of the window: follows the switch and a setup, and asks the engine when due. Never blocks.
/// Gives `view`.
pub fn tick(cx: &mut App) -> Value {
    shared().tick(crate::settings::get().pavii_memory, cx)
}

/// One `memoryAction` of the page. An error refuses it; else the channel says how it ended.
pub fn act(name: &str, args: &Value) -> Result<Receiver<Done>, String> {
    shared().act(crate::settings::get().pavii_memory, name, args)
}

/// Whether an agent is at work.
pub fn agents_working(working: bool) {
    shared().working.store(working, Ordering::Relaxed);
}

/// Whether there is an engine to stop.
pub fn running() -> bool {
    root(&shared().app_dir).join("data").join("server.pid").exists()
}

/// Stops the engine as all terminals close; waits at most 15 s. Blocks: not on the window thread.
pub fn stop_for_close() -> Result<(), String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(shared().engine.stop_for_close());
    });
    let stopped = receive.recv_timeout(Duration::from_secs(15)).unwrap_or_else(|_| Err("The memory engine did not stop in time".into()));
    if stopped.is_err() {
        // Read at the next start: nobody sees this one's end.
        let _ = std::fs::write(root(&shared().app_dir).join(NOT_STOPPED), "");
    }
    stopped
}

/// What to tell outside Settings, from `view`; None while nothing is wrong.
pub fn trouble(view: &Value) -> Option<String> {
    if let Some(words) = view["problem"].as_str() {
        return Some(words.to_owned());
    }
    let words = match view["state"].as_str()? {
        "model-problem" => "The model did not answer.",
        "failed" => "The memory engine did not start.",
        "setup-failed" => "Setup stopped.",
        _ if view["saveFailed"] == true => "The last notes could not be saved.",
        _ => return None,
    };
    Some(words.to_owned())
}

/// How an action ended.
pub type Done = Result<(), String>;

/// No `Debug`: `SetModel` holds the key.
enum Action {
    Check,
    Setup,
    Cancel,
    Start,
    Projects,
    SetModel { provider: String, model: String, key: String },
    Forget(String),
    DeleteAll,
    Remove,
    Stop,
}

/// The errors are fixed words: the name or an argument could be the key.
fn parse(name: &str, args: &Value) -> Result<Action, String> {
    let wrong = || "Wrong arguments for this memory action".to_owned();
    let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
    let only = |count: usize| args.as_object().is_some_and(|o| o.len() == count);
    let bare = match name {
        "set-model" => {
            return match (text("provider"), text("model"), text("key")) {
                (Some(provider), Some(model), Some(key)) if only(3) => Ok(Action::SetModel { provider, model, key }),
                _ => Err(wrong()),
            };
        }
        "forget" => return text("bank").filter(|_| only(1)).map(Action::Forget).ok_or_else(wrong),
        "check" => Action::Check,
        "setup" => Action::Setup,
        "cancel" => Action::Cancel,
        "start" => Action::Start,
        "projects" => Action::Projects,
        "delete-all" => Action::DeleteAll,
        "remove" => Action::Remove,
        "stop" => Action::Stop,
        _ => return Err("There is no such memory action".into()),
    };
    if args.is_null() { Ok(bare) } else { Err(wrong()) }
}

/// What `tick` saw last.
#[derive(Default)]
struct Ticks {
    switch: Option<bool>,
    setting_up: bool,
    asked: Option<Instant>,
}

/// What went wrong, in words for the person. `stop`: the engine was to stop and may still run.
struct Problem {
    words: String,
    stop: bool,
}

struct Memory {
    app_dir: PathBuf,
    engine: Engine,
    setup: Arc<Setup>,
    /// The switch as `tick` last saw it.
    on: AtomicBool,
    /// `setup::is_done`, kept: it hashes the lock file.
    set_up: AtomicBool,
    node_missing: AtomicBool,
    working: AtomicBool,
    /// A Claude launch no `refresh` has followed yet.
    launched: AtomicBool,
    /// Between a "setup" action and `Setup::start`.
    preparing: AtomicBool,
    refreshing: AtomicBool,
    /// Where a prepared setup waits for the window thread, which alone can start it.
    prepared: Mutex<Option<Sender<Done>>>,
    ticks: Mutex<Ticks>,
    seen: Mutex<Option<Instant>>,
    projects: Mutex<Option<Vec<Project>>>,
    /// One turning on or off at a time, so that the last switch wins.
    switching: Mutex<()>,
    problem: Mutex<Option<Problem>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Memory {
    /// Runs and writes nothing.
    fn new(app_dir: PathBuf) -> Self {
        Memory {
            engine: Engine::new(app_dir.clone()),
            setup: Arc::new(Setup::new(app_dir.clone())),
            set_up: AtomicBool::new(setup::is_done(&app_dir)),
            app_dir,
            on: AtomicBool::new(false),
            node_missing: AtomicBool::new(false),
            working: AtomicBool::new(false),
            launched: AtomicBool::new(false),
            preparing: AtomicBool::new(false),
            refreshing: AtomicBool::new(false),
            prepared: Mutex::default(),
            ticks: Mutex::default(),
            seen: Mutex::default(),
            projects: Mutex::default(),
            switching: Mutex::default(),
            problem: Mutex::default(),
        }
    }

    fn set_up(&self) -> bool {
        self.set_up.load(Ordering::Relaxed)
    }

    fn tell(&self, words: impl Into<String>, stop: bool) {
        *locked(&self.problem) = Some(Problem { words: words.into(), stop });
    }

    fn view(&self, on: bool) -> Value {
        let status = self.engine.status();
        let set_up = self.set_up();
        let projects = locked(&self.projects).as_ref().map(|list| {
            list.iter().map(|p| json!({ "bank": p.bank, "name": p.name, "notes": p.notes, "last": p.last })).collect::<Vec<_>>()
        });
        let (problem, can_stop) = match &*locked(&self.problem) {
            Some(problem) => (Some(problem.words.clone()), problem.stop),
            None => (None, false),
        };
        let mut view = json!({
            "state": "off",
            "setUp": set_up,
            "size": setup::SIZE,
            "tokensToday": status.tokens_today,
            "dailyTokens": status.daily_tokens,
            "model": status.model.map(|(provider, name)| json!({ "provider": provider, "name": name })),
            "projects": projects,
            "problem": problem,
            "canStop": can_stop,
            "saveFailed": false,
            "installed": root(&self.app_dir).exists(),
        });
        if !on {
            return view;
        }
        let state = match self.setup.state() {
            State::Running(progress) => {
                view["step"] = progress.step.into();
                view["steps"] = progress.steps.into();
                view["done"] = progress.done.into();
                view["total"] = progress.total.into();
                view["reason"] = progress.words.into();
                "setting-up"
            }
            State::Failed(reason) if !set_up => {
                view["reason"] = reason.into();
                "setup-failed"
            }
            _ if set_up => status.state.name(),
            _ if self.node_missing.load(Ordering::Relaxed) => "needs-node",
            _ => "not-set-up",
        };
        view["state"] = state.into();
        view["saveFailed"] = status.save_failed.into();
        view
    }

    fn background(self: &Arc<Self>, work: impl FnOnce(&Memory) + Send + 'static) {
        let memory = self.clone();
        std::thread::spawn(move || work(&memory));
    }

    fn tick(self: &Arc<Self>, on: bool, cx: &mut App) -> Value {
        let mut ticks = locked(&self.ticks);
        self.on.store(on, Ordering::Relaxed);
        match ticks.switch.replace(on) {
            // The app's start. With the switch off this runs no node and creates nothing.
            None => self.background(move |memory| {
                let root = root(&memory.app_dir);
                let marked = std::fs::remove_file(root.join(NOT_STOPPED)).is_ok();
                let left = root.join("data").join("server.pid").exists();
                if let Err(e) = setup::refresh_app(&memory.app_dir) {
                    tracing::warn!("Pavii Memory: {e}");
                    if on {
                        memory.tell(e, false);
                    }
                }
                if on && marked && left {
                    memory.tell("The memory engine did not stop when you closed the app. It may still run.", true);
                } else if !on && left {
                    memory.apply_switch();
                }
                if on && !memory.set_up() {
                    memory.look_for_node();
                }
            }),
            Some(before) if before != on => {
                if !on {
                    self.call_off_setup();
                    self.setup.cancel();
                    *locked(&self.projects) = None;
                }
                self.background(Memory::apply_switch);
            }
            Some(_) => {}
        }
        if let Some(done) = locked(&self.prepared).take() {
            // Turned off meanwhile: nothing to start.
            let started = if on { self.setup.start(cx) } else { Ok(()) };
            ticks.setting_up |= on && started.is_ok();
            self.preparing.store(false, Ordering::Relaxed);
            let _ = done.try_send(started);
        }
        let running = matches!(self.setup.state(), State::Running(_));
        if ticks.setting_up && !running {
            let done = setup::is_done(&self.app_dir);
            self.set_up.store(done, Ordering::Relaxed);
            if done && on {
                // Setup ends with the engine started, not resting.
                self.engine.agent_launched();
                self.background(Memory::apply_switch);
            }
        }
        ticks.setting_up = running;
        if on && !running && self.set_up() {
            let since = |every: Duration| ticks.asked.is_none_or(|at| at.elapsed() >= every);
            let shown = locked(&self.seen).is_some_and(|at| at.elapsed() < SEEN);
            let due = self.launched.load(Ordering::Relaxed)
                || shown && since(SHOWN_EVERY)
                || self.working.load(Ordering::Relaxed) && since(AGENT_EVERY);
            if due && !self.refreshing.swap(true, Ordering::Relaxed) {
                self.launched.store(false, Ordering::Relaxed);
                ticks.asked = Some(Instant::now());
                self.background(|memory| {
                    memory.engine.refresh();
                    memory.refreshing.store(false, Ordering::Relaxed);
                });
            }
        }
        locked(&self.problem).take_if(|problem| problem.stop && self.engine.stopped(on));
        self.view(on)
    }

    /// Brings the engine to what the switch says now.
    fn apply_switch(&self) {
        let _one = locked(&self.switching);
        if !self.on.load(Ordering::Relaxed) {
            self.setup.stop();
            match self.engine.off() {
                Ok(()) => *locked(&self.problem) = None,
                Err(e) => {
                    tracing::warn!("Pavii Memory: {e}");
                    self.tell("Pavii Memory could not be turned off completely. Its engine may still run.", true);
                }
            }
            return;
        }
        *locked(&self.problem) = None;
        if self.set_up() {
            // It may have been off since before an app update.
            if let Err(e) = setup::refresh_app(&self.app_dir) {
                tracing::warn!("Pavii Memory: {e}");
                self.tell(e, false);
            }
            self.engine.on();
        } else {
            self.look_for_node();
        }
    }

    fn look_for_node(&self) {
        self.node_missing.store(!self.engine.node_ok(), Ordering::Relaxed);
    }

    fn act(self: &Arc<Self>, on: bool, name: &str, args: &Value) -> Result<Receiver<Done>, String> {
        let action = parse(name, args)?;
        if !on && !matches!(action, Action::Cancel | Action::Remove | Action::Stop) {
            return Err("Pavii Memory is off".into());
        }
        let needs_setup = matches!(action, Action::Start | Action::Projects | Action::SetModel { .. } | Action::Forget(_) | Action::DeleteAll);
        if needs_setup && !self.set_up() {
            return Err("Pavii Memory is not set up".into());
        }
        if matches!(action, Action::Setup) && (matches!(self.setup.state(), State::Running(_)) || self.preparing.swap(true, Ordering::Relaxed)) {
            return Err("Setup is already running".into());
        }
        // Here, not on the action's thread: the next poll must not start what was called off.
        if matches!(action, Action::Cancel | Action::Remove) {
            self.call_off_setup();
        }
        let (send, receive) = async_channel::bounded(1);
        self.background(move |memory| match action {
            Action::Setup => memory.prepare_setup(send),
            action => {
                let _ = send.try_send(memory.perform(action));
            }
        });
        Ok(receive)
    }

    /// A setup being prepared, or waiting for `tick`, is not started.
    fn call_off_setup(&self) {
        let mut prepared = locked(&self.prepared);
        self.preparing.store(false, Ordering::Relaxed);
        if let Some(done) = prepared.take() {
            let _ = done.try_send(Ok(()));
        }
    }

    /// All of "setup" that blocks; `tick` then starts it.
    fn prepare_setup(&self, done: Sender<Done>) {
        let _one = locked(&self.switching);
        self.look_for_node();
        // Without Node the page says so, and nothing is downloaded.
        let ready = !self.node_missing.load(Ordering::Relaxed);
        let stopped = if ready {
            // Else a damaged `app/` of an earlier setup could not stop its engine.
            let _ = setup::refresh_app(&self.app_dir);
            // Setup replaces `engine/`, and Windows holds the files of a running one.
            self.engine.stop_for_setup()
        } else {
            Ok(())
        };
        if ready && stopped.is_ok() {
            // Under this lock, so that it cannot be called off in between.
            let mut prepared = locked(&self.prepared);
            if !self.preparing.load(Ordering::Relaxed) {
                let _ = done.try_send(Ok(()));
            } else if let Some(earlier) = prepared.replace(done) {
                // Called off, and pressed again before its thread was through.
                let _ = earlier.try_send(Ok(()));
            }
        } else {
            self.preparing.store(false, Ordering::Relaxed);
            let _ = done.try_send(stopped);
        }
    }

    fn perform(&self, action: Action) -> Done {
        match action {
            Action::Setup => unreachable!("`prepare_setup` does it"),
            Action::Check if self.set_up() => {
                self.engine.refresh();
                Ok(())
            }
            Action::Check => {
                self.look_for_node();
                Ok(())
            }
            Action::Cancel => {
                self.setup.stop();
                Ok(())
            }
            Action::Start => {
                self.engine.start();
                Ok(())
            }
            Action::Stop => {
                let _one = locked(&self.switching);
                let stopped = if self.on.load(Ordering::Relaxed) { self.engine.halt() } else { self.engine.off() };
                if stopped.is_ok() {
                    *locked(&self.problem) = None;
                }
                stopped
            }
            Action::Projects => self.list_projects(),
            Action::SetModel { provider, model, key } => self.engine.set_model(&provider, &model, &key),
            Action::Forget(bank) => {
                let forgot = self.engine.forget(&bank);
                // A list not to be had is dropped, and the page asks again.
                let _ = self.list_projects();
                forgot
            }
            Action::DeleteAll => {
                let deleted = self.engine.delete_all();
                *locked(&self.projects) = None;
                deleted
            }
            Action::Remove => {
                self.setup.stop();
                // It may be hashing a large file, and would go on writing into what is being deleted.
                if matches!(self.setup.state(), State::Running(_)) {
                    return Err("Setup is still stopping. Try again in a moment".into());
                }
                let removed = self.engine.remove();
                self.set_up.store(setup::is_done(&self.app_dir), Ordering::Relaxed);
                *locked(&self.projects) = None;
                removed
            }
        }
    }

    fn list_projects(&self) -> Done {
        let listed = self.engine.projects();
        let mut projects = locked(&self.projects);
        // Turned off or removed meanwhile: the list stays dropped.
        let keep = self.on.load(Ordering::Relaxed) && self.set_up();
        match listed {
            Ok(list) => {
                *projects = keep.then_some(list);
                Ok(())
            }
            Err(e) => {
                *projects = None;
                Err(e)
            }
        }
    }
}

fn root(app_dir: &Path) -> PathBuf {
    app_dir.join("pavii-memory")
}

fn api(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// What a local Claude launch gets, or None until setup has finished for the packages this app pins. No key:
/// the app starts the engine itself. The port is not the standalone Pavii Memory's, so the two never mix.
pub fn terminal_env(app_dir: &Path) -> Option<[(&'static str, String); 4]> {
    let root = root(app_dir);
    let dir = |name: &str| root.join(name).to_string_lossy().into_owned();
    setup::is_done(app_dir).then(|| {
        // These variables go to a Claude being launched: the engine is wanted. Both only set a flag.
        if let Some(memory) = MEMORY.get().filter(|m| m.app_dir == app_dir) {
            memory.engine.agent_launched();
            memory.launched.store(true, Ordering::Relaxed);
        }
        [
            ("H0X_PAVII_MEMORY", "1".to_owned()),
            ("H0X_PAVII_MEMORY_DIR", dir("app")),
            ("PAVII_MEMORY_HOME", dir("data")),
            ("PAVII_MEMORY_API", api(PORT)),
        ]
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::engine::tests::Fake;
    use super::*;
    use gpui::TestAppContext;

    const MODEL_KEY: &str = "sk-marker-77d2";

    /// A `Memory` whose engine runs the stand-in `node` of the engine's tests, and that engine's folder.
    pub(crate) struct Stand {
        fake: Fake,
        /// The stand-in's script, answers and flags.
        bin: PathBuf,
        home: PathBuf,
        memory: Arc<Memory>,
    }

    impl Stand {
        /// With `set_up`: setup has finished and a local model is saved.
        fn new(tag: &str, set_up: bool) -> Self {
            let tag = format!("app {tag}");
            let mut fake = Fake::new(&tag);
            // Where `Fake::new` puts itself.
            let dir = std::env::temp_dir().join(format!("h0x-ade memory engine {tag} {}", std::process::id()));
            let home = dir.join("home");
            assert!(root(&home).join("app").join("src").join("cli.mjs").is_file(), "the stand-in's home");
            if set_up {
                finish_setup(&home);
                crate::secret::put(&home, "pavii-memory.model", r#"{"provider":"ollama","model":"llama","key":""}"#).unwrap();
            }
            let mut memory = Memory::new(home.clone());
            memory.engine = std::mem::replace(&mut fake.engine, Engine::new(home.clone()));
            Stand { fake, bin: dir.join("bin"), home, memory: Arc::new(memory) }
        }

        /// One poll of the window, then whatever it left running.
        fn tick(&self, on: bool, cx: &mut TestAppContext) {
            cx.update(|cx| self.memory.tick(on, cx));
            settle(&self.memory, 1);
        }

        /// One action of the page, to its end.
        fn act(&self, on: bool, name: &str, args: Value) -> Done {
            let done = self.memory.act(on, name, &args).unwrap().recv_blocking().unwrap();
            settle(&self.memory, 1);
            done
        }

        /// The page asks, and the last refresh is long ago.
        fn shown(&self) {
            *locked(&self.memory.seen) = Some(Instant::now());
            locked(&self.memory.ticks).asked = None;
        }
    }

    fn finish_setup(home: &Path) {
        std::fs::write(root(home).join("ready"), setup::ready_hash()).unwrap();
    }

    /// Waits until the threads are gone: each holds the `Memory`, `held` are held anyway.
    fn settle(memory: &Arc<Memory>, held: usize) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Arc::strong_count(memory) > held {
            assert!(Instant::now() < deadline, "a memory thread does not end");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn memory_switch_resumes_and_stops_and_while_off_runs_nothing(cx: &mut TestAppContext) {
        let stand = Stand::new("switch", true);
        let memory = &stand.memory;
        // Everything that would make a refresh due, but the switch is off.
        memory.working.store(true, Ordering::Relaxed);
        memory.launched.store(true, Ordering::Relaxed);
        for _ in 0..3 {
            stand.shown();
            stand.tick(false, cx);
        }
        assert!(stand.fake.calls().is_empty(), "off runs no child");
        memory.working.store(false, Ordering::Relaxed);
        memory.launched.store(false, Ordering::Relaxed);
        *locked(&memory.seen) = None;

        stand.fake.says("status", r#"{"server":"up","paused":true}"#);
        stand.tick(true, cx);
        assert_eq!(stand.fake.calls(), ["status --json", "resume"]);
        assert_eq!(memory.view(true)["state"], "on");

        *locked(&memory.projects) = Some(Vec::new());
        stand.tick(false, cx);
        assert_eq!(stand.fake.calls(), ["pause", "stop"]);
        let view = memory.view(false);
        assert_eq!((&view["state"], &view["projects"]), (&json!("off"), &Value::Null));

        // Off, on, off before any of it has run: the last one wins.
        stand.tick(true, cx);
        stand.fake.calls();
        cx.update(|cx| {
            memory.tick(false, cx);
            memory.tick(true, cx);
            memory.tick(false, cx);
        });
        settle(memory, 1);
        assert!(stand.fake.calls().ends_with(&["pause".to_owned(), "stop".to_owned()]));
        memory.engine.agent_launched();
        memory.engine.refresh();
        assert!(stand.fake.calls().is_empty(), "the engine is off");
    }

    #[gpui::test]
    fn memory_refreshes_only_while_the_page_or_an_agent_asks_one_at_a_time(cx: &mut TestAppContext) {
        let stand = Stand::new("refresh", true);
        let memory = &stand.memory;
        for _ in 0..3 {
            stand.tick(true, cx);
        }
        assert!(stand.fake.calls().is_empty(), "nobody asks");

        stand.shown();
        stand.tick(true, cx);
        assert_eq!(stand.fake.calls(), ["status --json"]);
        stand.tick(true, cx);
        assert!(stand.fake.calls().is_empty(), "not again at once");

        // An agent alone asks less often than the page.
        *locked(&memory.seen) = None;
        memory.working.store(true, Ordering::Relaxed);
        locked(&memory.ticks).asked = Instant::now().checked_sub(SHOWN_EVERY);
        stand.tick(true, cx);
        assert!(stand.fake.calls().is_empty());
        locked(&memory.ticks).asked = Instant::now().checked_sub(AGENT_EVERY);
        stand.tick(true, cx);
        assert_eq!(stand.fake.calls(), ["status --json"]);
        memory.working.store(false, Ordering::Relaxed);

        // A refresh still running: no second one, and a launch meanwhile is not forgotten.
        let hang = stand.bin.join("status.hang");
        std::fs::write(&hang, "").unwrap();
        stand.shown();
        cx.update(|cx| memory.tick(true, cx));
        memory.launched.store(true, Ordering::Relaxed);
        stand.shown();
        cx.update(|cx| memory.tick(true, cx));
        assert_eq!(Arc::strong_count(memory), 2, "one thread");
        std::fs::remove_file(hang).unwrap();
        settle(memory, 1);
        assert_eq!(stand.fake.calls(), ["status --json"]);
        assert!(memory.launched.load(Ordering::Relaxed));
    }

    /// Runs again in a child process: `terminal_env` tells the one `Memory` of the process.
    #[gpui::test]
    fn memory_refreshes_after_a_claude_launch(cx: &mut TestAppContext) {
        const CHILD: &str = "H0X_TEST_MEMORY_LAUNCH";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "memory::tests::memory_refreshes_after_a_claude_launch", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let stand = Stand::new("launch", true);
        assert!(MEMORY.set(stand.memory.clone()).is_ok());
        let tick = |cx: &mut TestAppContext| {
            cx.update(|cx| stand.memory.tick(true, cx));
            settle(&stand.memory, 2);
        };
        tick(cx);
        assert!(stand.fake.calls().is_empty());
        assert!(terminal_env(&stand.home).is_some());
        tick(cx);
        assert_eq!(stand.fake.calls(), ["status --json", "start"]);
        tick(cx);
        assert!(stand.fake.calls().is_empty(), "once for a launch");
    }

    /// No test here lets `tick` start a prepared setup: the real one downloads.
    #[gpui::test]
    fn memory_setup_is_prepared_refused_dropped_and_followed_to_its_end(cx: &mut TestAppContext) {
        let stand = Stand::new("setup", false);
        let memory = &stand.memory;
        stand.fake.says("version", "v18.0.0");
        stand.tick(true, cx);
        assert_eq!(memory.view(true)["state"], "needs-node");
        assert_eq!(stand.act(true, "setup", Value::Null), Ok(()));
        assert!(locked(&memory.prepared).is_none() && !memory.preparing.load(Ordering::Relaxed));
        stand.fake.says("version", "v22.0.0");
        assert_eq!(stand.act(true, "check", Value::Null), Ok(()));
        assert_eq!(memory.view(true)["state"], "not-set-up");
        assert!(stand.fake.calls().is_empty());

        // An engine `stop` cannot end.
        let pid = root(&stand.home).join("data").join("server.pid");
        std::fs::write(&pid, "1").unwrap();
        assert_eq!(stand.act(true, "setup", Value::Null), Err("The memory engine could not be stopped, so setup did not start".into()));
        assert!(!memory.preparing.load(Ordering::Relaxed));
        std::fs::remove_file(pid).unwrap();
        stand.fake.calls();

        // Prepared, then switched off before the window could start it.
        let done = memory.act(true, "setup", &Value::Null).unwrap();
        settle(memory, 1);
        assert_eq!(stand.fake.calls(), ["stop"], "stopped, not paused");
        assert_eq!(memory.act(true, "setup", &Value::Null).err().unwrap(), "Setup is already running");
        stand.tick(false, cx);
        assert_eq!(done.recv_blocking(), Ok(Ok(())));
        assert_eq!(memory.setup.state(), State::Idle);
        assert!(!memory.preparing.load(Ordering::Relaxed));
        assert_eq!(stand.fake.calls(), ["pause", "stop"]);

        // A setup that was running has finished: the engine starts.
        stand.tick(true, cx);
        stand.fake.calls();
        finish_setup(&stand.home);
        crate::secret::put(&stand.home, "pavii-memory.model", r#"{"provider":"ollama","model":"llama","key":""}"#).unwrap();
        locked(&memory.ticks).setting_up = true;
        stand.tick(true, cx);
        assert_eq!(stand.fake.calls(), ["status --json", "start"]);
        let view = memory.view(true);
        assert_eq!((&view["state"], &view["setUp"]), (&json!("starting"), &json!(true)));
    }

    #[gpui::test]
    fn memory_actions_reach_the_cli_and_the_view_follows(cx: &mut TestAppContext) {
        const BANK: &str = "pavii-memory::shop-0a1b2c3d";
        let stand = Stand::new("actions", true);
        let memory = &stand.memory;
        stand.tick(true, cx);

        let model = json!({"provider": "openai", "model": "small", "key": MODEL_KEY});
        assert_eq!(stand.act(true, "set-model", model), Ok(()));
        assert_eq!(stand.fake.calls(), ["stop", "status --json", "start"]);
        let view = memory.view(true);
        assert_eq!((&view["state"], &view["model"]), (&json!("starting"), &json!({"provider": "openai", "name": "small"})));
        assert!(!view.to_string().contains(MODEL_KEY));

        stand.fake.server("up");
        assert_eq!(stand.act(true, "start", Value::Null), Ok(()));
        assert_eq!(memory.view(true)["state"], "on");

        stand.fake.says("projects", &json!([{"bank": BANK, "notes": 3, "last": "2026-12-30"}]).to_string());
        stand.fake.calls();
        assert_eq!(stand.act(true, "projects", Value::Null), Ok(()));
        assert_eq!(stand.fake.calls(), ["projects --json"]);
        assert_eq!(memory.view(true)["projects"], json!([{"bank": BANK, "name": "shop", "notes": 3, "last": "2026-12-30"}]));

        stand.fake.says("projects", "[]");
        assert_eq!(stand.act(true, "forget", json!({"bank": BANK})), Ok(()));
        let calls = stand.fake.calls();
        assert!(calls.len() == 2 && calls[0].starts_with("forget project --bank=") && calls[0].contains(BANK) && calls[1] == "projects --json", "{calls:?}");
        assert_eq!(memory.view(true)["projects"], json!([]));

        // A list that cannot be had is an error and is dropped, as is one that arrives after the switch went off.
        stand.fake.says("projects", "{");
        assert!(stand.act(true, "projects", Value::Null).is_err());
        assert_eq!(memory.view(true)["projects"], Value::Null);
        stand.fake.says("projects", "[]");
        memory.on.store(false, Ordering::Relaxed);
        assert_eq!(memory.list_projects(), Ok(()));
        assert_eq!(memory.view(true)["projects"], Value::Null);
        memory.on.store(true, Ordering::Relaxed);

        *locked(&memory.projects) = Some(Vec::new());
        stand.fake.calls();
        assert_eq!(stand.act(true, "delete-all", Value::Null), Ok(()));
        assert_eq!(stand.fake.calls(), ["stop"]);
        let view = memory.view(true);
        assert_eq!((&view["state"], &view["projects"], &view["tokensToday"]), (&json!("resting"), &Value::Null, &json!(0)));

        *locked(&memory.projects) = Some(Vec::new());
        assert_eq!(stand.act(false, "remove", Value::Null), Ok(()));
        assert_eq!(stand.fake.calls(), ["stop"]);
        assert!(!root(&stand.home).exists());
        let view = memory.view(false);
        assert_eq!((&view["setUp"], &view["projects"], &view["model"]), (&json!(false), &Value::Null, &Value::Null));
        stand.shown();
        stand.tick(true, cx);
        assert_eq!(memory.view(true)["state"], "not-set-up");
        assert!(stand.fake.calls().is_empty(), "nothing is refreshed once removed");
    }

    #[gpui::test]
    fn memory_an_engine_left_at_close_is_told_once_at_the_next_start_and_off_is_tried_again(cx: &mut TestAppContext) {
        let told = "The memory engine did not stop when you closed the app. It may still run.";
        let not_off = "Pavii Memory could not be turned off completely. Its engine may still run.";
        let (none, both): (&[&str], &[&str]) = (&[], &["pause", "stop"]);
        for (i, (on, marked, left, want, calls)) in [
            (true, true, true, Some(told), none),
            (true, true, false, None, none),
            (true, false, true, None, none),
            (false, true, false, None, none),
            (false, true, true, Some(not_off), both),
            (false, false, true, Some(not_off), both),
        ]
        .into_iter()
        .enumerate()
        {
            let stand = Stand::new(&format!("left {i}"), true);
            let memory = &stand.memory;
            if marked {
                std::fs::write(root(&stand.home).join(NOT_STOPPED), "").unwrap();
            }
            if left {
                std::fs::write(stand.server_pid(), "1").unwrap();
            }
            stand.tick(on, cx);
            let view = memory.view(on);
            assert_eq!((&view["problem"], &view["canStop"]), (&json!(want), &json!(want.is_some())), "{i}");
            assert_eq!(stand.fake.calls(), calls, "{i}");
            assert!(!stand.takes_mark(), "{i}: read once");
            if want != Some(told) {
                continue;
            }

            // The stand-in keeps server.pid: the button fails, and the row goes on saying it.
            assert_eq!(stand.act(true, "stop", Value::Null), Err("The memory engine could not be stopped".into()));
            stand.tick(true, cx);
            assert_eq!(memory.view(true)["problem"], told);
            assert_eq!(stand.fake.calls(), ["stop"]);
            // The start after that.
            stand.has_problem(None);
            *locked(&memory.ticks) = Ticks::default();
            stand.tick(true, cx);
            assert_eq!(memory.view(true)["problem"], Value::Null);
            // It ended by itself while the row said so.
            stand.has_problem(Some((told, true)));
            std::fs::remove_file(stand.server_pid()).unwrap();
            stand.tick(true, cx);
            assert_eq!(memory.view(true)["problem"], Value::Null);
            assert!(stand.fake.calls().is_empty());
        }
    }

    #[gpui::test]
    fn memory_a_failed_off_stays_shown_until_it_has_stopped_and_stop_never_pauses_while_on(cx: &mut TestAppContext) {
        let stand = Stand::new("stop", true);
        let memory = &stand.memory;
        stand.tick(true, cx);
        std::fs::write(stand.server_pid(), "1").unwrap();
        let fail = stand.flag("stop.fail");
        stand.tick(false, cx);
        let shown = || {
            let view = memory.view(false);
            assert_eq!((&view["state"], &view["canStop"]), (&json!("off"), &json!(view["problem"].is_string())));
            view["problem"].as_str().map(str::to_owned)
        };
        let problem = shown().unwrap();
        assert_eq!(problem, "Pavii Memory could not be turned off completely. Its engine may still run.");
        assert_eq!(stand.act(false, "stop", Value::Null), Err("Memory could not be turned off completely".into()));
        assert_eq!(stand.fake.calls(), ["pause", "stop", "pause", "stop"]);

        // What the files say: stopped is not enough, the hooks must be paused too.
        std::fs::remove_file(stand.server_pid()).unwrap();
        stand.tick(false, cx);
        assert_eq!(shown().as_deref(), Some(&*problem));
        let paused = root(&stand.home).join("data").join("disabled");
        std::fs::write(&paused, "").unwrap();
        stand.tick(false, cx);
        assert_eq!(shown(), None);
        assert!(stand.fake.calls().is_empty());

        std::fs::remove_file(&paused).unwrap();
        stand.tick(true, cx);
        stand.fake.calls();
        assert_eq!(stand.act(true, "stop", Value::Null), Err("The memory engine could not be stopped".into()));
        std::fs::remove_file(&fail).unwrap();
        assert_eq!(stand.act(true, "stop", Value::Null), Ok(()));
        assert_eq!(stand.fake.calls(), ["stop", "stop"]);
        assert_eq!(memory.view(true)["state"], "resting");

        stand.flag("stop.fail");
        stand.tick(false, cx);
        assert_eq!(shown().as_deref(), Some(&*problem));
        std::fs::remove_file(&fail).unwrap();
        assert_eq!(stand.act(false, "stop", Value::Null), Ok(()));
        assert_eq!(shown(), None);
    }

    #[gpui::test]
    fn memory_files_that_cannot_be_renewed_are_told_while_on(cx: &mut TestAppContext) {
        let stand = Stand::new("not renewed", true);
        let src = root(&stand.home).join("app").join("src");
        // Neither replaced nor written.
        #[cfg(windows)]
        let _held = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::File::options().read(true).share_mode(0).open(src.join("cli.mjs")).unwrap()
        };
        #[cfg(unix)]
        let mode = |mode| std::fs::set_permissions(&src, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        #[cfg(unix)]
        mode(0o555);
        for when in ["at the start", "turned on"] {
            stand.tick(true, cx);
            let view = stand.memory.view(true);
            let words = view["problem"].as_str().unwrap_or_else(|| panic!("{when}: {view}"));
            assert!(words.starts_with("Pavii Memory's files could not be written (") && !words.contains("h0x-ade"), "{when}: {words}");
            assert_eq!(view["canStop"], false, "{when}");
            stand.tick(false, cx);
            assert_eq!(stand.memory.view(false)["problem"], Value::Null, "{when}");
        }
        #[cfg(unix)]
        mode(0o755);
    }

    #[test]
    fn memory_trouble_is_one_sentence_for_each_state_that_needs_a_person_the_problem_first() {
        for (state, want) in [
            ("model-problem", Some("The model did not answer.")),
            ("failed", Some("The memory engine did not start.")),
            ("setup-failed", Some("Setup stopped.")),
            ("off", None),
            ("needs-node", None),
            ("not-set-up", None),
            ("setting-up", None),
            ("needs-model", None),
            ("starting", None),
            ("on", None),
            ("resting", None),
            ("waiting-memory", None),
        ] {
            let mut view = json!({"state": state, "problem": null, "saveFailed": false, "reason": "of its own"});
            assert_eq!(trouble(&view).as_deref(), want, "{state}");
            view["saveFailed"] = true.into();
            assert_eq!(trouble(&view).as_deref(), want.or(Some("The last notes could not be saved.")), "{state}");
            view["problem"] = "It still runs.".into();
            assert_eq!(trouble(&view).as_deref(), Some("It still runs."), "{state}");
        }
        assert_eq!(trouble(&Value::Null), None);
    }

    #[gpui::test]
    fn memory_remove_can_be_tried_again_when_the_key_stays_and_after_a_cancelled_setup(cx: &mut TestAppContext) {
        let stand = Stand::new("key kept", true);
        let shown = |stand: &Stand| {
            let view = stand.memory.view(false);
            (view["installed"] == true, view["setUp"] == true)
        };
        stand.tick(false, cx);
        // A folder in the place of the key's file, which cannot be deleted as a file.
        let key = std::fs::read_dir(stand.home.join("secrets")).unwrap().next().unwrap().unwrap().path();
        std::fs::remove_file(&key).unwrap();
        std::fs::create_dir(&key).unwrap();
        assert_eq!(stand.act(false, "remove", Value::Null), Err("The key could not be removed".into()));
        assert!(root(&stand.home).join("app").exists());
        assert_eq!(shown(&stand), (true, true));
        std::fs::remove_dir(&key).unwrap();
        std::fs::write(&key, "key").unwrap();
        assert_eq!(stand.act(false, "remove", Value::Null), Ok(()));
        assert!(!key.exists() && !root(&stand.home).exists());
        assert_eq!(shown(&stand), (false, false));

        let cancelled = Stand::new("half set up", false);
        assert_eq!(shown(&cancelled), (true, false));
        assert_eq!(cancelled.act(false, "remove", Value::Null), Ok(()));
        assert_eq!(shown(&cancelled), (false, false));
    }

    /// A home nothing has touched.
    fn memory(tag: &str) -> (PathBuf, Arc<Memory>) {
        let home = std::env::temp_dir().join(format!("h0x-ade memory app {tag} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        (home.clone(), Arc::new(Memory::new(home)))
    }

    #[test]
    fn memory_says_what_the_page_reads_and_creates_nothing() {
        let (home, memory) = memory("view");
        let mut want = json!({"state": "off", "setUp": false, "size": setup::SIZE, "tokensToday": 0, "dailyTokens": 0, "model": null, "projects": null,
            "problem": null, "canStop": false, "saveFailed": false, "installed": false});
        assert_eq!(memory.view(false), want);
        want["state"] = "not-set-up".into();
        assert_eq!(memory.view(true), want);
        memory.node_missing.store(true, Ordering::Relaxed);
        want["state"] = "needs-node".into();
        assert_eq!(memory.view(true), want);
        memory.set_up.store(true, Ordering::Relaxed);
        *locked(&memory.projects) = Some(vec![Project { bank: "b".into(), name: "n".into(), notes: 2, last: None }]);
        want["state"] = "resting".into();
        want["setUp"] = true.into();
        want["projects"] = json!([{"bank": "b", "name": "n", "notes": 2, "last": null}]);
        assert_eq!(memory.view(true), want);
        assert!(!home.exists());
    }

    #[test]
    fn memory_refuses_wrong_actions_without_repeating_them() {
        const KEY: &str = "sk-marker-91ab";
        let (home, memory) = memory("refused");
        let model = json!({"provider": "openai", "model": "m", "key": KEY});
        for (name, args) in [
            (KEY, Value::Null),
            ("", Value::Null),
            ("on", Value::Null),
            ("setup", json!(KEY)),
            ("remove", json!({})),
            ("stop", json!({})),
            ("stop", json!(KEY)),
            ("forget", Value::Null),
            ("forget", json!({"bank": 1})),
            ("forget", json!({"bank": "b", "key": KEY})),
            ("set-model", json!({"provider": "openai", "model": "m"})),
            ("set-model", json!({"provider": "openai", "model": "m", "key": [KEY]})),
            ("set-model", json!({"provider": "openai", "model": "m", "key": KEY, "url": KEY})),
        ] {
            let error = memory.act(true, name, &args).err().unwrap();
            assert!(!error.contains(KEY), "{error}");
        }
        // Off, only `cancel`, `remove` and `stop` run.
        for (name, args) in [("check", Value::Null), ("setup", Value::Null), ("start", Value::Null), ("set-model", model.clone())] {
            assert_eq!(memory.act(false, name, &args).err().unwrap(), "Pavii Memory is off", "{name}");
        }
        for (name, args) in [("start", Value::Null), ("projects", Value::Null), ("set-model", model), ("forget", json!({"bank": "b"})), ("delete-all", Value::Null)] {
            assert_eq!(memory.act(true, name, &args).err().unwrap(), "Pavii Memory is not set up", "{name}");
        }
        assert_eq!(memory.act(false, "cancel", &Value::Null).unwrap().recv_blocking(), Ok(Ok(())));
        assert!(!home.exists());
    }

    #[test]
    fn pavii_memory_gives_its_four_variables_only_once_set_up_and_creates_nothing() {
        let home = std::env::temp_dir().join(format!("h0x-ade pavii_memory Jos\u{e9} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(terminal_env(&home), None);
        assert!(!home.exists(), "asking creates no folder");
        let root = home.join("pavii-memory");
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(terminal_env(&home), None, "no `ready` file yet");
        std::fs::write(root.join("ready"), "").unwrap();
        assert_eq!(terminal_env(&home), None, "`ready` of another lock");
        std::fs::write(root.join("ready"), setup::ready_hash()).unwrap();
        let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
        assert_eq!(
            terminal_env(&home),
            Some([
                ("H0X_PAVII_MEMORY", "1".to_owned()),
                ("H0X_PAVII_MEMORY_DIR", path("app")),
                ("PAVII_MEMORY_HOME", path("data")),
                ("PAVII_MEMORY_API", "http://127.0.0.1:9177".to_owned()),
            ])
        );
        assert!(!root.join("app").exists() && !root.join("data").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn pavii_memory_is_not_set_up_while_ready_is_a_folder_or_its_own_folder_is_a_file() {
        let home = std::env::temp_dir().join(format!("h0x-ade pavii_memory odd {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let root = home.join("pavii-memory");
        std::fs::create_dir_all(root.join("ready")).unwrap();
        assert_eq!(terminal_env(&home), None, "`ready` is a folder");
        std::fs::remove_dir_all(&root).unwrap();
        std::fs::write(&root, "ready").unwrap();
        assert_eq!(terminal_env(&home), None, "`pavii-memory` is a file");
        std::fs::remove_file(&root).unwrap();
        std::fs::create_dir(&root).unwrap();
        // Only the exact name counts, with the hash of this lock in it.
        std::fs::write(root.join("ready.tmp"), setup::ready_hash()).unwrap();
        assert_eq!(terminal_env(&home), None, "setup is still writing");
        std::fs::write(root.join("ready"), "0\r\n").unwrap();
        assert_eq!(terminal_env(&home), None, "not this lock's hash");
        std::fs::write(root.join("ready"), setup::ready_hash()).unwrap();
        assert!(terminal_env(&home).is_some());
        std::fs::remove_file(root.join("ready")).unwrap();
        assert_eq!(terminal_env(&home), None, "read again each time");
        std::fs::remove_dir_all(&home).unwrap();
    }

    impl Stand {
        /// Makes a stand-in the one `Memory` of this process, with an engine running. The app's start is over: with
        /// the switch off, that would stop the engine.
        pub(crate) fn of_this_process(tag: &str, cx: &mut TestAppContext) -> Self {
            let stand = Stand::new(tag, false);
            stand.tick(false, cx);
            assert!(MEMORY.set(stand.memory.clone()).is_ok(), "nothing asked for it before");
            std::fs::write(stand.server_pid(), "1").unwrap();
            stand
        }

        pub(crate) fn server_pid(&self) -> PathBuf {
            root(&self.home).join("data").join("server.pid")
        }

        /// Whether a failed stop left its mark, which goes.
        pub(crate) fn takes_mark(&self) -> bool {
            std::fs::remove_file(root(&self.home).join(NOT_STOPPED)).is_ok()
        }

        pub(crate) fn has_problem(&self, problem: Option<(&str, bool)>) {
            *locked(&self.memory.problem) = problem.map(|(words, stop)| Problem { words: words.into(), stop });
        }

        /// The commands since the last look.
        pub(crate) fn calls(&self) -> Vec<String> {
            self.fake.calls()
        }

        /// Creates `name` (`<command>.fail` or `<command>.hang`) next to the stand-in's script.
        pub(crate) fn flag(&self, name: &str) -> PathBuf {
            let flag = self.bin.join(name);
            std::fs::write(&flag, "").unwrap();
            flag
        }

        fn waits_for(&self, command: &str) {
            until(command, || std::fs::read_to_string(self.bin.join("calls.txt")).unwrap_or_default().lines().any(|l| l.trim() == command));
        }

        /// A setup that is started for real now ends before any download: a file is where its `cache` folder goes.
        fn block_setup(&self) {
            std::fs::write(root(&self.home).join("cache"), "").unwrap();
        }

        fn setup_ends(&self) {
            until("the end of the setup", || !matches!(self.memory.setup.state(), State::Running(_)));
        }

        /// What a setup leaves behind once it has finished, with a local model saved.
        fn finish(&self) {
            finish_setup(&self.home);
            crate::secret::put(&self.home, "pavii-memory.model", r#"{"provider":"ollama","model":"llama","key":""}"#).unwrap();
        }
    }

    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done() {
            assert!(Instant::now() < deadline, "waited too long for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Runs the test `name` again in a child process with an empty app home of its own. In the parent: what the
    /// child printed, once it passed; in the child: None.
    fn child_output(name: &str) -> Option<String> {
        const CHILD: &str = "H0X_TEST_MEMORY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return None;
        }
        let home = std::env::temp_dir().join(format!("h0x-ade memory {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("memory::tests::{name}"), "--nocapture"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        Some(log)
    }

    #[gpui::test]
    fn memory_key_is_in_no_error_no_log_and_no_view(cx: &mut TestAppContext) {
        if let Some(log) = child_output("memory_key_is_in_no_error_no_log_and_no_view") {
            assert!(log.contains("could not be turned off completely"), "the log is caught: {log}");
            assert!(!log.contains(MODEL_KEY), "{log}");
            return;
        }
        tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(std::io::stderr).init();
        let stand = Stand::new("secret", true);
        let memory = &stand.memory;
        stand.tick(true, cx);
        let model = |provider: &str, model: &str| json!({"provider": provider, "model": model, "key": MODEL_KEY});
        assert_eq!(stand.act(true, "set-model", model("openai", "small")), Ok(()));
        assert!(!memory.view(true).to_string().contains(MODEL_KEY));

        // The hooks' log may hold what a provider answered.
        let data = root(&stand.home).join("data");
        std::fs::create_dir_all(data.join("logs")).unwrap();
        std::fs::write(data.join("server.pid"), "1").unwrap();
        std::fs::write(data.join("logs").join("saver.log"), format!("2027-01-01T10:00:00.000Z save error for s1: {MODEL_KEY}\n")).unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        std::fs::File::options().write(true).open(data.join("logs").join("saver.log")).unwrap().set_modified(later).unwrap();
        stand.fake.server("up");
        assert_eq!(stand.act(true, "check", Value::Null), Ok(()));
        let view = memory.view(true);
        assert!(view["saveFailed"] == true && !view.to_string().contains(MODEL_KEY));
        assert_eq!(trouble(&view).as_deref(), Some("The last notes could not be saved."));
        assert_eq!(memory.view(false)["saveFailed"], false);

        // Every tool repeats the key and fails, and the engine cannot be ended.
        for command in ["status", "start", "stop", "pause", "resume", "projects", "forget"] {
            stand.fake.says(command, &format!("bad key {MODEL_KEY}"));
            stand.flag(&format!("{command}.fail"));
        }
        std::fs::write(root(&stand.home).join("data").join("server.pid"), "1").unwrap();
        for (name, args) in [
            ("set-model", model("anthropic", "other")),
            ("set-model", model(MODEL_KEY, MODEL_KEY)),
            ("set-model", model("openai", "two\nlines")),
            ("projects", Value::Null),
            ("forget", json!({"bank": MODEL_KEY})),
            ("delete-all", Value::Null),
            ("remove", Value::Null),
        ] {
            let error = stand.act(true, name, args).unwrap_err();
            assert!(!error.is_empty() && !error.contains(MODEL_KEY), "{name}: {error}");
            assert!(!memory.view(true).to_string().contains(MODEL_KEY), "{name}");
        }
        for name in ["start", "check"] {
            assert_eq!(stand.act(true, name, Value::Null), Ok(()));
            assert!(!memory.view(true).to_string().contains(MODEL_KEY), "{name}");
        }
        assert!(!memory.act(true, MODEL_KEY, &json!(MODEL_KEY)).unwrap_err().contains(MODEL_KEY));
        // Fails too, which only the log says.
        stand.tick(false, cx);
        assert!(!memory.view(false).to_string().contains(MODEL_KEY));
    }

    #[gpui::test]
    fn memory_off_and_never_set_up_runs_nothing_creates_nothing_and_refuses_all_but_cancel_stop_and_remove(cx: &mut TestAppContext) {
        let stand = Stand::new("bare", false);
        let memory = &stand.memory;
        std::fs::remove_dir_all(root(&stand.home)).unwrap();
        memory.working.store(true, Ordering::Relaxed);
        for _ in 0..3 {
            stand.shown();
            stand.tick(false, cx);
        }
        let model = json!({"provider": "openai", "model": "m", "key": MODEL_KEY});
        for (name, args) in [
            ("check", Value::Null),
            ("setup", Value::Null),
            ("start", Value::Null),
            ("projects", Value::Null),
            ("set-model", model),
            ("forget", json!({"bank": "b"})),
            ("delete-all", Value::Null),
        ] {
            assert_eq!(memory.act(false, name, &args).unwrap_err(), "Pavii Memory is off", "{name}");
        }
        assert_eq!(Arc::strong_count(memory), 1, "a refused action starts no thread");
        for name in ["cancel", "stop", "remove", "remove"] {
            assert_eq!(stand.act(false, name, Value::Null), Ok(()), "{name}");
        }
        // Turned on it looks for Node, and still writes nothing.
        stand.tick(true, cx);
        stand.tick(false, cx);
        assert!(stand.fake.calls().is_empty());
        assert_eq!(std::fs::read_dir(&stand.home).unwrap().count(), 0, "the home is as it was");
    }

    #[gpui::test]
    fn memory_app_start_renews_an_old_app_folder_once_and_runs_nothing(cx: &mut TestAppContext) {
        for on in [true, false] {
            let stand = Stand::new(&format!("start {on}"), true);
            let src = root(&stand.home).join("app").join("src");
            let (cli, gone) = (src.join("cli.mjs"), src.join("gone.mjs"));
            std::fs::write(&cli, "old").unwrap();
            std::fs::write(&gone, "old").unwrap();
            stand.tick(on, cx);
            assert!(std::fs::read(&cli).unwrap() == include_bytes!("../vendor/pavii-memory/src/cli.mjs"), "switch {on}");
            assert!(!gone.exists(), "switch {on}");
            std::fs::write(&cli, "old").unwrap();
            stand.tick(on, cx);
            assert_eq!(std::fs::read_to_string(&cli).unwrap(), "old", "only at the start");
            assert!(stand.fake.calls().is_empty(), "switch {on}");
        }
    }

    #[gpui::test]
    fn memory_running_setup_is_shown_refused_a_second_time_and_ended_by_off_cancel_and_remove(cx: &mut TestAppContext) {
        let [off, cancel, remove] = ["off", "cancel", "remove"].map(|end| Stand::new(&format!("running {end}"), false));
        for stand in [&off, &cancel, &remove] {
            let memory = &stand.memory;
            stand.tick(true, cx);
            memory.setup.claim().unwrap();
            // Nothing asks an engine that is being replaced.
            memory.working.store(true, Ordering::Relaxed);
            memory.launched.store(true, Ordering::Relaxed);
            stand.shown();
            stand.tick(true, cx);
            assert!(stand.fake.calls().is_empty());
            let view = memory.view(true);
            assert_eq!((&view["state"], &view["step"], &view["setUp"]), (&json!("setting-up"), &json!(1), &json!(false)));
            assert_eq!((&view["done"], &view["total"], &view["reason"]), (&json!(0), &json!(0), &json!("downloading the installer")));
            assert_eq!(memory.act(true, "setup", &Value::Null).unwrap_err(), "Setup is already running");
            assert!(!memory.preparing.load(Ordering::Relaxed) && !memory.setup.cancelled());
        }
        // No work runs behind these, so each waits its whole second for an end: all at the same time.
        let view = cx.update(|cx| off.memory.tick(false, cx));
        assert!(off.memory.setup.cancelled(), "in the same poll");
        assert_eq!((&view["state"], &view["step"], &view["reason"]), (&json!("off"), &Value::Null, &Value::Null));
        let cancelled = cancel.memory.act(true, "cancel", &Value::Null).unwrap();
        // Remove deletes nothing under a setup that has not ended yet.
        let kept = root(&remove.home).join("kept");
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, "x").unwrap();
        let removed = remove.memory.act(false, "remove", &Value::Null).unwrap();
        let stopping = Err("Setup is still stopping. Try again in a moment".to_string());
        assert_eq!((cancelled.recv_blocking(), removed.recv_blocking()), (Ok(Ok(())), Ok(stopping)));
        assert!(cancel.memory.setup.cancelled() && remove.memory.setup.cancelled());
        assert!(kept.exists());
        for stand in [&off, &cancel, &remove] {
            settle(&stand.memory, 1);
        }
    }

    #[gpui::test]
    fn memory_prepared_setup_is_started_once_says_why_it_failed_and_can_be_tried_again(cx: &mut TestAppContext) {
        let stand = Stand::new("failing", false);
        let memory = &stand.memory;
        stand.block_setup();
        stand.tick(true, cx);
        for round in 0..2 {
            // Pressed eight times at once, as from several windows.
            let presses = std::thread::scope(|scope| {
                let presses: Vec<_> = (0..8).map(|_| scope.spawn(|| memory.act(true, "setup", &Value::Null))).collect();
                presses.into_iter().map(|press| press.join().unwrap()).collect::<Vec<_>>()
            });
            settle(memory, 1);
            assert_eq!(stand.fake.calls(), ["stop"], "round {round}: prepared once");
            let (taken, refused): (Vec<_>, Vec<_>) = presses.into_iter().partition(Result::is_ok);
            assert_eq!((taken.len(), refused.len()), (1, 7), "round {round}");
            assert!(refused.into_iter().all(|press| press.unwrap_err() == "Setup is already running"));

            stand.tick(true, cx);
            for press in taken {
                assert_eq!(press.unwrap().recv_blocking(), Ok(Ok(())));
            }
            stand.setup_ends();
            stand.tick(true, cx);
            let view = memory.view(true);
            assert_eq!((&view["state"], &view["setUp"], &view["step"]), (&json!("setup-failed"), &json!(false), &Value::Null));
            let reason = view["reason"].as_str().unwrap();
            assert!(!reason.is_empty() && !reason.contains("h0x-ade") && !reason.contains("cache"), "no path: {reason}");
        }
        stand.tick(false, cx);
        let view = memory.view(false);
        assert_eq!((&view["state"], &view["reason"]), (&json!("off"), &Value::Null));
    }

    #[gpui::test]
    fn memory_setup_does_not_start_after_a_cancel_a_remove_or_an_off_that_came_while_it_was_prepared(cx: &mut TestAppContext) {
        let mut started = Vec::new();
        for what in ["cancel", "remove", "off, then on"] {
            let stand = Stand::new(&format!("dropped {}", what.replace(", then", "")), false);
            let memory = &stand.memory;
            stand.block_setup();
            stand.tick(true, cx);
            let done = if what == "off, then on" {
                let hang = stand.flag("stop.hang");
                let done = memory.act(true, "setup", &Value::Null).unwrap();
                stand.waits_for("stop");
                cx.update(|cx| {
                    memory.tick(false, cx);
                    memory.tick(true, cx);
                });
                std::fs::remove_file(hang).unwrap();
                settle(memory, 1);
                done
            } else {
                let done = memory.act(true, "setup", &Value::Null).unwrap();
                settle(memory, 1);
                assert_eq!(stand.act(true, what, Value::Null), Ok(()));
                done
            };
            if !root(&stand.home).exists() {
                // Blocks a setup as well, now that `cache` is gone.
                std::fs::write(root(&stand.home), "").unwrap();
            }
            stand.tick(true, cx);
            stand.setup_ends();
            assert!(!matches!(done.try_recv(), Err(async_channel::TryRecvError::Empty)), "{what}: the page waits for an answer");
            assert!(!memory.preparing.load(Ordering::Relaxed), "{what}: the next setup would be refused");
            if memory.setup.state() != State::Idle {
                started.push(what);
            }
        }
        assert!(started.is_empty(), "the download starts all the same after: {started:?}");
    }

    #[gpui::test]
    fn memory_off_right_after_setup_ended_leaves_the_engine_off(cx: &mut TestAppContext) {
        for same_poll in [true, false] {
            let stand = Stand::new(&format!("ended {same_poll}"), false);
            let memory = &stand.memory;
            stand.tick(true, cx);
            stand.finish();
            locked(&memory.ticks).setting_up = true;
            cx.update(|cx| {
                if !same_poll {
                    memory.tick(true, cx);
                }
                memory.tick(false, cx);
            });
            settle(memory, 1);
            assert!(stand.fake.calls().ends_with(&["pause".to_owned(), "stop".to_owned()]), "{same_poll}");
            let view = memory.view(false);
            assert_eq!((&view["state"], &view["setUp"]), (&json!("off"), &json!(true)), "{same_poll}");
            stand.shown();
            stand.tick(false, cx);
            assert!(stand.fake.calls().is_empty(), "{same_poll}");
            // The start that setup asked for is not made up for later.
            *locked(&memory.seen) = None;
            stand.tick(true, cx);
            assert_eq!(stand.fake.calls(), ["status --json"], "{same_poll}");
            assert_eq!(memory.view(true)["state"], "resting", "{same_poll}");
        }
    }

    #[gpui::test]
    fn memory_answers_that_come_after_off_or_remove_bring_nothing_back(cx: &mut TestAppContext) {
        let stand = Stand::new("late", true);
        let memory = &stand.memory;
        stand.fake.says("projects", r#"[{"bank":"pavii-memory::shop-0a1b2c3d","notes":3,"last":null}]"#);
        for remove in [false, true] {
            stand.tick(true, cx);
            stand.fake.calls();
            let hang = stand.flag("projects.hang");
            let listed = memory.act(true, "projects", &Value::Null).unwrap();
            stand.waits_for("projects --json");
            cx.update(|cx| memory.tick(false, cx));
            if remove {
                assert_eq!(memory.act(false, "remove", &Value::Null).unwrap().recv_blocking(), Ok(Ok(())));
            }
            std::fs::remove_file(hang).unwrap();
            assert_eq!(listed.recv_blocking(), Ok(Ok(())));
            settle(memory, 1);
            let view = memory.view(true);
            assert_eq!((&view["projects"], &view["setUp"]), (&Value::Null, &json!(!remove)));
            assert_eq!(root(&stand.home).exists(), !remove);
        }
    }

    #[gpui::test]
    fn memory_start_pressed_just_before_off_ends_with_the_engine_stopped(cx: &mut TestAppContext) {
        let stand = Stand::new("pressed", true);
        let memory = &stand.memory;
        stand.tick(true, cx);
        let hang = stand.flag("status.hang");
        let started = memory.act(true, "start", &Value::Null).unwrap();
        stand.waits_for("status --json");
        cx.update(|cx| memory.tick(false, cx));
        std::fs::remove_file(hang).unwrap();
        assert_eq!(started.recv_blocking(), Ok(Ok(())));
        settle(memory, 1);
        assert_eq!(stand.fake.calls(), ["status --json", "start", "pause", "stop"]);
        memory.engine.start();
        assert!(stand.fake.calls().is_empty(), "nor by a press that is late itself");
    }

    #[gpui::test]
    fn memory_delete_all_waits_for_a_refresh_and_deletes_after_it(cx: &mut TestAppContext) {
        let stand = Stand::new("deleting", true);
        let memory = &stand.memory;
        let data = root(&stand.home).join("data");
        std::fs::write(data.join("notes"), "").unwrap();
        stand.tick(true, cx);
        *locked(&memory.projects) = Some(Vec::new());
        let hang = stand.flag("status.hang");
        stand.shown();
        cx.update(|cx| memory.tick(true, cx));
        stand.waits_for("status --json");
        let deleted = memory.act(true, "delete-all", &Value::Null).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(deleted.is_empty() && data.join("notes").exists(), "one at a time");
        std::fs::remove_file(hang).unwrap();
        assert_eq!(deleted.recv_blocking(), Ok(Ok(())));
        settle(memory, 1);
        assert_eq!(stand.fake.calls(), ["status --json", "stop"]);
        assert!(!data.exists());
        let view = memory.view(true);
        assert_eq!((&view["state"], &view["tokensToday"], &view["projects"]), (&json!("resting"), &json!(0), &Value::Null));
    }

    /// Through the functions the window and the page call, with settings.json read as the window reads it.
    #[gpui::test]
    fn memory_follows_the_settings_file_when_something_else_writes_it(cx: &mut TestAppContext) {
        if child_output("memory_follows_the_settings_file_when_something_else_writes_it").is_some() {
            return;
        }
        let stand = Stand::new("file", true);
        assert!(MEMORY.set(stand.memory.clone()).is_ok());
        for (text, on, calls) in [
            ("{}", false, vec![]),
            (r#"{"pavii_memory":true}"#, true, vec!["status --json"]),
            // Half written: the window keeps what it had.
            (r#"{"pavii_memory":fal"#, true, vec![]),
            (r#"{"pavii_memory":"true"}"#, false, vec!["pause", "stop"]),
            ("\u{feff}{\r\n\"pavii_memory\": true\r\n}", true, vec!["status --json"]),
            (r#"{"zoom":1.5}"#, false, vec!["pause", "stop"]),
        ] {
            std::fs::write(crate::settings::path(), text).unwrap();
            if let Ok(person) = crate::settings::load_person() {
                crate::settings::set(crate::settings::Settings::compose(&person, &crate::layout::Look::default(), true));
            }
            cx.update(|cx| tick(cx));
            settle(&stand.memory, 2);
            assert_eq!(stand.fake.calls(), calls, "{text}");
            assert_eq!(view()["state"], if on { "resting" } else { "off" }, "{text}");
            assert_eq!(act("check", &Value::Null).err().as_deref(), (!on).then_some("Pavii Memory is off"), "{text}");
            settle(&stand.memory, 2);
            stand.fake.calls();
        }
    }

    #[gpui::test]
    fn memory_launch_does_not_wait_for_a_hanging_engine_and_only_its_own_home_counts(cx: &mut TestAppContext) {
        if child_output("memory_launch_does_not_wait_for_a_hanging_engine_and_only_its_own_home_counts").is_some() {
            return;
        }
        let stand = Stand::new("hanging", true);
        let memory = &stand.memory;
        assert!(MEMORY.set(memory.clone()).is_ok());
        cx.update(|cx| memory.tick(true, cx));
        settle(memory, 2);
        let hang = stand.flag("status.hang");
        stand.shown();
        cx.update(|cx| memory.tick(true, cx));
        stand.waits_for("status --json");
        let start = Instant::now();
        let env = terminal_env(&stand.home);
        page();
        view();
        agents_working(true);
        cx.update(|cx| memory.tick(true, cx));
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
        assert!(env.is_some() && memory.launched.load(Ordering::Relaxed), "kept for the next refresh");
        std::fs::remove_file(hang).unwrap();
        settle(memory, 2);

        memory.launched.store(false, Ordering::Relaxed);
        let other = stand.bin.join("other home");
        std::fs::create_dir_all(root(&other)).unwrap();
        finish_setup(&other);
        assert_eq!(terminal_env(&other).unwrap()[1].1, root(&other).join("app").to_str().unwrap());
        assert!(!memory.launched.load(Ordering::Relaxed), "a launch of another home does not start this engine");

        assert_eq!(memory.act(true, "remove", &Value::Null).unwrap().recv_blocking(), Ok(Ok(())));
        assert_eq!(terminal_env(&stand.home), None);
        assert!(!memory.launched.load(Ordering::Relaxed));
    }

    #[test]
    fn pavii_memory_variables_hold_an_odd_path_as_it_is() {
        let odd = if cfg!(windows) { "%PATH% ^& (x86) 'a' $HOME \u{65e5}\u{672c}" } else { "%PATH% \"a\" 'b' \\ $HOME `id`;\n \u{65e5}\u{672c}" };
        let home = std::env::temp_dir().join(format!("h0x-ade pavii_memory {} {odd}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(root(&home)).unwrap();
        finish_setup(&home);
        let env = terminal_env(&home);
        std::fs::remove_dir_all(&home).unwrap();
        let [on, app, data, api] = env.unwrap();
        assert_eq!((on.1.as_str(), api.1.as_str()), ("1", "http://127.0.0.1:9177"));
        for (value, name) in [(app.1, "app"), (data.1, "data")] {
            assert_eq!(Path::new(&value), root(&home).join(name));
            assert!(value.contains(odd), "{value}");
        }
    }
}
