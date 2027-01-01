//! The memory engine, driven through Pavii Memory's `cli.mjs` run by Node. Only the `start` child is given
//! the model key; it never goes into argv, a file of ours, a log or an error.
//! `new`, `status` and `agent_launched` return at once. Everything else blocks: call it on a background thread.

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde_json::{Value, json};

use super::{PORT, api, root};

/// The model record's name in the secret store.
const SECRET: &str = "pavii-memory.model";
const CLOUD: [&str; 3] = ["anthropic", "openai", "gemini"];
const LOCAL: [&str; 2] = ["ollama", "lmstudio"];
/// Inherited variables no child gets. The provider libraries read their own where Hindsight sets nothing, which
/// could send the user's key to another address, or use their Claude plan's token.
const REMOVED_ENV: [&str; 8] = ["HINDSIGHT_", "PAVII_MEMORY_", "UV_", "ANTHROPIC_", "CLAUDE_", "OPENAI_", "GOOGLE_", "GEMINI_"];

const VERSION_LIMIT: Duration = Duration::from_secs(10);
const STATUS_LIMIT: Duration = Duration::from_secs(30);
/// `start`, `stop` and the commands that call the engine.
const COMMAND_LIMIT: Duration = Duration::from_secs(120);
const OUTPUT: u64 = 4 << 20;
/// A start still loading after this counts as one that never came up.
const START_LIMIT: Duration = Duration::from_secs(300);
/// A start found stopped later than this may have come up and idled out unseen: not counted.
const UNSEEN: Duration = Duration::from_secs(1800);
const LOW_MEMORY_RETRY: Duration = Duration::from_secs(120);
/// How fresh `data/activity` (touched by every hook) is while an agent works.
const ACTIVE: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    NeedsNode,
    NeedsModel,
    Starting,
    On,
    Resting,
    WaitingMemory,
    ModelProblem,
    Failed,
}

impl State {
    /// The page's word for it.
    pub fn name(self) -> &'static str {
        match self {
            State::NeedsNode => "needs-node",
            State::NeedsModel => "needs-model",
            State::Starting => "starting",
            State::On => "on",
            State::Resting => "resting",
            State::WaitingMemory => "waiting-memory",
            State::ModelProblem => "model-problem",
            State::Failed => "failed",
        }
    }
}

/// What the page shows. Never any part of the key.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub state: State,
    pub tokens_today: u64,
    pub daily_tokens: u64,
    /// `(provider, name)`.
    pub model: Option<(String, String)>,
    /// The last save the hooks tried, in this run of the engine, failed.
    pub save_failed: bool,
}

#[derive(Debug, PartialEq)]
pub struct Project {
    pub bank: String,
    pub name: String,
    pub notes: u64,
    /// ISO date of the last write.
    pub last: Option<String>,
}

/// The one secret entry. No `Debug`: it holds the key.
#[derive(Deserialize)]
struct Record {
    provider: String,
    model: String,
    key: String,
}

/// What operations keep between calls; holding its lock also keeps them one at a time.
#[derive(Default)]
struct Work {
    /// Set by `off` and `stop_for_close`: a late `refresh` must not resume or start.
    off: bool,
    node_found: bool,
    model: Option<(String, String)>,
    tokens_today: u64,
    daily_tokens: u64,
    save_failed: bool,
    /// Starts that never came up.
    failures: u32,
    /// When the start not yet seen up was made.
    started: Option<Instant>,
    /// Not before this, after low memory.
    next_try: Option<Instant>,
    /// When `data/activity` was last touched as "Stop engine" was pressed: that activity starts nothing again.
    halted: Option<SystemTime>,
}

impl Work {
    fn forget_starts(&mut self) {
        self.failures = 0;
        self.started = None;
        self.next_try = None;
    }
}

pub struct Engine {
    app_dir: PathBuf,
    node: PathBuf,
    port: u16,
    work: Mutex<Work>,
    shown: Mutex<Status>,
    /// Something asked for the engine and it has not come up since.
    wanted: AtomicBool,
}

impl Engine {
    pub fn new(app_dir: PathBuf) -> Self {
        let shown = Status { state: State::Resting, tokens_today: 0, daily_tokens: 0, model: None, save_failed: false };
        Engine { app_dir, node: "node".into(), port: PORT, work: Mutex::default(), shown: Mutex::new(shown), wanted: AtomicBool::new(false) }
    }

    /// What the last operation found.
    pub fn status(&self) -> Status {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// A Claude launch from the app: the next `refresh` starts the engine if it is down.
    pub fn agent_launched(&self) {
        self.wanted.store(true, Ordering::Relaxed);
    }

    /// Whether Node.js 20 or newer answers.
    pub fn node_ok(&self) -> bool {
        let Some((true, out)) = self.exec(vec!["--version".into()], Vec::new(), None, VERSION_LIMIT) else { return false };
        let major = out.trim().strip_prefix('v').and_then(|v| v.split('.').next()).and_then(|v| v.parse::<u32>().ok());
        major.is_some_and(|m| m >= 20)
    }

    /// The tick, while the switch is on and setup is done: asks the engine how it is and starts it when due.
    pub fn refresh(&self) -> Status {
        self.update(&mut self.lock());
        self.status()
    }

    /// The button ("Try again", "Projects" while resting): starts now, also after two failed starts.
    pub fn start(&self) {
        let mut work = self.lock();
        let refused = self.status().state == State::ModelProblem;
        self.restart(&mut work, refused);
    }

    /// The switch turned on: resumes; starts only if something wants the engine.
    pub fn on(&self) -> Status {
        {
            let mut work = self.lock();
            work.off = false;
            work.forget_starts();
        }
        self.refresh()
    }

    /// The switch turned off: `pause`, then `stop`. An error if either failed or the engine is still there;
    /// memory stays off all the same.
    pub fn off(&self) -> Result<(), String> {
        let mut work = self.lock();
        work.off = true;
        work.forget_starts();
        self.wanted.store(false, Ordering::Relaxed);
        if !self.cli().is_file() && self.stopped(true) {
            return Ok(());
        }
        let paused = self.command(&["pause"]);
        let stopped = self.command(&["stop"]);
        if paused && stopped && !self.engine_left() { Ok(()) } else { Err("Memory could not be turned off completely".into()) }
    }

    /// Before setup replaces engine/: `stop` without `pause`, whose later `resume` would drop unsaved turns.
    pub fn stop_for_setup(&self) -> Result<(), String> {
        let _work = self.lock();
        if self.cli().is_file() {
            self.command(&["stop"]);
        }
        if self.engine_left() {
            return Err("The memory engine could not be stopped, so setup did not start".into());
        }
        Ok(())
    }

    /// All terminals are closing: `stop` without `pause`, whose later `resume` would drop unsaved turns.
    pub fn stop_for_close(&self) -> Result<(), String> {
        let mut work = self.lock();
        work.off = true;
        // Without it, whatever answers on the port is not ours.
        if !root(&self.app_dir).join("data").join("server.pid").exists() {
            return Ok(());
        }
        let stopped = self.command(&["stop"]);
        if stopped && !self.engine_left() { Ok(()) } else { Err("The memory engine could not be stopped".into()) }
    }

    /// The "Stop engine" button while memory is on: `stop` without `pause`.
    pub fn halt(&self) -> Result<(), String> {
        let mut work = self.lock();
        work.forget_starts();
        self.wanted.store(false, Ordering::Relaxed);
        if !self.command(&["stop"]) || self.engine_left() {
            return Err("The memory engine could not be stopped".into());
        }
        work.halted = modified(&root(&self.app_dir).join("data").join("activity"));
        self.show(&work, State::Resting);
        Ok(())
    }

    /// Whether the files alone say that a stop has happened after all; with the switch off, the pause too.
    pub fn stopped(&self, on: bool) -> bool {
        let data = root(&self.app_dir).join("data");
        !data.join("server.pid").exists() && (on || data.join("disabled").exists() || !data.exists())
    }

    /// Saves the model and, while memory is on, restarts the engine with it; an engine that cannot be stopped is an
    /// error and nothing is saved. An empty `key` keeps the saved one of the same provider.
    pub fn set_model(&self, provider: &str, model: &str, key: &str) -> Result<(), String> {
        let (model, key) = (model.trim(), key.trim());
        let local = LOCAL.contains(&provider);
        if !local && !CLOUD.contains(&provider) {
            return Err("Choose one of the five model providers".into());
        }
        if model.is_empty() || model.chars().chain(key.chars()).any(char::is_control) {
            return Err("Enter the model's name, and the key on one line".into());
        }
        let mut work = self.lock();
        let key = if local {
            String::new()
        } else if !key.is_empty() {
            key.to_owned()
        } else {
            match self.record()? {
                Some(saved) if saved.provider == provider && !saved.key.is_empty() => saved.key,
                _ => return Err("Enter the key for this provider".into()),
            }
        };
        // First, so that the page never shows a new model while the old provider and key are in use.
        let running = !work.off && self.engine_left();
        if running {
            self.command(&["stop"]);
            if self.engine_left() {
                return Err("The memory engine could not be stopped, so the model was not changed".into());
            }
        }
        let record = json!({ "provider": provider, "model": model, "key": key }).to_string();
        crate::secret::put(&self.app_dir, SECRET, &record).map_err(|_| "The key could not be saved".to_owned())?;
        work.model = Some((provider.to_owned(), model.to_owned()));
        if work.off {
            self.show(&work, self.status().state);
            return Ok(());
        }
        self.restart(&mut work, !running);
        Ok(())
    }

    /// The projects with notes. An error while the engine is not up.
    pub fn projects(&self) -> Result<Vec<Project>, String> {
        let failed = || "The memory engine did not list the projects".to_owned();
        let Some((true, out)) = self.cli_run(&["projects", "--json"], Vec::new(), COMMAND_LIMIT) else { return Err(failed()) };
        let banks: Vec<Value> = serde_json::from_str(out.trim()).map_err(|_| failed())?;
        banks
            .iter()
            .map(|b| {
                let bank = b["bank"].as_str().ok_or_else(failed)?;
                Ok(Project { bank: bank.to_owned(), name: folder(bank).to_owned(), notes: b["notes"].as_u64().unwrap_or(0), last: b["last"].as_str().map(str::to_owned) })
            })
            .collect()
    }

    /// Deletes one project's notes.
    pub fn forget(&self, bank: &str) -> Result<(), String> {
        let _work = self.lock();
        // Empty would make the CLI take the bank of its own folder.
        // One argument, so that a name starting with "-" is not taken for an option.
        if !bank.is_empty() && self.command(&["forget", "project", &format!("--bank={bank}"), "--yes"]) {
            Ok(())
        } else {
            Err("The project could not be forgotten".into())
        }
    }

    /// Deletes all notes and logs; the engine stays installed, and paused memory stays paused.
    pub fn delete_all(&self) -> Result<(), String> {
        let mut work = self.lock();
        let Some(root) = real_folder(root(&self.app_dir))? else { return Ok(()) };
        let Some(data) = real_folder(root.join("data"))? else { return Ok(()) };
        self.stop_for_delete()?;
        work.forget_starts();
        self.wanted.store(false, Ordering::Relaxed);
        let flag = data.join("disabled");
        let paused = flag.is_file();
        let deleted = delete(&data);
        // Without the flag, a later `resume` would not drop what was said while paused.
        if paused {
            std::fs::create_dir_all(&data).and_then(|()| std::fs::write(&flag, "")).map_err(|e| format!("{}: {e}", flag.display()))?;
        }
        deleted?;
        work.tokens_today = 0;
        self.show(&work, State::Resting);
        Ok(())
    }

    /// Removes engine, models, notes and the key.
    pub fn remove(&self) -> Result<(), String> {
        let mut work = self.lock();
        let folder = real_folder(root(&self.app_dir))?;
        if folder.is_some() {
            self.stop_for_delete()?;
        }
        // Before the folder: once that is gone, no button is left to try the key again.
        crate::secret::del(&self.app_dir, SECRET).map_err(|_| "The key could not be removed".to_owned())?;
        if let Some(root) = folder {
            delete(&root)?;
        }
        *work = Work { off: work.off, ..Work::default() };
        self.wanted.store(false, Ordering::Relaxed);
        self.show(&work, State::Resting);
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn show(&self, work: &Work, state: State) {
        let save_failed = work.save_failed && matches!(state, State::On | State::ModelProblem);
        let status = Status { state, tokens_today: work.tokens_today, daily_tokens: work.daily_tokens, model: work.model.clone(), save_failed };
        *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = status;
    }

    fn update(&self, work: &mut Work) {
        if !work.off {
            let state = self.check(work);
            self.show(work, state);
        }
    }

    fn restart(&self, work: &mut Work, stop: bool) {
        if work.off {
            return;
        }
        work.forget_starts();
        self.wanted.store(true, Ordering::Relaxed);
        if stop && self.cli().is_file() {
            self.command(&["stop"]);
        }
        self.update(work);
    }

    fn check(&self, work: &mut Work) -> State {
        if !work.node_found {
            work.node_found = self.node_ok();
            if !work.node_found {
                return State::NeedsNode;
            }
        }
        if work.model.is_none() {
            match self.record() {
                Ok(Some(record)) => work.model = Some((record.provider, record.model)),
                Ok(None) => return State::NeedsModel,
                Err(_) => return State::Failed,
            }
        }
        let Some(report) = self.report() else {
            work.node_found = false;
            return State::Failed;
        };
        // Still paused after a `resume` that could not delete a state file: never shown as on.
        if report["paused"].as_bool() == Some(true) && !self.command(&["resume"]) {
            return State::Failed;
        }
        work.tokens_today = report["tokensToday"].as_u64().unwrap_or(0);
        work.daily_tokens = report["dailyTokens"].as_u64().unwrap_or(0);
        match report["server"].as_str() {
            Some("up") => {
                work.forget_starts();
                self.wanted.store(false, Ordering::Relaxed);
                work.save_failed = self.save_failed();
                if self.model_refused() { State::ModelProblem } else { State::On }
            }
            Some("starting") => {
                if work.started.get_or_insert_with(Instant::now).elapsed() > START_LIMIT {
                    self.command(&["stop"]);
                    work.started = None;
                    work.failures += 1;
                }
                if work.failures >= 2 { State::Failed } else { State::Starting }
            }
            Some("stopped" | "low-memory") => {
                if work.started.take().is_some_and(|at| at.elapsed() < UNSEEN) {
                    work.failures += 1;
                }
                if work.failures >= 2 {
                    return State::Failed;
                }
                let activity = root(&self.app_dir).join("data").join("activity");
                if recent(&activity) && modified(&activity) != work.halted {
                    self.wanted.store(true, Ordering::Relaxed);
                }
                if !self.wanted.load(Ordering::Relaxed) {
                    State::Resting
                } else if work.next_try.is_some_and(|at| Instant::now() < at) {
                    State::WaitingMemory
                } else {
                    self.launch(work)
                }
            }
            _ => State::Failed,
        }
    }

    /// Runs `start`, the one child that gets the key.
    fn launch(&self, work: &mut Work) -> State {
        let Ok(Some(record)) = self.record() else { return State::Failed };
        match self.cli_run(&["start"], start_env(&root(&self.app_dir), &record), COMMAND_LIMIT) {
            Some((true, _)) => {
                work.started = Some(Instant::now());
                work.next_try = None;
                State::Starting
            }
            Some((false, out)) if out.contains("low-memory") => {
                work.next_try = Some(Instant::now() + LOW_MEMORY_RETRY);
                State::WaitingMemory
            }
            _ => {
                work.failures += 1;
                if work.failures >= 2 { State::Failed } else { State::Starting }
            }
        }
    }

    fn record(&self) -> Result<Option<Record>, String> {
        let unreadable = || "The saved key could not be read".to_owned();
        let Some(text) = crate::secret::get(&self.app_dir, SECRET).map_err(|_| unreadable())? else { return Ok(None) };
        // Its own error would quote the text, and the key with it.
        serde_json::from_str(&text).map(Some).map_err(|_| unreadable())
    }

    /// `status --json`; None when it did not run or said something else.
    fn report(&self) -> Option<Value> {
        let (true, out) = self.cli_run(&["status", "--json"], Vec::new(), STATUS_LIMIT)? else { return None };
        serde_json::from_str::<Value>(out.trim()).ok().filter(Value::is_object)
    }

    /// The engine's log starts fresh at each start and says this early if the model does not answer.
    /// The rest of the line is never read out: a provider may repeat part of the key there.
    fn model_refused(&self) -> bool {
        let log = root(&self.app_dir).join("data").join("logs").join("server.log");
        let mut head = Vec::new();
        let _ = std::fs::File::open(log).and_then(|file| file.take(1 << 20).read_to_end(&mut head));
        String::from_utf8_lossy(&head).contains("LLM connection verification failed")
    }

    /// Only the kind of the last save's line in the hooks' log is looked at; its text is never shown or logged.
    fn save_failed(&self) -> bool {
        let data = root(&self.app_dir).join("data");
        let log = data.join("logs").join("saver.log");
        // Not newer than server.pid: from an earlier run of the engine.
        if !matches!((modified(&log), modified(&data.join("server.pid"))), (Some(log), Some(pid)) if log > pid) {
            return false;
        }
        let mut tail = Vec::new();
        let _ = std::fs::File::open(log).and_then(|mut file| {
            let start = file.metadata()?.len().saturating_sub(64 << 10);
            file.seek(SeekFrom::Start(start))?;
            file.take(64 << 10).read_to_end(&mut tail)
        });
        let failed = String::from_utf8_lossy(&tail).lines().rev().find_map(|line| {
            let what = line.split_once(' ')?.1;
            if what.starts_with("saved ") {
                Some(false)
            } else {
                (what.starts_with("save failed ") || what.starts_with("save error ")).then_some(true)
            }
        });
        failed == Some(true)
    }

    /// Whether an engine is there: server.pid, which `stop` keeps when it could not end the process it names
    /// (it exits 0 all the same, and that process may still be loading), or an answer on the port.
    fn engine_left(&self) -> bool {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        root(&self.app_dir).join("data").join("server.pid").exists() || TcpStream::connect_timeout(&address, Duration::from_millis(800)).is_ok()
    }

    fn stop_for_delete(&self) -> Result<(), String> {
        if self.cli().is_file() {
            self.command(&["stop"]);
        }
        if self.engine_left() {
            return Err("The memory engine could not be stopped, so nothing was deleted".into());
        }
        Ok(())
    }

    fn cli(&self) -> PathBuf {
        root(&self.app_dir).join("app").join("src").join("cli.mjs")
    }

    /// A command where only success matters.
    fn command(&self, args: &[&str]) -> bool {
        self.cli_run(args, Vec::new(), COMMAND_LIMIT).is_some_and(|(success, _)| success)
    }

    fn cli_run(&self, args: &[&str], extra: Vec<(&'static str, OsString)>, limit: Duration) -> Option<(bool, String)> {
        let root = root(&self.app_dir);
        let mut all = vec![self.cli().into_os_string()];
        all.extend(args.iter().map(OsString::from));
        let mut env: Vec<(&'static str, OsString)> = vec![
            ("PAVII_MEMORY_HOME", root.join("data").into()),
            ("PAVII_MEMORY_API", api(self.port).into()),
            // Without it `status` says "no-command".
            ("PAVII_MEMORY_SERVER_CMD", program(&root).into()),
        ];
        env.extend(extra);
        // Not inside pavii-memory: Windows would hold that folder open.
        self.exec(all, env, Some(&self.app_dir), limit)
    }

    /// Runs Node: whether it exited 0, and its stdout. None if it did not start or outlived `limit`.
    fn exec(&self, args: Vec<OsString>, env: Vec<(&'static str, OsString)>, cwd: Option<&Path>, limit: Duration) -> Option<(bool, String)> {
        let mut command = crate::spawn::command(&self.node);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(cwd) = cwd {
            command.current_dir(cwd);
        }
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if REMOVED_ENV.iter().any(|prefix| upper.starts_with(prefix)) {
                command.env_remove(&name);
            }
        }
        command.envs(env);
        let mut child = command.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let (send, receive) = mpsc::channel();
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = (&mut stdout).take(OUTPUT).read_to_end(&mut out);
            let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            let _ = send.send(out);
        });
        let deadline = Instant::now() + limit;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        // Not a join: a process the child left behind may hold the pipe open.
        let out = receive.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
        Some((status.success(), String::from_utf8_lossy(&out).into_owned()))
    }
}

/// The engine program setup installs.
fn program(root: &Path) -> PathBuf {
    let engine = root.join("engine");
    if cfg!(windows) { engine.join("Scripts").join("hindsight-api.exe") } else { engine.join("bin").join("hindsight-api") }
}

/// What only `start` gets: the model, its key, and the downloaded search models.
fn start_env(root: &Path, record: &Record) -> Vec<(&'static str, OsString)> {
    let embeddings = root.join("models").join("embeddings");
    let reranker = root.join("models").join("reranker");
    let mut env: Vec<(&'static str, OsString)> = vec![
        ("HINDSIGHT_API_LLM_PROVIDER", record.provider.clone().into()),
        ("HINDSIGHT_API_LLM_MODEL", record.model.clone().into()),
        ("HINDSIGHT_API_MCP_ENABLED", "false".into()),
        ("HINDSIGHT_API_ENABLE_BANK_CONFIG_API", "false".into()),
        ("HINDSIGHT_API_EMBEDDINGS_ONNX_MODEL_PATH", embeddings.join("model.onnx").into()),
        ("HINDSIGHT_API_EMBEDDINGS_ONNX_TOKENIZER_NAME_OR_PATH", embeddings.into()),
        ("HINDSIGHT_API_RERANKER_ONNX_MODEL_PATH", reranker.join("model.onnx").into()),
        ("HINDSIGHT_API_RERANKER_ONNX_TOKENIZER_NAME_OR_PATH", reranker.into()),
        ("HF_HUB_OFFLINE", "1".into()),
    ];
    // Local providers have none; Hindsight fills in a placeholder.
    if !record.key.is_empty() {
        env.push(("HINDSIGHT_API_LLM_API_KEY", record.key.clone().into()));
    }
    env
}

/// `pavii-memory::<folder>-<8 hex>` gives `<folder>`; any other bank is shown whole.
fn folder(bank: &str) -> &str {
    bank.strip_prefix("pavii-memory::")
        .and_then(|rest| rest.rsplit_once('-'))
        .filter(|(name, hash)| !name.is_empty() && hash.len() == 8 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .map_or(bank, |(name, _)| name)
}

fn modified(file: &Path) -> Option<SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

fn recent(file: &Path) -> bool {
    let Some(modified) = modified(file) else { return false };
    // Err: written a moment "after now", by the file system's clock.
    modified.elapsed().unwrap_or_else(|e| e.duration()) < ACTIVE
}

/// The folder to delete from: None if there is none, an error if it is a link or not a folder.
fn real_folder(path: PathBuf) -> Result<Option<PathBuf>, String> {
    match std::fs::symlink_metadata(&path) {
        // False for a link to a folder, and for a Windows junction.
        Ok(meta) if meta.is_dir() => Ok(Some(path)),
        Ok(_) => Err(format!("{} is a link or not a folder, so nothing was deleted", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Tries for a few seconds: Windows keeps files of an ending program in use. Links inside are not followed.
fn delete(folder: &Path) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match std::fs::remove_dir_all(folder) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                tries += 1;
                if tries == 10 {
                    return Err(format!("{}: {e}", folder.display()));
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            _ => return Ok(()),
        }
    }
}

#[cfg(test)]
pub(in crate::memory) mod tests {
    use super::*;

    const KEY: &str = "sk-marker-5f0c";

    /// A home, set up as far as the engine looks, whose `node` is a script next to it: it notes the command and
    /// its environment, prints `<command>.txt` and exits 1 while `<command>.fail` exists. It goes no further than
    /// noting the command while `<command>.hang` exists.
    pub(in crate::memory) struct Fake {
        dir: PathBuf,
        pub(in crate::memory) engine: Engine,
    }

    impl Fake {
        pub(in crate::memory) fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("h0x-ade memory engine {tag} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let bin = dir.join("bin");
            let home = dir.join("home");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(root(&home).join("app").join("src")).unwrap();
            std::fs::create_dir_all(root(&home).join("data")).unwrap();
            std::fs::write(root(&home).join("app").join("src").join("cli.mjs"), "").unwrap();
            #[cfg(windows)]
            let node = {
                let node = bin.join("node.cmd");
                let script = [
                    "@echo off",
                    "if \"%~1\"==\"--version\" (",
                    "type \"%~dp0version.txt\"",
                    "exit /b 0",
                    ")",
                    ">>\"%~dp0calls.txt\" echo %~2 %~3 %~4 %~5 %~6",
                    ":wait",
                    "if exist \"%~dp0%~2.hang\" goto wait",
                    "set >\"%~dp0env-%~2.txt\"",
                    "if exist \"%~dp0%~2.txt\" type \"%~dp0%~2.txt\"",
                    "if exist \"%~dp0%~2.fail\" exit /b 1",
                    "exit /b 0",
                    "",
                ];
                std::fs::write(&node, script.join("\r\n")).unwrap();
                node
            };
            #[cfg(unix)]
            let node = {
                use std::os::unix::fs::PermissionsExt;
                let node = bin.join("node");
                let script = [
                    "#!/bin/sh",
                    "d=$(dirname \"$0\")",
                    "if [ \"$1\" = --version ]; then cat \"$d/version.txt\"; exit 0; fi",
                    "shift",
                    "echo \"$*\" >>\"$d/calls.txt\"",
                    "while [ -f \"$d/$1.hang\" ]; do sleep 0.02; done",
                    "env >\"$d/env-$1.txt\"",
                    "if [ -f \"$d/$1.txt\" ]; then cat \"$d/$1.txt\"; fi",
                    "if [ -f \"$d/$1.fail\" ]; then exit 1; fi",
                    "exit 0",
                    "",
                ];
                std::fs::write(&node, script.join("\n")).unwrap();
                std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
                node
            };
            // A port nothing listens on.
            let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let fake = Fake { dir, engine: Engine { node, port, ..Engine::new(home) } };
            fake.says("version", "v22.1.0");
            fake.server("stopped");
            fake
        }

        pub(in crate::memory) fn says(&self, name: &str, text: &str) {
            std::fs::write(self.dir.join("bin").join(format!("{name}.txt")), text).unwrap();
        }

        pub(in crate::memory) fn server(&self, server: &str) {
            self.says("status", &json!({ "server": server, "tokensToday": 12, "dailyTokens": 100, "paused": false }).to_string());
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.dir.join("bin").join(name)).unwrap_or_default()
        }

        pub(in crate::memory) fn calls(&self) -> Vec<String> {
            let calls = self.read("calls.txt").lines().map(|l| l.trim().to_owned()).collect();
            let _ = std::fs::remove_file(self.dir.join("bin").join("calls.txt"));
            calls
        }

        fn root(&self) -> PathBuf {
            root(&self.engine.app_dir)
        }

        /// Creates `name` (`<command>.fail` or `<command>.hang`) next to the script.
        fn flag(&self, name: &str) -> PathBuf {
            let flag = self.dir.join("bin").join(name);
            std::fs::write(&flag, "").unwrap();
            flag
        }

        /// Whether the script notes `command` within a few seconds.
        fn waits_for(&self, command: &str) -> bool {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !self.read("calls.txt").lines().any(|l| l.trim() == command) {
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            true
        }

        /// `stop_for_close` with server.pid there, which goes while `stop` runs, as the real one does it.
        fn closes(&self) -> Result<(), String> {
            let pid = self.root().join("data").join("server.pid");
            std::fs::write(&pid, "1").unwrap();
            let hang = self.flag("stop.hang");
            std::thread::scope(|scope| {
                let close = scope.spawn(|| self.engine.stop_for_close());
                let began = self.waits_for("stop");
                std::fs::remove_file(&pid).unwrap();
                std::fs::remove_file(&hang).unwrap();
                assert!(began);
                close.join().unwrap()
            })
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn the_key_reaches_only_the_start_child() {
        // Its own process: the variables to be removed must be inherited, and `set_var` would race other tests.
        const CHILD: &str = "H0X_MEMORY_KEY_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "memory::engine::tests::the_key_reaches_only_the_start_child", "--nocapture"])
                .env(CHILD, "1")
                .env("ANTHROPIC_BASE_URL", "http://inherited.invalid")
                .env("ANTHROPIC_AUTH_TOKEN", "inherited-token")
                .env("Openai_Base_Url", "http://inherited.invalid")
                .output()
                .unwrap();
            let out = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let fake = Fake::new("key");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        assert_eq!(fake.calls(), ["stop", "status --json", "start"]);
        for child in ["env-stop.txt", "env-status.txt", "env-start.txt"] {
            let env = fake.read(child);
            assert!(!env.is_empty() && !env.contains("inherited"), "{child}");
        }
        assert!(fake.read("env-start.txt").contains(&format!("HINDSIGHT_API_LLM_API_KEY={KEY}")));
        assert!(!fake.read("env-status.txt").contains(KEY) && !fake.read("env-stop.txt").contains(KEY));
        let status = fake.engine.status();
        assert_eq!((status.state, status.tokens_today, status.daily_tokens), (State::Starting, 12, 100));
        assert_eq!(status.model, Some(("openai".into(), "small".into())));
        assert!(!format!("{status:?}").contains(KEY));
        assert_eq!(fake.engine.set_model("anthropic", "other", ""), Err("Enter the key for this provider".into()));
        assert_eq!(fake.engine.set_model("openai", "bigger", ""), Ok(()), "the same provider keeps its key");
        assert!(fake.read("env-start.txt").contains(KEY));
        std::fs::remove_file(fake.dir.join("bin").join("env-start.txt")).unwrap();
        assert_eq!(fake.engine.set_model("ollama", "llama", ""), Ok(()));
        assert!(fake.read("env-start.txt").contains("HINDSIGHT_API_LLM_PROVIDER=ollama"));
        assert!(!fake.read("env-start.txt").contains("HINDSIGHT_API_LLM_API_KEY"));
    }

    #[test]
    fn two_starts_that_never_come_up_fail_until_the_button() {
        let fake = Fake::new("starts");
        assert_eq!(fake.engine.refresh().state, State::NeedsModel);
        fake.engine.set_model("ollama", "llama", "").unwrap();
        assert_eq!(fake.engine.refresh().state, State::Starting);
        assert_eq!(fake.engine.refresh().state, State::Failed);
        fake.calls();
        assert_eq!(fake.engine.refresh().state, State::Failed);
        assert_eq!(fake.calls(), ["status --json"], "no third start");
        fake.engine.start();
        assert_eq!(fake.calls(), ["status --json", "start"]);
        fake.server("up");
        assert_eq!(fake.engine.refresh().state, State::On);
        fake.server("stopped");
        assert_eq!(fake.engine.refresh().state, State::Resting, "an idle stop is not a failure");
        fake.says("status", "{");
        assert_eq!(fake.engine.refresh().state, State::Failed);
    }

    #[test]
    fn low_memory_waits_two_minutes_and_an_old_node_is_not_enough() {
        let fake = Fake::new("low");
        fake.says("version", "v18.20.0");
        assert_eq!(fake.engine.refresh().state, State::NeedsNode);
        fake.says("version", "v20.0.0");
        fake.server("low-memory");
        fake.says("start", "memory server: low-memory");
        std::fs::write(fake.dir.join("bin").join("start.fail"), "").unwrap();
        fake.engine.set_model("ollama", "llama", "").unwrap();
        assert_eq!(fake.engine.status().state, State::WaitingMemory);
        fake.calls();
        assert_eq!(fake.engine.refresh().state, State::WaitingMemory);
        assert_eq!(fake.calls(), ["status --json"], "not before two minutes");
        fake.engine.lock().next_try = Some(Instant::now());
        assert_eq!(fake.engine.refresh().state, State::WaitingMemory);
        assert_eq!(fake.calls(), ["status --json", "start"]);
    }

    #[test]
    fn nothing_is_deleted_while_the_engine_answers_and_delete_all_keeps_the_pause() {
        let mut fake = Fake::new("delete");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        fake.engine.port = listener.local_addr().unwrap().port();
        let notes = fake.root().join("data").join("notes");
        let flag = fake.root().join("data").join("disabled");
        std::fs::write(&notes, "").unwrap();
        std::fs::write(&flag, "").unwrap();
        assert!(fake.engine.delete_all().is_err() && fake.engine.remove().is_err());
        assert!(notes.exists());
        drop(listener);
        fake.engine.delete_all().unwrap();
        assert!(!notes.exists() && flag.is_file() && fake.root().join("app").exists());
        fake.engine.remove().unwrap();
        assert!(!fake.root().exists() && fake.engine.app_dir.exists());
    }

    #[test]
    fn a_project_is_named_after_its_folder() {
        assert_eq!(folder("pavii-memory::my-app-0a1b2c3d"), "my-app");
        for other in ["pavii-memory::my-app", "pavii-memory::-0a1b2c3d", "chosen-by-hand"] {
            assert_eq!(folder(other), other);
        }
    }

    /// A folder link that needs no special rights: a junction on Windows.
    fn link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(crate::spawn::command("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success());
    }

    #[test]
    fn no_other_child_no_file_and_no_error_has_the_key_and_no_inherited_provider_variable_gets_through() {
        const CHILD: &str = "H0X_MEMORY_ENV_CHILD";
        const INHERITED: &str = "from-outside-7c1e";
        if std::env::var_os(CHILD).is_none() {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            let name = "memory::engine::tests::no_other_child_no_file_and_no_error_has_the_key_and_no_inherited_provider_variable_gets_through";
            command.args(["--exact", name, "--nocapture"]).env(CHILD, "1");
            for prefix in ["ANTHROPIC_", "OPENAI_", "GOOGLE_", "GEMINI_", "CLAUDE_", "HINDSIGHT_", "UV_", "PAVII_MEMORY_"] {
                let (first, rest) = prefix.split_at(1);
                command.env(format!("{prefix}BIG"), INHERITED);
                command.env(format!("{}small", prefix.to_lowercase()), INHERITED);
                command.env(format!("{first}{}Mixed", rest.to_lowercase()), INHERITED);
            }
            let output = command.output().unwrap();
            let out = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }

        fn files_with_the_key(folder: &Path, found: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                // The secret store.
                if path.ends_with("secrets") {
                    continue;
                }
                if path.is_dir() {
                    files_with_the_key(&path, found);
                } else if std::fs::read(&path).unwrap().windows(KEY.len()).any(|w| w == KEY.as_bytes()) {
                    found.push(path);
                }
            }
        }

        let fake = Fake::new("everywhere");
        let bank = "pavii-memory::shop-0a1b2c3d";
        fake.says("projects", "[]");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        fake.says("status", r#"{"server":"up","paused":true}"#);
        fake.engine.refresh();
        fake.engine.projects().unwrap();
        fake.engine.forget(bank).unwrap();
        fake.engine.off().unwrap();
        for child in ["start", "status", "stop", "pause", "resume", "projects", "forget"] {
            let env = fake.read(&format!("env-{child}.txt"));
            assert!(!env.is_empty() && !env.contains(INHERITED), "{child}");
            assert_eq!(env.contains(KEY), child == "start", "{child}");
            assert_eq!(env.contains("HINDSIGHT_API_LLM"), child == "start", "{child}");
        }
        assert!(!fake.read("calls.txt").contains(KEY), "never an argument");

        // Tools that repeat the key when they fail.
        for command in ["status", "stop", "pause", "resume", "projects", "forget", "start"] {
            fake.says(command, &format!("bad key {KEY}"));
            fake.flag(&format!("{command}.fail"));
        }
        std::fs::write(fake.root().join("data").join("server.pid"), "1").unwrap();
        let errors = [
            fake.engine.off().unwrap_err(),
            fake.engine.projects().unwrap_err(),
            fake.engine.forget(bank).unwrap_err(),
            fake.engine.delete_all().unwrap_err(),
            fake.engine.remove().unwrap_err(),
            fake.engine.set_model("gemini", "small", "").unwrap_err(),
            fake.engine.set_model(KEY, "small", KEY).unwrap_err(),
        ];
        assert!(errors.iter().all(|e| !e.contains(KEY)), "{errors:?}");
        assert!(!format!("{:?}", fake.engine.on()).contains(KEY));

        let mut found = Vec::new();
        files_with_the_key(&fake.engine.app_dir, &mut found);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_refused_model_is_a_model_problem_whose_words_are_never_shown() {
        let fake = Fake::new("refused");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        fake.server("up");
        let logs = fake.root().join("data").join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut log = b"\xff\xfe start\nLLM connection verification failed: bad key ".to_vec();
        log.extend_from_slice(KEY.as_bytes());
        std::fs::write(logs.join("server.log"), log).unwrap();
        let status = fake.engine.refresh();
        assert_eq!(status.state, State::ModelProblem);
        assert!(!format!("{status:?}").contains(KEY));
        fake.calls();
        fake.engine.start();
        assert_eq!(fake.calls(), ["stop", "status --json"], "the button ends the refused engine first");
        std::fs::write(logs.join("server.log"), "").unwrap();
        assert_eq!(fake.engine.refresh().state, State::On);
    }

    #[test]
    fn a_refused_set_model_changes_nothing_and_a_local_provider_drops_the_key() {
        let fake = Fake::new("values");
        fake.engine.set_model("openai", "  small \n", &format!(" {KEY}\r\n")).unwrap();
        fake.calls();
        let two_lines = format!("{KEY}\nsecond");
        for (provider, model, key) in [
            ("", "m", KEY),
            ("OpenAI", "m", KEY),
            ("openai ", "m", KEY),
            ("mistral", "m", KEY),
            ("openai", "", KEY),
            ("openai", " \t\r\n ", KEY),
            ("openai", "a\nb", KEY),
            ("openai", "a\0b", KEY),
            ("openai", "m", two_lines.as_str()),
            ("ollama", "", ""),
            ("lmstudio", "a\r\nb", ""),
            ("anthropic", "m", ""),
            ("gemini", "m", " \t "),
        ] {
            let error = fake.engine.set_model(provider, model, key).unwrap_err();
            assert!(!error.contains(KEY), "{provider:?} {model:?}");
            let record = fake.engine.record().unwrap().unwrap();
            assert!((record.provider.as_str(), record.model.as_str(), record.key.as_str()) == ("openai", "small", KEY), "{provider:?} {model:?}");
        }
        assert!(fake.calls().is_empty());
        assert_eq!(fake.engine.status().model, Some(("openai".into(), "small".into())));

        std::fs::remove_file(fake.dir.join("bin").join("env-start.txt")).unwrap();
        fake.engine.set_model("lmstudio", "qwen", KEY).unwrap();
        assert!(fake.read("env-start.txt").contains("HINDSIGHT_API_LLM_MODEL=qwen"));
        assert!(!fake.read("env-start.txt").contains(KEY));
        assert!(fake.engine.record().unwrap().unwrap().key.is_empty());
        assert!(fake.engine.set_model("openai", "small", "").is_err(), "that key is gone");
    }

    #[test]
    fn a_model_that_cannot_be_saved_is_an_error_and_starts_nothing() {
        let fake = Fake::new("unsaved");
        std::fs::write(fake.engine.app_dir.join("secrets"), "").unwrap();
        let error = fake.engine.set_model("openai", "small", KEY).unwrap_err();
        assert!(!error.contains(KEY));
        assert!(fake.calls().is_empty());
        assert_eq!(fake.engine.status().model, None);
    }

    #[test]
    fn a_very_long_model_and_key_end_as_failed_and_a_normal_one_works_again() {
        let fake = Fake::new("long");
        let long = |c: &str| c.repeat(2 << 20);
        fake.engine.set_model("openai", &long("m"), &long("k")).unwrap();
        fake.engine.refresh();
        assert_eq!(fake.engine.refresh().state, State::Failed, "two starts, or two that could not be made");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        assert_eq!(fake.engine.status().state, State::Starting);
        fake.server("up");
        assert_eq!(fake.engine.refresh().state, State::On);
    }

    #[test]
    fn a_broken_status_is_failed_and_starts_nothing() {
        let fake = Fake::new("status");
        fake.server("up");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        fake.engine.agent_launched();
        let status = fake.dir.join("bin").join("status.txt");
        let mut huge = br#"{"server":"up","note":""#.to_vec();
        huge.resize(OUTPUT as usize + 4096, b'x');
        huge.extend_from_slice(br#""}"#);
        let deep = "[".repeat(200_000);
        let broken: [&[u8]; 15] = [
            b"",
            b" \r\n",
            b"null",
            b"[]",
            b"{}",
            br#""up""#,
            br#"{"server":null}"#,
            br#"{"server":5}"#,
            br#"{"server":["up"]}"#,
            br#"{"server":"no-command"}"#,
            br#"{"server":"up""#,
            br#"{"server":"up"}{"server":"up"}"#,
            b"\xc0\x80\xff",
            &huge,
            deep.as_bytes(),
        ];
        for output in broken {
            std::fs::write(&status, output).unwrap();
            let head = String::from_utf8_lossy(&output[..output.len().min(40)]).into_owned();
            assert_eq!(fake.engine.refresh().state, State::Failed, "{head}");
        }
        fake.server("up");
        let fail = fake.flag("status.fail");
        assert_eq!(fake.engine.refresh().state, State::Failed, "good words, but exit code 1");
        std::fs::remove_file(fail).unwrap();
        assert!(!fake.calls().contains(&"start".to_owned()));

        // Only the numbers are wrong, or there are bytes that are not text in a part nobody reads.
        for output in [&br#"{"server":"up","tokensToday":"many","dailyTokens":-1,"paused":"yes"}"#[..], b"{\"server\":\"up\",\"tokensToday\":1e300,\"bank\":\"\xff\"}"] {
            std::fs::write(&status, output).unwrap();
            let shown = fake.engine.refresh();
            assert_eq!((shown.state, shown.tokens_today, shown.daily_tokens), (State::On, 0, 0));
        }
    }

    #[test]
    fn broken_projects_are_an_error_not_an_empty_list() {
        let fake = Fake::new("projects");
        for output in ["", "null", "{}", "[", "[1]", "[null]", r#"[{"notes":3}]"#, r#"[{"bank":5}]"#, r#"{"bank":"a"}"#, "[] []"] {
            fake.says("projects", output);
            assert!(fake.engine.projects().is_err(), "{output}");
        }
        let mut huge = br#"[{"bank":""#.to_vec();
        huge.resize(OUTPUT as usize + 4096, b'x');
        huge.extend_from_slice(br#""}]"#);
        std::fs::write(fake.dir.join("bin").join("projects.txt"), huge).unwrap();
        assert!(fake.engine.projects().is_err());
        fake.says("projects", "[]");
        assert_eq!(fake.engine.projects(), Ok(Vec::new()));
        fake.says("projects", r#"[{"bank":"pavii-memory::shop-0a1b2c3d","notes":"3","last":7},{"bank":"b","notes":2,"last":"2026-12-30"}]"#);
        let project = |bank: &str, name: &str, notes, last: Option<&str>| Project { bank: bank.into(), name: name.into(), notes, last: last.map(str::to_owned) };
        let expected = vec![project("pavii-memory::shop-0a1b2c3d", "shop", 0, None), project("b", "b", 2, Some("2026-12-30"))];
        assert_eq!(fake.engine.projects(), Ok(expected));
        fake.flag("projects.fail");
        assert!(fake.engine.projects().is_err(), "good words, but exit code 1");
    }

    #[test]
    fn a_child_that_outlives_its_limit_is_ended() {
        let fake = Fake::new("limit");
        fake.server("up");
        let hang = fake.flag("status.hang");
        let begun = Instant::now();
        assert!(fake.engine.cli_run(&["status", "--json"], Vec::new(), Duration::from_millis(500)).is_none());
        assert!(begun.elapsed() < Duration::from_secs(10));
        std::fs::remove_file(hang).unwrap();
        std::thread::sleep(Duration::from_millis(400));
        assert!(fake.read("env-status.txt").is_empty(), "a child still running would go on now");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        assert_eq!(fake.engine.status().state, State::On);
    }

    #[test]
    fn a_damaged_model_record_is_failed_until_a_new_key() {
        let fake = Fake::new("record");
        let secrets = fake.engine.app_dir.join("secrets");
        let refused = |what: &str| {
            fake.engine.agent_launched();
            assert_eq!(fake.engine.refresh().state, State::Failed, "{what}");
            let error = fake.engine.set_model("openai", "small", "").unwrap_err();
            assert!(!error.contains(KEY), "{what}: {error}");
            assert!(fake.calls().is_empty(), "{what}");
        };
        let cut = format!(r#"{{"provider":"openai","model":"small","key":"{KEY}"#);
        let wrong = format!(r#"{{"provider":"openai","model":["{KEY}"],"key":5}}"#);
        for text in ["{", "null", "[]", r#"{"provider":"openai"}"#, &cut, &wrong] {
            crate::secret::put(&fake.engine.app_dir, SECRET, text).unwrap();
            refused(text);
        }
        for entry in std::fs::read_dir(&secrets).unwrap() {
            std::fs::write(entry.unwrap().path(), [0xff, 0x00, 0xc0, 0x80]).unwrap();
        }
        refused("bytes that are not text");

        // Readable, but no program can be given such a variable.
        crate::secret::put(&fake.engine.app_dir, SECRET, r#"{"provider":"openai","model":"a\u0000b","key":"k"}"#).unwrap();
        fake.engine.refresh();
        assert_eq!(fake.engine.refresh().state, State::Failed);
        assert!(!fake.calls().contains(&"start".to_owned()));

        fake.engine.set_model("openai", "small", KEY).unwrap();
        assert_eq!(fake.engine.status().state, State::Starting);
    }

    #[test]
    fn while_off_nothing_starts_and_on_starts_only_when_something_wants_it() {
        let fake = Fake::new("off");
        let activity = fake.root().join("data").join("activity");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        fake.calls();
        assert_eq!(fake.engine.off(), Ok(()));
        assert_eq!(fake.calls(), ["pause", "stop"]);
        std::fs::write(&activity, "").unwrap();
        fake.engine.agent_launched();
        fake.engine.refresh();
        fake.engine.start();
        fake.engine.set_model("ollama", "other", "").unwrap();
        assert!(fake.calls().is_empty());
        assert_eq!(fake.engine.status().model, Some(("ollama".into(), "other".into())), "saved for later");

        std::fs::remove_file(&activity).unwrap();
        assert_eq!(fake.engine.off(), Ok(()), "off again");
        fake.calls();
        assert_eq!(fake.engine.on().state, State::Resting);
        assert_eq!(fake.calls(), ["status --json"]);
        std::fs::write(&activity, "").unwrap();
        assert_eq!(fake.engine.refresh().state, State::Starting, "an agent is working");
        fake.calls();

        fake.says("status", r#"{"server":"up","paused":true}"#);
        assert_eq!(fake.engine.on().state, State::On);
        assert_eq!(fake.calls(), ["status --json", "resume"]);
        fake.flag("resume.fail");
        assert_eq!(fake.engine.refresh().state, State::Failed, "still paused");
        fake.calls();

        for command in ["pause", "stop"] {
            let fail = fake.flag(&format!("{command}.fail"));
            assert!(fake.engine.off().is_err(), "{command}");
            assert_eq!(fake.calls(), ["pause", "stop"], "both are tried");
            fake.engine.refresh();
            assert!(fake.calls().is_empty(), "off all the same");
            std::fs::remove_file(fail).unwrap();
        }
        std::fs::remove_dir_all(fake.root().join("app")).unwrap();
        assert_eq!(fake.engine.off(), Ok(()), "nothing installed");
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn off_is_an_error_while_the_engine_could_not_be_stopped() {
        let fake = Fake::new("off kept");
        // `stop` exits 0 also when it could not end the engine; it then keeps this file.
        std::fs::write(fake.root().join("data").join("server.pid"), "1").unwrap();
        assert!(fake.engine.off().is_err());
        assert_eq!(fake.calls(), ["pause", "stop"]);
        // Nor is it off because cli.mjs is gone.
        std::fs::remove_dir_all(fake.root().join("app")).unwrap();
        assert!(fake.engine.off().is_err());
    }

    #[test]
    fn a_failed_save_is_known_from_the_last_save_in_a_log_of_this_run() {
        let fake = Fake::new("saves");
        fake.server("up");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        let data = fake.root().join("data");
        let (pid, log) = (data.join("server.pid"), data.join("logs").join("saver.log"));
        std::fs::create_dir_all(data.join("logs")).unwrap();
        let started = std::time::SystemTime::now() - Duration::from_secs(600);
        let stamp = |file: &Path, at| std::fs::File::options().write(true).open(file).unwrap().set_modified(at).unwrap();
        let failed = || {
            let status = fake.engine.refresh();
            assert_eq!(status.state, State::On);
            assert!(!format!("{status:?}").contains(KEY));
            status.save_failed
        };
        std::fs::write(&pid, "1").unwrap();
        stamp(&pid, started);
        assert!(!failed(), "no log");

        let line = |what: &str| format!("2027-01-01T10:00:00.000Z {what}\n");
        let saved = line("saved s1 piece 2: 3 turns, 900 chars, tokens in 10 out 5 (today 15)");
        let refused = line("save failed for s1: HTTP 500");
        let error = line(&format!("save error for s1: {KEY} at C:/Users/x\nand a second line"));
        let limit = line("daily limit reached (9 tokens); session s1 keeps 2 unsaved turns for later");
        let odd = [b"2027-01-01T10:00:00.000Z save error for s1: \xff\xfe".as_slice(), "\u{e9}\n".as_bytes()].concat();
        let long = saved.repeat(1000);
        assert!(long.len() > 64 << 10);
        // Over 64 KB in one line of two-byte letters: what is read starts inside it.
        let cut = line(&format!("save error for s1: {}", "\u{e9}".repeat(40_000)));
        for (what, text, want) in [
            ("empty", Vec::new(), false),
            ("saved", saved.clone().into_bytes(), false),
            ("refused", [&*saved, &*refused].concat().into_bytes(), true),
            ("saved again", [&*refused, &*error, &*saved].concat().into_bytes(), false),
            ("error", [&*saved, &*error].concat().into_bytes(), true),
            ("the limit after a failure", [&*refused, &*limit].concat().into_bytes(), true),
            ("the limit after a save", [&*refused, &*saved, &*limit].concat().into_bytes(), false),
            ("not UTF-8", odd, true),
            ("failed before a long log", [&*refused, &*long].concat().into_bytes(), false),
            ("failed after a long log", [&*long, &*refused].concat().into_bytes(), true),
            ("saved after a cut line", [&*cut, &*saved].concat().into_bytes(), false),
            ("failed after a cut line", [&*cut, &*refused].concat().into_bytes(), true),
        ] {
            std::fs::write(&log, text).unwrap();
            stamp(&log, started + Duration::from_secs(60));
            assert_eq!(failed(), want, "{what}");
        }

        // The log still ends with a failure.
        fake.server("stopped");
        let status = fake.engine.refresh();
        assert_eq!((status.state, status.save_failed), (State::Resting, false));
        fake.server("up");
        for (what, at) in [("an earlier run", started - Duration::from_secs(60)), ("the same time", started)] {
            stamp(&log, at);
            assert!(!failed(), "{what}");
        }
        stamp(&log, started + Duration::from_secs(60));
        assert!(failed());
        std::fs::remove_file(&pid).unwrap();
        assert!(!failed(), "no server.pid");
    }

    #[test]
    fn a_new_model_is_not_saved_while_the_old_engine_could_not_be_stopped() {
        let fake = Fake::new("model kept");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        fake.calls();
        std::fs::write(fake.root().join("data").join("server.pid"), "1").unwrap();
        let refused = "The memory engine could not be stopped, so the model was not changed";
        assert_eq!(fake.engine.set_model("ollama", "llama", ""), Err(refused.into()));
        assert_eq!(fake.calls(), ["stop"], "nothing is started");
        let record = fake.engine.record().unwrap().unwrap();
        assert!((record.provider.as_str(), record.model.as_str(), record.key.as_str()) == ("openai", "small", KEY));
        assert_eq!(fake.engine.status().model, Some(("openai".into(), "small".into())));
    }

    #[test]
    fn stopping_for_setup_does_not_pause_and_fails_while_the_engine_is_left() {
        let fake = Fake::new("setup stop");
        assert_eq!(fake.engine.stop_for_setup(), Ok(()));
        assert_eq!(fake.calls(), ["stop"]);
        std::fs::write(fake.root().join("data").join("server.pid"), "1").unwrap();
        let refused = "The memory engine could not be stopped, so setup did not start";
        assert_eq!(fake.engine.stop_for_setup(), Err(refused.into()));
        assert_eq!(fake.calls(), ["stop"]);
    }

    #[test]
    fn a_pressed_stop_lasts_until_an_agent_works_again() {
        let fake = Fake::new("halt");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        let activity = fake.root().join("data").join("activity");
        let touched = |ago| {
            std::fs::write(&activity, "").unwrap();
            std::fs::File::options().write(true).open(&activity).unwrap().set_modified(SystemTime::now() - Duration::from_secs(ago)).unwrap();
        };
        touched(60);
        fake.engine.halt().unwrap();
        fake.calls();
        assert_eq!(fake.engine.refresh().state, State::Resting);
        assert_eq!(fake.calls(), ["status --json"], "the activity before the stop");
        touched(5);
        assert_eq!(fake.engine.refresh().state, State::Starting);
        assert_eq!(fake.calls(), ["status --json", "start"]);
    }

    #[test]
    fn closing_stops_only_our_engine_until_the_next_run_and_loses_nothing() {
        let mut fake = Fake::new("close Jos\u{e9} \u{65e5}\u{672c}");
        let data = fake.root().join("data");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        fake.calls();

        let never = fake.dir.join("never set up");
        let bare = Engine { node: fake.engine.node.clone(), port: fake.engine.port, ..Engine::new(never.clone()) };
        assert_eq!(bare.stop_for_close(), Ok(()));
        assert!(!never.exists());
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let free = std::mem::replace(&mut fake.engine.port, other.local_addr().unwrap().port());
        assert_eq!(fake.engine.stop_for_close(), Ok(()));
        assert!(fake.calls().is_empty(), "no server.pid, so not ours");
        assert!(other.accept().is_err(), "nor is it asked");
        fake.engine.port = free;

        std::fs::write(data.join("unsaved"), "a turn").unwrap();
        std::fs::write(data.join("activity"), "").unwrap();
        assert_eq!(fake.closes(), Ok(()));
        assert_eq!(fake.calls(), ["stop"], "never a pause");
        assert_eq!(std::fs::read_to_string(data.join("unsaved")).unwrap(), "a turn");
        assert!(!data.join("disabled").exists());

        fake.engine.agent_launched();
        fake.engine.refresh();
        fake.engine.start();
        assert_eq!(fake.engine.stop_for_close(), Ok(()), "closed again");
        assert!(fake.calls().is_empty(), "nothing starts it in this run");

        let next = Engine { node: fake.engine.node.clone(), port: free, ..Engine::new(fake.engine.app_dir.clone()) };
        assert_eq!(next.refresh().state, State::Starting);
        assert_eq!(fake.calls(), ["status --json", "start"], "no resume, which would drop unsaved turns");
    }

    #[test]
    fn closing_says_plainly_that_the_engine_was_not_stopped() {
        let mut fake = Fake::new("close failed");
        let refused: Result<(), String> = Err("The memory engine could not be stopped".into());
        let pid = fake.root().join("data").join("server.pid");
        // `stop` exits 0 also when it leaves the engine and this file alone.
        for text in ["1", "", "{\"pid\": \u{0}"] {
            std::fs::write(&pid, text).unwrap();
            assert_eq!(fake.engine.stop_for_close(), refused, "{text:?}");
            assert_eq!(fake.calls(), ["stop"], "{text:?}");
            assert_eq!(std::fs::read_to_string(&pid).unwrap(), text);
        }

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free = std::mem::replace(&mut fake.engine.port, listener.local_addr().unwrap().port());
        assert_eq!(fake.closes(), refused, "the port still answers");
        assert_eq!(fake.calls(), ["stop"]);
        fake.engine.port = free;

        // As Node ends when cli.mjs is missing. For `off` that means nothing is installed; here an engine runs.
        std::fs::remove_dir_all(fake.root().join("app")).unwrap();
        fake.flag("stop.fail");
        assert_eq!(fake.closes(), refused);
        fake.calls();
        fake.engine.agent_launched();
        fake.engine.refresh();
        assert!(fake.calls().is_empty(), "nothing starts after a failed stop either");
    }

    #[test]
    fn off_during_a_start_ends_as_off() {
        let fake = Fake::new("off during");
        fake.server("up");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        fake.server("stopped");
        fake.calls();
        let hang = fake.flag("start.hang");
        std::thread::scope(|scope| {
            let start = scope.spawn(|| fake.engine.start());
            let began = fake.waits_for("start");
            let off = scope.spawn(|| fake.engine.off());
            fake.engine.agent_launched();
            fake.engine.status();
            std::fs::remove_file(&hang).unwrap();
            assert!(began);
            start.join().unwrap();
            assert_eq!(off.join().unwrap(), Ok(()));
        });
        assert_eq!(fake.calls(), ["status --json", "start", "pause", "stop"]);
        fake.engine.agent_launched();
        fake.engine.refresh();
        assert!(fake.calls().is_empty());
    }

    #[test]
    fn many_calls_at_once_start_one_engine() {
        let fake = Fake::new("many");
        fake.server("up");
        fake.engine.set_model("ollama", "llama", "").unwrap();
        fake.server("stopped");
        fake.calls();
        let hang = fake.flag("start.hang");
        std::thread::scope(|scope| {
            scope.spawn(|| fake.engine.start());
            let began = fake.waits_for("start");
            // What the engine answers from now on.
            fake.server("starting");
            for _ in 0..4 {
                scope.spawn(|| {
                    fake.engine.agent_launched();
                    fake.engine.refresh();
                    fake.engine.start();
                    fake.engine.on();
                });
            }
            std::fs::remove_file(&hang).unwrap();
            assert!(began);
        });
        assert_eq!(fake.engine.status().state, State::Starting);
        let calls = fake.calls();
        assert_eq!(calls.iter().filter(|c| *c == "start").count(), 1, "{calls:?}");
        assert!(!calls.contains(&"stop".to_owned()), "{calls:?}");
    }

    #[test]
    fn only_node_twenty_and_newer_is_enough() {
        let fake = Fake::new("versions");
        for old in ["", "v", "node", "v19.9.9", "v2", "v-20.0.0", "20.0.0", "v99999999999.0.0", "vv22.0.0"] {
            fake.says("version", old);
            assert!(!fake.engine.node_ok(), "{old}");
        }
        for new in ["v20.0.0\r\n", "v20", "v100.1.0", "v23.0.0-nightly"] {
            fake.says("version", new);
            assert!(fake.engine.node_ok(), "{new}");
        }
    }

    #[test]
    fn without_node_everything_answers_and_it_works_once_node_is_there() {
        let mut fake = Fake::new("no node");
        let node = std::mem::replace(&mut fake.engine.node, fake.dir.join("no such node"));
        assert_eq!(fake.engine.refresh().state, State::NeedsNode);
        fake.engine.set_model("ollama", "llama", "").unwrap();
        assert_eq!(fake.engine.status().state, State::NeedsNode);
        assert!(fake.engine.projects().is_err() && fake.engine.forget("a").is_err() && fake.engine.off().is_err());
        let gone = std::mem::replace(&mut fake.engine.node, node);
        fake.server("up");
        assert_eq!(fake.engine.on().state, State::On);
        fake.engine.node = gone;
        assert_eq!(fake.engine.refresh().state, State::Failed, "removed while the app runs");
        assert_eq!(fake.engine.refresh().state, State::NeedsNode);
    }

    #[test]
    fn forget_hands_over_the_bank_as_it_is_and_reports_a_failure() {
        let fake = Fake::new("forget");
        let notes = fake.root().join("data").join("notes");
        std::fs::write(&notes, "").unwrap();
        for bank in ["", "a\0b"] {
            assert!(fake.engine.forget(bank).is_err(), "{bank:?}");
        }
        assert!(fake.calls().is_empty());
        let mut banks = vec!["..\\..\\windows", "../../etc", "C:\\windows", "-x", "--yes", "two words"];
        // The stand-in is a batch file on Windows and would read these itself; the real Node does not.
        if cfg!(unix) {
            banks.extend(["a\"b", "it's", "$(exit 1)", "`exit 1`", "a;exit 1", "*"]);
        }
        for bank in &banks {
            assert_eq!(fake.engine.forget(bank), Ok(()), "{bank}");
            let calls = fake.calls();
            assert_eq!(calls.len(), 1, "{calls:?}");
            assert!(calls[0].starts_with("forget project --bank=") && calls[0].contains(bank) && calls[0].ends_with(" --yes"), "{calls:?}");
        }
        assert!(notes.exists() && fake.engine.app_dir.exists());
        fake.flag("forget.fail");
        for bank in ["pavii-memory::unknown-00000000", "-x"] {
            assert!(fake.engine.forget(bank).is_err(), "{bank}");
        }
    }

    #[test]
    fn delete_all_and_remove_stay_inside_the_memory_folder() {
        let fake = Fake::new("inside");
        let (home, data) = (fake.engine.app_dir.clone(), fake.root().join("data"));
        let outside = fake.dir.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(home.join("pavii-memory-old")).unwrap();
        let kept = [outside.join("keep"), home.join("settings.json"), home.join("pavii-memory-old").join("keep"), home.join("pavii-memory.txt")];
        for file in &kept {
            std::fs::write(file, "keep").unwrap();
        }
        let all_kept = || kept.iter().all(|file| std::fs::read_to_string(file).is_ok_and(|text| text == "keep"));
        crate::secret::put(&home, "other", "keep").unwrap();
        fake.engine.set_model("openai", "small", KEY).unwrap();

        // An engine that `stop` could not end.
        let pid = data.join("server.pid");
        std::fs::write(&pid, "1").unwrap();
        fake.flag("stop.fail");
        assert!(fake.engine.delete_all().is_err() && fake.engine.remove().is_err());
        assert!(pid.exists() && fake.root().join("app").exists());
        assert!(fake.engine.record().unwrap().is_some_and(|record| record.key == KEY), "the key stays too");
        std::fs::remove_file(&pid).unwrap();
        std::fs::remove_file(fake.dir.join("bin").join("stop.fail")).unwrap();

        link(&outside, &data.join("link"));
        link(&outside, &fake.root().join("models"));
        fake.calls();
        fake.engine.delete_all().unwrap();
        assert_eq!(fake.calls(), ["stop"]);
        assert!(!data.exists() && fake.root().join("app").exists() && all_kept());
        assert!(fake.engine.record().unwrap().is_some());
        let status = fake.engine.status();
        assert_eq!((status.state, status.tokens_today), (State::Resting, 0));
        assert_eq!(fake.engine.delete_all(), Ok(()), "nothing left to delete");

        fake.engine.remove().unwrap();
        assert!(!fake.root().exists() && all_kept());
        assert!(fake.engine.record().unwrap().is_none() && fake.engine.status().model.is_none());
        assert_eq!(crate::secret::get(&home, "other").unwrap().as_deref(), Some("keep"));
        assert_eq!(fake.engine.refresh().state, State::NeedsModel);
        crate::secret::put(&home, SECRET, "{}").unwrap();
        assert_eq!(fake.engine.remove(), Ok(()), "only a key was left");
        assert!(fake.engine.record().unwrap().is_none());
        assert_eq!(fake.engine.delete_all(), Ok(()));
        assert!(!fake.root().exists());
    }

    #[test]
    fn a_memory_folder_that_is_a_link_is_not_deleted_through() {
        let fake = Fake::new("links");
        fake.engine.set_model("openai", "small", KEY).unwrap();
        let elsewhere = fake.dir.join("elsewhere");
        std::fs::rename(fake.root().join("data"), &elsewhere).unwrap();
        std::fs::write(elsewhere.join("notes"), "").unwrap();
        link(&elsewhere, &fake.root().join("data"));
        assert!(fake.engine.delete_all().is_err());
        assert!(elsewhere.join("notes").exists());

        let moved = fake.dir.join("moved");
        std::fs::rename(fake.root(), &moved).unwrap();
        link(&moved, &fake.root());
        assert!(fake.engine.delete_all().is_err() && fake.engine.remove().is_err());
        assert!(moved.join("app").join("src").join("cli.mjs").exists() && elsewhere.join("notes").exists());
        assert!(fake.engine.record().unwrap().is_some(), "nothing was removed, so the key is not either");
    }

    #[test]
    fn a_home_with_spaces_and_other_letters_works() {
        let fake = Fake::new("Jos\u{e9} \u{65e5}\u{672c}\u{8a9e} it's");
        fake.engine.set_model("openai", "mod\u{e8}le", KEY).unwrap();
        assert_eq!(fake.calls(), ["stop", "status --json", "start"]);
        // On Windows the stand-in writes its environment in the console's own letters.
        if cfg!(unix) {
            let env = fake.read("env-start.txt");
            let model = fake.root().join("models").join("embeddings").join("model.onnx");
            assert!(env.contains(&format!("PAVII_MEMORY_HOME={}\n", fake.root().join("data").display())));
            assert!(env.contains(&format!("HINDSIGHT_API_EMBEDDINGS_ONNX_MODEL_PATH={}\n", model.display())));
            assert!(env.contains("HINDSIGHT_API_LLM_MODEL=mod\u{e8}le\n"));
        }
        fake.server("up");
        let status = fake.engine.refresh();
        assert_eq!((status.state, status.model), (State::On, Some(("openai".into(), "mod\u{e8}le".into()))));
        fake.engine.delete_all().unwrap();
        assert!(!fake.root().join("data").exists());
        fake.engine.remove().unwrap();
        assert!(!fake.root().exists());
    }
}
