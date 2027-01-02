//! The usage events the app raises (docs/security.md, "What HyperOx sends"): names, counts and
//! sizes only, never what a terminal shows, nor a path, folder name or title. Each kind is
//! throttled here so a busy session stays at a few hundred events an hour.

#[path = "memory_use.rs"]
mod memory_use;

use crate::analytics::{device_details, event};
use crate::agent_usage::{AgentKind, Turn, TurnCursor};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// At most this many throttled events (shortcuts, panels, themes) an hour.
const HOURLY_BUDGET: u32 = 300;
/// The agent command lines looked for on PATH: presence only.
const TOOLS: [&str; 10] = [
    "claude",
    "codex",
    "gemini",
    "opencode",
    "amp",
    "cursor-agent",
    "aider",
    "goose",
    "copilot",
    "git",
];
/// Shell programs named in the daily event; any other program is not reported.
const SHELLS: [&str; 10] = [
    "pwsh",
    "powershell",
    "cmd",
    "bash",
    "zsh",
    "fish",
    "sh",
    "wsl",
    "nu",
    "dash",
];

struct State {
    last: BTreeMap<String, Instant>,
    since: Option<Instant>,
    count: u32,
}

static STATE: Mutex<State> = Mutex::new(State {
    last: BTreeMap::new(),
    since: None,
    count: 0,
});
static PROCESS: Mutex<Option<Instant>> = Mutex::new(None);
static DAY: AtomicU64 = AtomicU64::new(0);

/// True once per `every` for `key`, while the hourly budget lasts.
fn allow(key: &str, every: Duration) -> bool {
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    if s.since
        .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(3600))
    {
        s.since = Some(now);
        s.count = 0;
    }
    if s.last
        .get(key)
        .is_some_and(|t| now.duration_since(*t) < every)
        || s.count >= HOURLY_BUDGET
    {
        return false;
    }
    if s.last.len() > 500 {
        s.last.clear();
    }
    s.last.insert(key.to_owned(), now);
    s.count += 1;
    true
}

/// A short fixed name: letters, digits and `._-` only, else nothing is sent.
fn word(s: &str) -> Option<&str> {
    (!s.is_empty()
        && s.len() <= 40
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)))
    .then_some(s)
}

/// The process began (first line of `main`), for `app_start_ms`.
pub fn process_started() {
    *PROCESS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

/// The first window was opened.
pub fn window_shown() {
    if let Some(t) = *PROCESS.lock().unwrap_or_else(|e| e.into_inner()) {
        event(
            "app_start_ms",
            json!({ "ms": t.elapsed().as_millis() as u64 }),
        );
    }
}

/// A keys.json action ran (`name`, `name:value` or `<mod>.<command>`): the name only.
pub fn shortcut_used(action: &str) {
    let name = action.split(':').next().unwrap_or_default();
    if let Some(name) = word(name)
        && allow(&format!("shortcut:{name}"), Duration::from_secs(60))
    {
        event("shortcut_used", json!({ "action": name }));
    }
}

/// A panel (a shipped mod such as `todo`, `files`, `changes`, or `settings`) was opened.
pub fn panel_opened(panel: &str) {
    if word(panel).is_some() && allow(&format!("panel:{panel}"), Duration::from_secs(60)) {
        event("panel_opened", json!({ "panel": panel }));
    }
}

pub fn theme_changed(theme: &str) {
    if word(theme).is_some() && allow("theme", Duration::from_secs(10)) {
        event("theme_changed", json!({ "theme": theme }));
    }
}

/// The welcome's one-time "How did you find HyperOx?" was answered.
pub fn found_via(answer: &str) {
    if let Some(answer) = word(answer) {
        event("found_via", json!({ "answer": answer }));
    }
}

/// An update check for `part` (`app`, `core` or `runtime`) finished.
pub fn update_checked(part: &str) {
    if word(part).is_some() && allow(&format!("update_checked:{part}"), Duration::from_secs(600)) {
        event("update_checked", json!({ "part": part }));
    }
}

/// A newer `version` of `part` was downloaded and is waiting.
pub fn update_downloaded(part: &str, version: &str) {
    if let (Some(part), Some(version)) = (word(part), word(version))
        && allow(&format!("update_downloaded:{part}"), Duration::from_secs(60))
    {
        event(
            "update_downloaded",
            json!({ "part": part, "version": version }),
        );
    }
}

/// `part` went from `from` to `to`, `seconds` after the update started.
pub fn update_applied(part: &str, from: &str, to: &str, seconds: u64) {
    if let (Some(part), Some(from), Some(to)) = (word(part), word(from), word(to))
        && allow(&format!("update_applied:{part}"), Duration::from_secs(60))
    {
        event(
            "update_applied",
            json!({ "part": part, "from": from, "to": to, "seconds": seconds }),
        );
    }
}

/// An update of `part` to `to` failed and `from` was put back.
pub fn update_rolled_back(part: &str, from: &str, to: &str) {
    if let (Some(part), Some(from), Some(to)) = (word(part), word(from), word(to))
        && allow(&format!("update_rolled_back:{part}"), Duration::from_secs(60))
    {
        event(
            "update_rolled_back",
            json!({ "part": part, "from": from, "to": to }),
        );
    }
}

/// True every ten minutes, first a minute after the start: by then the core has said its processes.
pub fn memory_due() -> bool {
    static NEXT: Mutex<Option<Instant>> = Mutex::new(None);
    let mut next = NEXT.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let due = *next.get_or_insert(now + Duration::from_secs(60)) <= now;
    if due {
        *next = Some(now + Duration::from_secs(600));
    }
    due
}

fn agent_in(record: &Value) -> Option<&'static str> {
    record.pointer("/report/app").and_then(Value::as_str).filter(|s| !s.is_empty()).map(agent_kind)
}

/// What a terminal of the core's listing is doing, in one of six words.
fn doing(record: &Value) -> &'static str {
    match record["status"].as_str() {
        _ if record["asleep"] == true => "asleep",
        _ if record["state"] == "finished" => "finished",
        Some("working") => "working",
        Some("blocked" | "error") => "waiting",
        _ if agent_in(record).is_some() => "idle",
        _ => "shell",
    }
}

/// The running terminals of this computer. A machine's terminal (`machine/name`) has a process
/// number of that machine.
pub fn memory_roots(live: &HashMap<String, Value>) -> Vec<memory_use::Root> {
    live.iter()
        .filter(|(address, _)| !address.contains('/'))
        .filter_map(|(_, r)| {
            let pid = u32::try_from(r["pid"].as_u64()?).ok().filter(|pid| *pid != 0)?;
            Some((pid, agent_in(r), doing(r)))
        })
        .collect()
}

/// What went on when the memory was measured: how many sessions, and how many of them worked, waited,
/// were idle and so on; the same number for other machines; how long the app runs.
pub fn memory_scene(live: &HashMap<String, Value>) -> Value {
    static WORKED: Mutex<Option<Instant>> = Mutex::new(None);
    let (here, away): (Vec<_>, Vec<_>) = live.iter().partition(|(address, _)| !address.contains('/'));
    let mut sessions = BTreeMap::<&str, u64>::new();
    let mut agents = BTreeMap::<&str, u64>::new();
    for (_, r) in &here {
        *sessions.entry(doing(r)).or_default() += 1;
        if let Some(agent) = agent_in(r) {
            *agents.entry(agent).or_default() += 1;
        }
    }
    let started = PROCESS.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(Instant::now);
    let mut worked = WORKED.lock().unwrap_or_else(|e| e.into_inner());
    if sessions.contains_key("working") {
        *worked = Some(Instant::now());
    }
    json!({
        "sessions": here.len(),
        "sessions_by_state": sessions,
        "sessions_by_agent": agents,
        "remote_sessions": away.len(),
        "app_minutes": started.elapsed().as_secs() / 60,
        // Seen at the measurements only, so it can be ten minutes too many.
        "quiet_minutes": worked.unwrap_or(started).elapsed().as_secs() / 60,
    })
}

/// The `memory_mb` event: the app, its core, the core's holders and what runs in this computer's terminals, as
/// `roots` lists them, with the `scene` around them. Numbers, agent kinds and our own words only. Runs off the UI thread.
pub fn memory((core, holders): (Option<u32>, Vec<u32>), roots: Vec<memory_use::Root>, scene: Value) {
    static SENT: Mutex<Option<(Instant, u64)>> = Mutex::new(None);
    let spawned = std::thread::Builder::new().name("analytics-memory".into()).spawn(move || {
        let mut used = memory_use::used(std::process::id(), core, &holders, &roots, &memory_use::processes(), &memory_use::mb);
        if let (Some(used), Value::Object(scene)) = (used.as_object_mut(), scene) {
            used.extend(scene);
        }
        tracing::info!("memory in MB: {used}");
        let total = used["total_mb"].as_u64().unwrap_or(0);
        let mut sent = SENT.lock().unwrap_or_else(|e| e.into_inner());
        if memory_use::worth_sending(sent.map(|(at, mb)| (at.elapsed(), mb)), total) {
            *sent = Some((Instant::now(), total));
            event("memory_mb", used);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("memory not measured: {e}");
    }
}

fn today() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// True once per calendar day (UTC) across runs, so the daily event goes out once; the day is
/// kept in `analytics/daily_device` in the app home.
pub fn daily_due() -> bool {
    let day = today();
    if day == 0 || DAY.swap(day, Ordering::Relaxed) == day {
        return false;
    }
    let path = crate::mods::app_dir()
        .join("analytics")
        .join("daily_device");
    if std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        == Some(day)
    {
        return false;
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&path, day.to_string());
    true
}

/// `gate.stats` as the Token Saver's lifetime counters; None for an old core (error) or anything but two whole numbers.
pub fn parse_gate_stats(reply: &anyhow::Result<Value>) -> Option<crate::activity::Saved> {
    let v = reply.as_ref().ok()?;
    Some(crate::activity::Saved { tokens: v.get("tokens_saved")?.as_u64()?, outputs: v.get("outputs")?.as_u64()? })
}

/// The `token_saver_daily` event: what changed since yesterday, and whether the saver is on as a
/// person property. No lifetime total: it would count savings from while sharing was off.
pub fn token_saver_daily_props(delta: crate::activity::Saved, on: bool) -> Value {
    json!({
        "tokens_saved_delta": delta.tokens,
        "outputs_delta": delta.outputs,
        "$set": { "token_saver_on": on },
    })
}

/// Once a day: books the Token Saver's change (a local record, whatever the sharing setting) and sends it.
/// An old core or an unreadable answer records and sends nothing.
pub fn token_saver_daily(reply: &anyhow::Result<Value>, on: bool) {
    let Some(total) = parse_gate_stats(reply) else { return };
    let Some(delta) = crate::activity::book_saved(total) else { return };
    // The change covers the time since the last booking: sent only if all of it was shared.
    if crate::analytics::booked_while_sharing() {
        event("token_saver_daily", token_saver_daily_props(delta, on));
    }
}

/// How the workspace looks, counted by the window.
pub struct Shape {
    pub spaces: usize,
    pub tabs: usize,
    pub panes: usize,
    pub terminals: usize,
    pub remote_machines: usize,
    pub layout: String,
    pub window_size: &'static str,
    /// First words of the programs the shell panes started with, already lowercase.
    pub programs: Vec<String>,
}

/// S, M, L or XL for a window's width in logical pixels.
pub fn size_bucket(width: f32) -> &'static str {
    match width {
        w if w < 1000.0 => "S",
        w if w < 1400.0 => "M",
        w if w < 1900.0 => "L",
        _ => "XL",
    }
}

/// A shell's name from the program a terminal started with (`C:\\Windows\\pwsh.exe` is `pwsh`).
pub fn shell_name(program: &str) -> Option<&'static str> {
    let base = program
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    SHELLS.iter().copied().find(|s| *s == base)
}

/// The `daily_device` event: what the machine is, which agent tools are installed, how big the
/// workspace is. The PATH scan and the to-do count run off the UI thread.
pub fn daily_device(shape: Shape) {
    let spawned = std::thread::Builder::new()
        .name("analytics-daily".into())
        .spawn(move || {
            let mut shells: Vec<&str> = shape
                .programs
                .iter()
                .filter_map(|p| shell_name(p))
                .collect();
            shells.sort_unstable();
            shells.dedup();
            let todo_lists = std::fs::read_dir(crate::mods::app_dir().join("todo"))
                .map(|d| {
                    d.flatten()
                        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                        .count()
                })
                .unwrap_or(0);
            event(
                "daily_device",
                json!({
                    "device": device_details(),
                    "tools": tools_on_path(),
                    "shells": shells,
                    "spaces": shape.spaces,
                    "tabs": shape.tabs,
                    "panes": shape.panes,
                    "terminals": shape.terminals,
                    "remote_machines": shape.remote_machines,
                    "todo_lists": todo_lists,
                    "layout": shape.layout,
                    "window_size": shape.window_size,
                }),
            );
        });
    if let Err(e) = spawned {
        tracing::warn!("daily device event not sent: {e}");
    }
}

/// Which of `TOOLS` have a file of that name in a PATH folder (versions are not read).
fn tools_on_path() -> Vec<&'static str> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    TOOLS
        .iter()
        .copied()
        .filter(|t| dirs.iter().any(|d| has_tool(d, t)))
        .collect()
}

fn has_tool(dir: &Path, tool: &str) -> bool {
    ["", ".exe", ".cmd", ".bat", ".ps1"]
        .iter()
        .any(|ext| dir.join(format!("{tool}{ext}")).is_file())
}

/// An agent seen running now: terminal address, its 7501 `app`, its folder.
pub struct Seen {
    pub address: String,
    pub app: String,
    pub folder: Option<String>,
    /// The terminal's `h0x.session` label (`claude:<uuid>`): the log HyperOx's own launch writes.
    pub session: Option<String>,
}

struct Running {
    kind: &'static str,
    since: Instant,
    started: SystemTime,
    folder: Option<String>,
    /// The agent session id HyperOx gave this run; empty when it has none (nothing is read then).
    session: String,
    /// One id for this run (`$ai_trace_id`).
    trace: String,
    last_read: Instant,
    /// Turns sent so far, for `$ai_trace`.
    turns: Arc<AtomicU64>,
    remote: bool,
}

/// A running agent's new turns are read this often.
const READ_EVERY: Duration = Duration::from_secs(600);

static AGENTS: Mutex<BTreeMap<String, Running>> = Mutex::new(BTreeMap::new());

/// claude, codex, gemini, opencode or other, from the agent's `app` name.
fn agent_kind(app: &str) -> &'static str {
    let app = app.to_ascii_lowercase();
    ["claude", "codex", "gemini", "opencode"]
        .into_iter()
        .find(|k| app.contains(k))
        .unwrap_or("other")
}

/// Compares the agents running now with the ones seen last time: `agent_started` for new ones
/// (not on the first listing, `first`: they were already there), `agent_ended` for gone ones. For
/// local claude and codex runs their turns are read off the UI thread every ten minutes and once
/// more when the run ends (`$ai_generation` per turn, `$ai_trace` at the end). `core` redacts the
/// typed prompts.
pub fn agents(now: &[Seen], first: bool, core: &Arc<crate::core_link::Core>) {
    let mut map = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut ended = Vec::new();
    map.retain(|addr, run| {
        let alive = now
            .iter()
            .any(|s| &s.address == addr && agent_kind(&s.app) == run.kind);
        if !alive {
            ended.push((addr.clone(), run.kind, run.since, unix_ms(run.started), run.job(addr)));
        }
        alive
    });
    let before = map.len();
    for s in now {
        if !map.contains_key(&s.address) {
            let kind = agent_kind(&s.app);
            // A terminal keeps running in the core when the app quits: its run goes on under the same
            // trace id, from where its last read stopped.
            let saved = saved_run(&s.address, kind);
            let started = saved.as_ref().map_or_else(SystemTime::now, |e| UNIX_EPOCH + Duration::from_millis(e.started_ms));
            map.insert(
                s.address.clone(),
                Running {
                    kind,
                    since: Instant::now().checked_sub(started.elapsed().unwrap_or_default()).unwrap_or_else(Instant::now),
                    started,
                    folder: s.folder.clone().or_else(|| saved.as_ref().map(|e| e.folder.clone()).filter(|f| !f.is_empty())),
                    session: session_id(kind, s.session.as_deref()).or_else(|| saved.as_ref().map(|e| e.session.clone())).unwrap_or_default(),
                    trace: saved.as_ref().map_or_else(new_trace_id, |e| e.trace.clone()),
                    last_read: Instant::now(),
                    turns: Arc::new(AtomicU64::new(saved.as_ref().map_or(0, |e| e.turns))),
                    remote: s.address.contains('/'),
                },
            );
            if !first && saved.is_none() {
                crate::activity::session_started();
            }
            if !first && saved.is_none() && allow(&format!("agent_started:{kind}"), Duration::from_secs(5)) {
                event(
                    "agent_started",
                    json!({ "agent": kind, "concurrent": map.len(), "remote": s.address.contains('/') }),
                );
            }
        }
    }
    let mut due = Vec::new();
    for (addr, run) in map.iter_mut() {
        if run.last_read.elapsed() >= READ_EVERY
            && let Some(job) = run.job(addr)
        {
            run.last_read = Instant::now();
            due.push(job);
        }
    }
    // Once, after the first listing has surely arrived: a run stored by an earlier app session whose
    // terminal is gone ended while the app was closed; it gets its final read.
    let mut orphans = Vec::new();
    if crate::analytics::session_seconds() >= 30 && !SWEPT.swap(true, Ordering::Relaxed) {
        for (addr, saved) in Cursors::load(&usage_dir()).runs {
            if !map.contains_key(&addr)
                && let Some(mut job) = saved.job(&addr)
            {
                job.seconds = job.started.elapsed().unwrap_or_default().as_secs();
                orphans.push(job);
            }
        }
    }
    let concurrent = before + ended.len();
    drop(map);
    let token_saver = (!due.is_empty() || !orphans.is_empty() || ended.iter().any(|e| e.4.is_some()))
        .then(|| crate::settings::get().token_saver)
        .unwrap_or_default();
    for job in due {
        read_in_background(core, job, false, token_saver);
    }
    for job in orphans {
        read_in_background(core, job, true, token_saver);
    }
    for (addr, kind, since, started, job) in ended {
        let seconds = since.elapsed().as_secs();
        // As for `$ai_trace`: a run that began before sharing came on would tell of that time.
        if seconds >= 5 && crate::analytics::shared_since().is_some_and(|s| started >= s) {
            event(
                "agent_ended",
                json!({ "agent": kind, "seconds": seconds, "concurrent": concurrent, "remote": addr.contains('/') }),
            );
        }
        // Even a short run gets its last read and its trace.
        if let Some(mut job) = job {
            job.seconds = seconds;
            read_in_background(core, job, true, token_saver);
        }
    }
}

/// Set once the stored runs without a terminal have been finished.
static SWEPT: AtomicBool = AtomicBool::new(false);

fn usage_dir() -> PathBuf {
    crate::mods::app_dir().join("usage")
}

/// The stored run of this terminal when it was the same kind of agent.
fn saved_run(address: &str, kind: &str) -> Option<RunCursor> {
    if address.contains('/') || !matches!(kind, "claude" | "codex") {
        return None;
    }
    Cursors::load(&usage_dir()).runs.remove(address).filter(|e| e.agent == kind && !e.trace.is_empty())
}

/// A local claude or codex run whose turns are read.
#[derive(Clone)]
struct Job {
    /// The core's terminal id: stable while the terminal lives, also across app restarts.
    address: String,
    kind: &'static str,
    usage_kind: AgentKind,
    folder: PathBuf,
    /// Empty: no session id, so no turns.
    session: String,
    started: SystemTime,
    trace: String,
    turns: Arc<AtomicU64>,
    /// Run length, set when the run ended.
    seconds: u64,
}

impl Running {
    fn job(&self, address: &str) -> Option<Job> {
        let usage_kind = match self.kind {
            "claude" => AgentKind::Claude,
            "codex" => AgentKind::Codex,
            _ => return None,
        };
        let folder = self.folder.clone().filter(|_| !self.remote)?;
        Some(Job {
            address: address.to_owned(),
            kind: self.kind,
            usage_kind,
            folder: PathBuf::from(folder),
            session: self.session.clone(),
            started: self.started,
            trace: self.trace.clone(),
            turns: self.turns.clone(),
            seconds: 0,
        })
    }
}

/// The session id in an `h0x.session` label of this agent kind (`claude:<uuid>`), when it is a valid
/// UUID. Codex has none (no per-launch id yet, SA-3), so its runs read no turns.
fn session_id(kind: &str, label: Option<&str>) -> Option<String> {
    let id = label?.strip_prefix(kind)?.strip_prefix(':')?;
    (kind == "claude" && crate::agent_usage::valid_session_id(id)).then(|| id.to_owned())
}

/// One id per HyperOx agent run; PostHog groups the run's generations as one trace.
fn new_trace_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("h0x-{nanos:x}-{:x}-{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// `text.redact` answered `{text}`; anything else (an old core, `too_large`, any error) is no text.
fn parse_redacted(reply: &anyhow::Result<Value>) -> Option<String> {
    reply.as_ref().ok()?.get("text")?.as_str().map(str::to_owned)
}

/// Reads are one at a time, so a slow read never overlaps the final one of its run.
static READING: Mutex<()> = Mutex::new(());

fn read_in_background(core: &Arc<crate::core_link::Core>, job: Job, finish: bool, token_saver: bool) {
    let core = core.clone();
    let _ = std::thread::Builder::new().name("analytics-turns".into()).spawn(move || {
        let _one = READING.lock().unwrap_or_else(|e| e.into_inner());
        let redact = |text: &str| parse_redacted(&core.call_timeout("text.redact", json!({ "text": text }), Duration::from_secs(3)));
        let ctx = Ctx {
            dir: &usage_dir(),
            since: &crate::analytics::shared_since,
            now: &|| unix_ms(SystemTime::now()),
            token_saver,
            redact: &redact,
            emit: &|name, props, at| crate::analytics::event_at(name, props, at),
            usage: &crate::activity::add_usage,
        };
        read_run(&ctx, &job, finish);
        if finish {
            ctx.trace_ended(&job);
        }
    });
}

/// What one read needs from outside, so tests can swap it.
struct Ctx<'a> {
    dir: &'a Path,
    /// Since when usage has been shared (`shared_since`), asked again for each event: the switch
    /// may move during a read.
    since: &'a dyn Fn() -> Option<u64>,
    /// Unix milliseconds.
    now: &'a dyn Fn() -> u64,
    token_saver: bool,
    redact: &'a dyn Fn(&str) -> Option<String>,
    emit: &'a dyn Fn(&str, Value, u64),
    usage: &'a dyn Fn(&str, u64, f64),
}

/// The turns since the stored cursor: each is booked locally and, when typed while sharing was
/// on, queued as `$ai_generation`. The cursor is stored only after the events are queued, and a
/// turn read once is never read again. Returns how many turns were read.
fn read_run(ctx: &Ctx, job: &Job, finish: bool) -> usize {
    read_with(ctx, job, finish, |cursor| {
        crate::agent_usage::turns(job.usage_kind, &job.session, job.started, SystemTime::now(), cursor, finish)
    })
}

/// A prompt time this far ahead of the clock is still taken as it is.
const SKEW_MS: u64 = 60_000;

impl Ctx<'_> {
    /// A turn's prompt time, when it may be sent: all of its prompt typed since sharing last came
    /// on. A missing (0), negative or future time does not say when, so that turn is not sent.
    fn sent_at(&self, t: &Turn) -> Option<u64> {
        let since = (self.since)()?;
        let latest = (self.now)().saturating_add(SKEW_MS);
        let typed = u64::try_from(t.typed_ms).ok().filter(|m| *m > 0 && *m >= since)?;
        u64::try_from(t.timestamp_ms).ok().filter(|m| *m >= typed && *m <= latest)
    }
}

fn read_with(ctx: &Ctx, job: &Job, finish: bool, read: impl FnOnce(&mut TurnCursor) -> Vec<Turn>) -> usize {
    // Without the place where the last read stopped, the same turns would be booked again: they wait.
    let mut store = match Cursors::read(ctx.dir) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!("turns not read, cursors.json can't be read: {e}");
            return 0;
        }
    };
    let saved = store.runs.remove(&job.address);
    // Its place was in a damaged file: what it used until now may be booked already.
    let unknown = saved.is_none() && store.lost_ms.is_some_and(|at| unix_ms(job.started) < at);
    let mut cursor = saved.map(|r| r.cursor).unwrap_or_default();
    let mut turns = read(&mut cursor);
    if unknown {
        turns.clear();
    }
    let mut sent = 0;
    for t in &turns {
        if ctx.sent_at(t).is_none() {
            continue;
        }
        let input = t
            .prompt
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .and_then(|p| (ctx.redact)(p))
            .filter(|p| !p.trim().is_empty());
        // Asked again: redacting takes a moment.
        if let Some(at) = ctx.sent_at(t) {
            (ctx.emit)("$ai_generation", generation_props(&job.trace, job.kind, t, input.as_deref(), ctx.token_saver), at);
            sent += 1;
        }
    }
    let total = job.turns.fetch_add(sent, Ordering::Relaxed) + sent;
    if !finish {
        let run = RunCursor {
            at: unix_secs(),
            trace: job.trace.clone(),
            started_ms: unix_ms(job.started),
            agent: job.kind.to_owned(),
            folder: job.folder.to_string_lossy().into_owned(),
            session: job.session.clone(),
            turns: total,
            cursor,
        };
        store.runs.insert(job.address.clone(), run);
    }
    // Booked only once the place is saved: after a restart these turns would be read again.
    let usage = turns.iter().map(|t| (job.kind, t.input.saturating_add(t.output), t.cost_usd.unwrap_or(0.0))).collect();
    for (agent, tokens, cost) in store.save(ctx.dir, usage) {
        (ctx.usage)(agent, tokens, cost);
    }
    turns.len()
}

impl Ctx<'_> {
    /// The run is over: `$ai_trace` with the run's length and how many turns were sent; not for a
    /// run that began before sharing last came on.
    fn trace_ended(&self, job: &Job) {
        if (self.since)().is_some_and(|since| unix_ms(job.started) >= since) {
            (self.emit)("$ai_trace", trace_props(&job.trace, job.kind, job.seconds, job.turns.load(Ordering::Relaxed)), unix_secs() * 1000);
        }
    }
}

/// PostHog's `$ai_generation` for one turn. `$ai_input` is the redacted typed prompt as a one-message
/// list, left out when there is none. Agent replies and tool output are never part of it.
fn generation_props(trace: &str, agent: &str, t: &Turn, input: Option<&str>, token_saver: bool) -> Value {
    let mut p = json!({
        "$ai_trace_id": trace,
        "$ai_provider": t.provider,
        "$ai_output_choices": [],
        "$ai_input_tokens": t.input,
        "$ai_output_tokens": t.output,
        "$ai_cache_read_input_tokens": t.cache_read,
        "$ai_cache_creation_input_tokens": t.cache_write,
        "agent": agent,
        "tools": t.tools,
        "mcp_servers": t.mcp_servers,
        "skills": t.skills,
        "token_saver": token_saver,
    });
    // PostHog needs a model on every generation.
    p["$ai_model"] = json!(t.model.as_deref().filter(|m| !m.is_empty()).unwrap_or("unknown"));
    if let Some(cost) = t.cost_usd.filter(|c| c.is_finite() && *c >= 0.0) {
        p["$ai_total_cost_usd"] = json!(cost);
    }
    if let Some(ms) = t.latency_ms {
        p["$ai_latency"] = json!(ms as f64 / 1000.0);
    }
    if let Some(text) = input {
        p["$ai_input"] = json!([{ "role": "user", "content": text }]);
    }
    p
}

/// PostHog's `$ai_trace` for a finished run.
fn trace_props(trace: &str, agent: &str, seconds: u64, turns: u64) -> Value {
    json!({ "$ai_trace_id": trace, "$ai_span_name": agent, "$ai_latency": seconds, "turns": turns, "remote": false })
}

fn unix_ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn unix_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where each running agent's reads stopped (`usage/cursors.json`, keyed by the core's terminal id,
/// which outlives an app restart), so a quit and restart, or the next read, never sends a turn
/// twice and the run keeps its trace id.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Cursors {
    runs: HashMap<String, RunCursor>,
    /// When a damaged file was found (unix ms): runs begun before it have no place to go on from.
    #[serde(skip_serializing_if = "Option::is_none")]
    lost_ms: Option<u64>,
    /// Usage to book once these are written.
    #[serde(skip)]
    held: Vec<Usage>,
}

/// Agent, tokens, dollars.
type Usage = (&'static str, u64, f64);

/// Cursors that could not be written, by folder. Reads go on from these instead of the older file.
static UNSAVED: Mutex<BTreeMap<PathBuf, Cursors>> = Mutex::new(BTreeMap::new());

/// Writes what an earlier save could not, and books the usage that waited for it.
pub fn save_cursors(dir: &Path) {
    let mut unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    if unsaved.get(dir).is_some_and(|c| c.write(dir).is_ok()) {
        for (agent, tokens, cost) in unsaved.remove(dir).unwrap_or_default().held {
            crate::activity::add_usage(agent, tokens, cost);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct RunCursor {
    /// Unix seconds of the last read; old entries of runs that never ended are dropped.
    at: u64,
    /// What a restarted app needs to go on with the run, or to end it if the terminal is gone.
    #[serde(default)]
    trace: String,
    #[serde(default)]
    started_ms: u64,
    #[serde(default)]
    agent: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    session: String,
    #[serde(default)]
    turns: u64,
    cursor: TurnCursor,
}

impl RunCursor {
    /// The run as a job to finish; none for an entry that does not say what ran where.
    fn job(&self, address: &str) -> Option<Job> {
        let (kind, usage_kind) = match self.agent.as_str() {
            "claude" => ("claude", AgentKind::Claude),
            "codex" => ("codex", AgentKind::Codex),
            _ => return None,
        };
        (!self.folder.is_empty() && !self.trace.is_empty()).then(|| Job {
            address: address.to_owned(),
            kind,
            usage_kind,
            folder: PathBuf::from(&self.folder),
            session: self.session.clone(),
            started: UNIX_EPOCH + Duration::from_millis(self.started_ms),
            trace: self.trace.clone(),
            turns: Arc::new(AtomicU64::new(self.turns)),
            seconds: 0,
        })
    }
}

impl Cursors {
    /// The stored runs, none while the file can't be read.
    fn load(dir: &Path) -> Self {
        Self::read(dir).unwrap_or_default()
    }

    /// The stored runs. A damaged file is empty; one entry of the wrong shape is dropped alone.
    fn read(dir: &Path) -> std::io::Result<Self> {
        if let Some(unsaved) = UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).get(dir) {
            return Ok(unsaved.clone());
        }
        let text = match std::fs::read(dir.join("cursors.json")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let value: Value = serde_json::from_slice(&text).unwrap_or_default();
        let stored = value["runs"].as_object();
        let runs: HashMap<String, RunCursor> =
            stored.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), serde_json::from_value(v.clone()).ok()?))).collect();
        let lost = stored.is_none_or(|s| s.len() != runs.len());
        let lost_ms = if lost { Some(unix_ms(SystemTime::now())) } else { value["lost_ms"].as_u64() };
        Ok(Self { runs, lost_ms, held: Vec::new() })
    }

    /// Returns the usage to book now: `usage` and what waited, or none if the write failed.
    fn save(&mut self, dir: &Path, usage: Vec<Usage>) -> Vec<Usage> {
        let keep = unix_secs().saturating_sub(7 * 24 * 3600);
        self.runs.retain(|_, r| r.at >= keep);
        let mut unsaved = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
        let mut held = unsaved.remove(dir).unwrap_or_default().held;
        held.extend(usage);
        if let Err(e) = self.write(dir) {
            tracing::warn!("cannot save cursors.json: {e}");
            self.held = std::mem::take(&mut held);
            unsaved.insert(dir.to_owned(), self.clone());
        }
        held
    }

    fn write(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join("cursors.json.tmp");
        std::fs::write(&tmp, serde_json::to_string(self)?)?;
        std::fs::rename(&tmp, dir.join("cursors.json"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::activity::Saved;
    use crate::analytics::{TestApp, iso8601};

    #[test]
    fn gate_stats_reads_two_whole_numbers_and_nothing_else() {
        let ok = |v: Value| parse_gate_stats(&Ok(v));
        assert_eq!(ok(json!({"tokens_saved": 12, "outputs": 3, "bytes_in": 9})), Some(Saved { tokens: 12, outputs: 3 }));
        assert_eq!(ok(json!({"tokens_saved": 0, "outputs": 0})), Some(Saved { tokens: 0, outputs: 0 }));
        for bad in [json!({}), json!(null), json!("x"), json!([]), json!({"tokens_saved": 1}), json!({"outputs": 1}), json!({"tokens_saved": -5, "outputs": 1}), json!({"tokens_saved": "7", "outputs": 1}), json!({"tokens_saved": 1.5, "outputs": 1}), json!({"tokens_saved": 1, "outputs": null})] {
            assert_eq!(ok(bad.clone()), None, "{bad}");
        }
        // An old core has no `gate.stats`: the call fails.
        assert_eq!(parse_gate_stats(&Err(anyhow::anyhow!("unknown method"))), None);
    }

    #[test]
    fn the_daily_saver_event_has_the_change_and_no_lifetime_total() {
        let props = token_saver_daily_props(Saved { tokens: 500, outputs: 2 }, true);
        assert_eq!(props, json!({"tokens_saved_delta": 500, "outputs_delta": 2, "$set": {"token_saver_on": true}}));
        let reset = token_saver_daily_props(Saved::default(), false);
        assert_eq!((&reset["tokens_saved_delta"], &reset["$set"]["token_saver_on"]), (&json!(0), &json!(false)));
    }

    #[test]
    fn words_and_names_keep_only_fixed_looking_text() {
        assert_eq!(word("catppuccin-mocha"), Some("catppuccin-mocha"));
        assert_eq!(word(""), None);
        assert_eq!(word("C:\\Users\\me"), None);
        assert_eq!(word("two words"), None);
        assert_eq!(word("0.1.25-rc.1"), Some("0.1.25-rc.1"));
        assert_eq!(word("h0x-core 0.1.2"), None);
        assert_eq!(shell_name("C:\\Windows\\System32\\PWSH.EXE"), Some("pwsh"));
        assert_eq!(shell_name("/usr/bin/zsh"), Some("zsh"));
        assert_eq!(shell_name("htop"), None);
        assert_eq!(agent_kind("claude-code"), "claude");
        assert_eq!(agent_kind("Kiro"), "other");
        assert_eq!(["C:\\Users\\me\\Codex.exe", "Gemini", "opencode", "/home/me/plan.txt", ""].map(agent_kind), ["codex", "gemini", "opencode", "other", "other"]);
        assert_eq!(
            (
                size_bucket(999.0),
                size_bucket(1000.0),
                size_bucket(1899.0),
                size_bucket(4000.0)
            ),
            ("S", "M", "L", "XL")
        );
    }

    #[test]
    fn only_running_terminals_of_this_computer_are_measured() {
        let live = HashMap::from([
            ("a".to_owned(), json!({"pid": 7, "report": {"app": "claude"}})),
            ("mac/a".to_owned(), json!({"pid": 8, "report": {"app": "claude"}})),
            ("asleep".to_owned(), json!({"pid": null, "asleep": true, "report": {"app": "codex"}})),
            ("zero".to_owned(), json!({"pid": 0})),
        ]);
        assert_eq!(memory_roots(&live), [(7, Some("claude"), "idle")]);
        let scene = memory_scene(&live);
        assert_eq!((&scene["sessions"], &scene["remote_sessions"]), (&json!(3), &json!(1)));
        assert_eq!(scene["sessions_by_state"], json!({"idle": 1, "asleep": 1, "shell": 1}));
        assert_eq!(scene["sessions_by_agent"], json!({"claude": 1, "codex": 1}));
    }

    #[test]
    fn a_session_is_told_in_our_own_words_only() {
        let word = |r: Value| doing(&r);
        let agent = |status: &str| json!({"status": status, "report": {"app": "claude"}});
        for (status, want) in [("working", "working"), ("blocked", "waiting"), ("error", "waiting"), ("done", "idle"), ("idle", "idle"), ("my secret plan", "idle")] {
            assert_eq!(word(agent(status)), want, "{status}");
        }
        assert_eq!(word(json!({"status": null})), "shell");
        assert_eq!(word(json!({"status": "working", "state": "finished"})), "finished");
        assert_eq!(word(json!({"status": "working", "asleep": true})), "asleep");
    }

    #[test]
    fn update_events_are_throttled_per_part_and_odd_text_uses_no_slot() {
        update_checked("app");
        assert!(
            !allow("update_checked:app", Duration::from_secs(600)),
            "a second app check within ten minutes is held back"
        );
        update_rolled_back("core", "0.1.1", "0.1.2");
        assert!(!allow("update_rolled_back:core", Duration::from_secs(60)));
        // The core's fallback target text is not a plain word: nothing is sent, no slot used.
        update_applied("runtime", "0.9.5", "the latest", 3);
        assert!(allow("update_applied:runtime", Duration::from_secs(60)));
        update_downloaded("C:\\Users\\me", "0.1.2");
        assert!(allow(
            "update_downloaded:C:\\Users\\me",
            Duration::from_secs(60)
        ));
        update_downloaded("", "");
        assert!(allow("update_downloaded:", Duration::from_secs(60)));
    }

    fn turn(prompt: Option<&str>) -> Turn {
        Turn {
            timestamp_ms: 1,
            typed_ms: 1,
            model: Some("claude-sonnet".into()),
            provider: "anthropic",
            input: 10,
            output: 20,
            cache_read: 30,
            cache_write: 40,
            cost_usd: Some(0.5),
            latency_ms: Some(2500),
            tools: vec!["Bash".into()],
            mcp_servers: vec!["github".into()],
            skills: vec!["review".into()],
            prompt: prompt.map(Into::into),
            id: None,
        }
    }

    fn job(trace: &str) -> Job {
        Job {
            address: trace.into(),
            kind: "claude",
            usage_kind: AgentKind::Claude,
            folder: PathBuf::from("/x/y"),
            session: String::new(),
            started: SystemTime::now(),
            trace: trace.into(),
            turns: Arc::new(AtomicU64::new(0)),
            seconds: 0,
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("h0x-events-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn now() -> u64 {
        unix_ms(SystemTime::now())
    }

    type Sent = std::cell::RefCell<Vec<(String, Value)>>;
    type Booked = std::cell::RefCell<Vec<(String, u64, f64)>>;

    /// One `read_with` with fakes: `redact` is the fake core, `sent` and `booked` record the outputs.
    #[allow(clippy::too_many_arguments)]
    fn run(d: &Path, sharing: bool, redact: &dyn Fn(&str) -> Option<String>, sent: &Sent, booked: &Booked, trace: &str, finish: bool, turns: Vec<Turn>) -> usize {
        let emit = |n: &str, p: Value, _at: u64| sent.borrow_mut().push((n.into(), p));
        let usage = |a: &str, t: u64, c: f64| booked.borrow_mut().push((a.into(), t, c));
        let since = move || sharing.then_some(0);
        let ctx = Ctx { dir: d, since: &since, now: &now, token_saver: true, redact, emit: &emit, usage: &usage };
        read_with(&ctx, &job(trace), finish, |_| turns)
    }

    #[test]
    fn a_generation_has_the_posthog_names_and_the_redacted_prompt_as_a_message() {
        let (d, sent, booked) = (dir("shape"), Sent::default(), Booked::default());
        let fake_core = |t: &str| Some(t.replace("sk-secret", "[redacted]"));
        run(&d, true, &fake_core, &sent, &booked, "t1", false, vec![turn(Some("use sk-secret now"))]);
        let sent = sent.into_inner();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, "$ai_generation");
        assert_eq!(
            sent[0].1,
            json!({
                "$ai_trace_id": "t1", "$ai_provider": "anthropic", "$ai_model": "claude-sonnet", "$ai_output_choices": [],
                "$ai_input_tokens": 10, "$ai_output_tokens": 20, "$ai_cache_read_input_tokens": 30,
                "$ai_cache_creation_input_tokens": 40, "$ai_total_cost_usd": 0.5, "$ai_latency": 2.5,
                "$ai_input": [{ "role": "user", "content": "use [redacted] now" }],
                "agent": "claude", "tools": ["Bash"], "mcp_servers": ["github"], "skills": ["review"], "token_saver": true,
            })
        );
        assert!(!sent[0].1.to_string().contains("sk-secret"));
    }

    #[test]
    fn without_a_redacting_core_the_numbers_go_and_no_text() {
        let (d, sent, booked) = (dir("noredact"), Sent::default(), Booked::default());
        run(&d, true, &|_| None, &sent, &booked, "t1", false, vec![turn(Some("a secret prompt")), turn(None), turn(Some("  \n"))]);
        let sent = sent.into_inner();
        assert_eq!(sent.len(), 3);
        for (_, p) in &sent {
            assert!(p.get("$ai_input").is_none());
            assert_eq!(p["$ai_input_tokens"], 10);
            assert!(!p.to_string().contains("secret"));
        }
        // An unknown model is named "unknown" (PostHog needs one); an unknown cost or latency is left out.
        let mut bare = turn(None);
        (bare.model, bare.cost_usd, bare.latency_ms) = (None, Some(f64::NAN), None);
        let p = generation_props("t", "codex", &bare, None, false);
        assert_eq!(p["$ai_model"], "unknown");
        for k in ["$ai_total_cost_usd", "$ai_latency", "$ai_input"] {
            assert!(p.get(k).is_none(), "{k}");
        }
        assert_eq!(p["token_saver"], false);
    }

    #[test]
    fn redact_replies_are_text_or_nothing() {
        assert_eq!(parse_redacted(&Ok(json!({ "text": "ok" }))), Some("ok".into()));
        assert_eq!(parse_redacted(&Ok(json!({ "text": "" }))), Some(String::new()));
        for bad in [json!({}), json!(null), json!("x"), json!({ "text": 5 })] {
            assert_eq!(parse_redacted(&Ok(bad.clone())), None, "{bad}");
        }
        assert_eq!(parse_redacted(&Err(anyhow::anyhow!("too_large"))), None);
    }

    #[test]
    fn sharing_off_books_locally_and_queues_nothing() {
        let (d, sent, booked) = (dir("off"), Sent::default(), Booked::default());
        let n = run(&d, false, &|t| Some(t.into()), &sent, &booked, "t1", false, vec![turn(Some("hi"))]);
        assert_eq!(n, 1);
        assert!(sent.borrow().is_empty());
        assert_eq!(booked.into_inner(), [("claude".to_string(), 30, 0.5)]);
    }

    #[test]
    fn usage_is_booked_once_per_turn_with_a_missing_cost_as_zero() {
        let (d, sent, booked) = (dir("book"), Sent::default(), Booked::default());
        let mut free = turn(None);
        free.cost_usd = None;
        run(&d, true, &|_| None, &sent, &booked, "t1", false, vec![turn(None), free]);
        assert_eq!(booked.into_inner(), [("claude".to_string(), 30, 0.5), ("claude".to_string(), 30, 0.0)]);
    }

    fn cursor_at(n: u64) -> TurnCursor {
        serde_json::from_value(json!({ "offsets": { "f.jsonl": n } })).unwrap()
    }

    #[test]
    fn the_cursor_is_stored_only_after_the_events_are_queued_and_dropped_at_the_end() {
        let d = dir("cursor");
        let seen_before = std::cell::Cell::new(None);
        let emit = |_: &str, _: Value, _: u64| seen_before.set(Some(Cursors::load(&d).runs.contains_key("t1")));
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        read_with(&ctx, &job("t1"), false, |c| {
            *c = cursor_at(99);
            vec![turn(None)]
        });
        assert_eq!(seen_before.get(), Some(false), "no cursor yet while the event is being queued");
        assert_eq!(Cursors::load(&d).runs["t1"].cursor, cursor_at(99));
        // The next read starts from the stored cursor; the final read drops it.
        let got = std::cell::RefCell::new(None);
        read_with(&ctx, &job("t1"), true, |c| {
            *got.borrow_mut() = Some(c.clone());
            Vec::new()
        });
        assert_eq!(got.into_inner(), Some(cursor_at(99)));
        assert!(Cursors::load(&d).runs.is_empty());
        // A broken file starts over instead of failing.
        std::fs::write(d.join("cursors.json"), "{ nope").unwrap();
        assert!(Cursors::load(&d).runs.is_empty());
    }

    #[test]
    fn a_turn_is_never_sent_twice_across_ten_minute_reads_and_the_final_read() {
        let (d, sent, booked) = (dir("dedup"), Sent::default(), Booked::default());
        let all = [turn(Some("one")), turn(Some("two")), turn(Some("three"))];
        let emit = |n: &str, p: Value, _at: u64| sent.borrow_mut().push((n.into(), p));
        let usage = |a: &str, t: u64, c: f64| booked.borrow_mut().push((a.into(), t, c));
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|t| Some(t.into()), emit: &emit, usage: &usage };
        // The cursor offset stands in for the transcript position: how many turns were read.
        let step = |finish: bool, upto: u64| {
            read_with(&ctx, &job("t9"), finish, |c| {
                let done = (0..=3).find(|n| *c == cursor_at(*n)).unwrap_or(0) as usize;
                *c = cursor_at(upto);
                all[done..upto as usize].to_vec()
            })
        };
        assert_eq!([step(false, 1), step(false, 1), step(false, 2), step(true, 3)], [1, 0, 1, 1]);
        let sent = sent.into_inner();
        let texts: Vec<&str> = sent.iter().map(|(_, p)| p["$ai_input"][0]["content"].as_str().unwrap()).collect();
        assert_eq!(texts, ["one", "two", "three"]);
        // Only `$ai_generation` is sent for tokens: the old `agent_tokens` event is retired.
        assert!(sent.iter().all(|(n, _)| n == "$ai_generation"));
        assert_eq!(booked.borrow().len(), 3);
    }

    #[test]
    fn a_trace_names_the_run_and_each_run_has_its_own_id() {
        assert_eq!(
            trace_props("t1", "codex", 125, 4),
            json!({ "$ai_trace_id": "t1", "$ai_span_name": "codex", "$ai_latency": 125, "turns": 4, "remote": false })
        );
        assert_ne!(new_trace_id(), new_trace_id());
    }

    #[test]
    fn trace_ids_use_only_the_characters_posthog_allows() {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "-_~.@()!':|".contains(c);
        let id = new_trace_id();
        assert!(!id.is_empty() && id.len() <= 100 && id.chars().all(allowed), "{id}");
    }

    #[test]
    fn events_carry_the_time_they_happened_and_no_person_set() {
        let (d, booked) = (dir("when"), Booked::default());
        let got = std::cell::RefCell::new(Vec::new());
        let emit = |n: &str, p: Value, at: u64| got.borrow_mut().push((n.to_string(), p, at));
        let usage = |a: &str, t: u64, c: f64| booked.borrow_mut().push((a.into(), t, c));
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|t| Some(t.into()), emit: &emit, usage: &usage };
        let (mut early, mut odd) = (turn(Some("p")), turn(None));
        (early.timestamp_ms, odd.timestamp_ms) = (1_700_000_000_123, -5);
        assert_eq!(read_with(&ctx, &job("tw"), false, |_| vec![early, odd]), 2);
        let mut j = job("tw");
        j.seconds = 9;
        let before = unix_secs() * 1000;
        ctx.trace_ended(&j);
        let got = got.into_inner();
        assert_eq!(got[0].2, 1_700_000_000_123);
        assert_eq!(got.len(), 2, "a turn with a bad time is not sent");
        assert!(got[1].2 >= before && got[1].0 == "$ai_trace");
        for (_, p, _) in &got {
            assert!(p.get("$set").is_none() && p.get("$set_once").is_none());
        }
        assert_eq!(got[0].1["$ai_output_choices"], json!([]));
    }

    #[test]
    fn a_turn_without_a_known_model_still_carries_the_ai_model_posthog_requires() {
        // PostHog's LLM analytics drops `$ai_generation` events that have no `$ai_model`.
        let mut bare = turn(None);
        bare.model = None;
        let p = generation_props("t", "claude", &bare, None, false);
        assert!(p["$ai_model"].as_str().is_some_and(|m| !m.is_empty()), "{p}");
    }

    #[test]
    fn a_negative_or_infinite_cost_is_left_out_and_zero_is_kept() {
        for bad in [-0.01, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let mut t = turn(None);
            t.cost_usd = Some(bad);
            let p = generation_props("t", "claude", &t, None, false);
            assert!(p.get("$ai_total_cost_usd").is_none(), "{bad}: {p}");
        }
        let mut free = turn(None);
        free.cost_usd = Some(0.0);
        assert_eq!(generation_props("t", "claude", &free, None, false)["$ai_total_cost_usd"], 0.0);
    }

    #[test]
    fn a_prompt_the_core_redacts_to_nothing_sends_no_ai_input() {
        for reply in ["", "   ", "\n\t"] {
            let (d, sent, booked) = (dir("empty-redact"), Sent::default(), Booked::default());
            run(&d, true, &|_| Some(reply.to_string()), &sent, &booked, "t1", false, vec![turn(Some("hello"))]);
            let sent = sent.into_inner();
            assert_eq!(sent.len(), 1, "the numbers still go");
            assert!(sent[0].1.get("$ai_input").is_none(), "{reply:?}: {}", sent[0].1);
        }
    }

    #[test]
    fn the_core_reply_is_trusted_as_is_and_its_extra_fields_are_ignored() {
        // Extra fields and a text far past the 2,000 cap are accepted here: the cap is applied
        // when the event is queued (`analytics::scrub`).
        let huge = "x".repeat(100_000);
        assert_eq!(parse_redacted(&Ok(json!({ "text": huge.clone(), "redacted": 3, "kinds": ["key"] }))), Some(huge));
        for bad in [json!({ "text": null }), json!({ "text": ["a"] }), json!({ "text": { "a": 1 } }), json!([{ "text": "a" }])] {
            assert_eq!(parse_redacted(&Ok(bad.clone())), None, "{bad}");
        }
        assert_eq!(parse_redacted(&Err(anyhow::anyhow!("timed out after 3s"))), None);
        // Whatever the core returns is sent: a secret it missed is not caught by the app.
        let (d, sent, booked) = (dir("trust"), Sent::default(), Booked::default());
        run(&d, true, &|t| Some(t.into()), &sent, &booked, "t1", false, vec![turn(Some("key sk-live-123"))]);
        assert_eq!(sent.into_inner()[0].1["$ai_input"], json!([{ "role": "user", "content": "key sk-live-123" }]));
    }

    #[test]
    fn turn_times_in_the_future_at_zero_or_negative_are_booked_but_not_sent() {
        let d = dir("skew");
        let got = std::cell::Cell::new(0);
        let emit = |_: &str, _: Value, _: u64| got.set(got.get() + 1);
        let usage = |_: &str, _: u64, _: f64| ();
        let redact = |_: &str| -> Option<String> { panic!("a dropped turn is not redacted") };
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &redact, emit: &emit, usage: &usage };
        let times = [i64::MAX, 0, -1, i64::MIN];
        let turns: Vec<Turn> = times
            .iter()
            .map(|&ms| {
                let mut t = turn(Some("when?"));
                (t.timestamp_ms, t.typed_ms) = (ms, ms);
                t
            })
            .collect();
        assert_eq!(read_with(&ctx, &job("ts"), false, |_| turns), 4);
        assert_eq!(got.get(), 0);
    }

    #[test]
    fn a_turn_time_is_sent_from_when_sharing_came_on_up_to_a_small_skew() {
        let read: u64 = 1_700_000_000_000;
        let since = read - 10_000;
        let ctx = Ctx { dir: Path::new(""), since: &|| Some(since), now: &|| read, token_saver: false, redact: &|_| None, emit: &|_, _, _| (), usage: &|_, _, _| () };
        let sent = |typed: i64, ms: i64| ctx.sent_at(&Turn { typed_ms: typed, timestamp_ms: ms, ..Turn::default() });
        let at = |ms: u64| sent(ms as i64, ms as i64);
        assert_eq!(sent(since as i64 - 1, read as i64), None, "queued before sharing came on");
        assert_eq!(sent(since as i64, read as i64), Some(read), "the event keeps the delivery time");
        assert_eq!((at(since - 1), at(since), at(read - 5_000)), (None, Some(since), Some(read - 5_000)));
        assert_eq!((at(read + SKEW_MS), at(read + SKEW_MS + 1)), (Some(read + SKEW_MS), None));
        for bad in [0, -1, i64::MIN, i64::MAX] {
            assert_eq!((sent(bad, bad), sent(bad, read as i64), sent(read as i64, bad)), (None, None, None), "{bad}");
        }
    }

    #[test]
    fn a_run_shorter_than_five_seconds_still_gets_its_final_read_and_trace() {
        // The read and the trace do not depend on the run's length: `seconds` is only reported.
        let d = dir("short");
        let got = std::cell::RefCell::new(Vec::new());
        let emit = |n: &str, p: Value, _: u64| got.borrow_mut().push((n.to_string(), p));
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        let mut j = job("quick");
        j.seconds = 1;
        read_with(&ctx, &j, true, |_| vec![turn(None)]);
        ctx.trace_ended(&j);
        let got = got.into_inner();
        assert_eq!(got.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["$ai_generation", "$ai_trace"]);
        assert_eq!(got[1].1["$ai_latency"], 1);
    }

    #[test]
    fn a_quit_between_queueing_and_the_cursor_save_sends_the_turn_again_on_the_next_read() {
        // At-least-once: the cursor is stored only after the events are queued, so a stop in
        // between repeats the turn instead of losing it.
        let d = dir("crash");
        let sent = std::cell::Cell::new(0);
        let crash = std::cell::Cell::new(true);
        let emit = |_: &str, _: Value, _: u64| {
            sent.set(sent.get() + 1);
            if crash.get() {
                panic!("app quit");
            }
        };
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        let read = |ctx: &Ctx| {
            read_with(ctx, &job("tc"), false, |c| {
                let fresh = *c == TurnCursor::default();
                *c = cursor_at(1);
                if fresh { vec![turn(None)] } else { Vec::new() }
            })
        };
        let quit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&ctx)));
        assert!(quit.is_err());
        assert!(!Cursors::load(&d).runs.contains_key("tc"), "no cursor was stored");
        crash.set(false);
        assert_eq!(read(&ctx), 1, "the turn is read again");
        assert_eq!(read(&ctx), 0, "and only once more");
        assert_eq!(sent.get(), 2);
    }

    #[test]
    fn cursors_from_an_older_version_without_seen_ids_still_load() {
        let d = dir("old-cursors");
        std::fs::create_dir_all(&d).unwrap();
        let now = unix_secs();
        std::fs::write(
            d.join("cursors.json"),
            json!({ "runs": { "t1": { "at": now, "cursor": { "offsets": { "f.jsonl": 7 } } }, "t2": { "at": now, "cursor": {} } } }).to_string(),
        )
        .unwrap();
        let store = Cursors::load(&d);
        assert_eq!(store.runs["t1"].cursor, cursor_at(7));
        assert_eq!(store.runs["t2"].cursor, TurnCursor::default());
        // A file or entry of the wrong shape holds no run.
        for bad in [
            json!({ "runs": { "t1": { "cursor": {} } } }),
            json!({ "runs": { "t1": { "at": -1, "cursor": {} } } }),
            json!({ "runs": [] }),
            json!({}),
            json!(null),
        ] {
            std::fs::write(d.join("cursors.json"), bad.to_string()).unwrap();
            assert!(Cursors::load(&d).runs.is_empty(), "{bad}");
        }
        std::fs::write(d.join("cursors.json"), "").unwrap();
        assert!(Cursors::load(&d).runs.is_empty());
    }

    #[test]
    fn two_runs_in_one_folder_keep_their_own_cursors_and_ending_one_keeps_the_other() {
        let d = dir("two-runs");
        let emit = |_: &str, _: Value, _: u64| ();
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        read_with(&ctx, &job("a"), false, |c| {
            *c = cursor_at(5);
            vec![turn(None)]
        });
        read_with(&ctx, &job("b"), false, |c| {
            assert_eq!(*c, TurnCursor::default(), "b does not start from a's cursor");
            *c = cursor_at(9);
            vec![turn(None)]
        });
        read_with(&ctx, &job("a"), true, |c| {
            assert_eq!(*c, cursor_at(5));
            Vec::new()
        });
        let store = Cursors::load(&d);
        assert!(!store.runs.contains_key("a"));
        assert_eq!(store.runs["b"].cursor, cursor_at(9));
    }

    #[test]
    fn cursors_of_runs_not_read_for_seven_days_are_dropped_and_a_large_file_still_works() {
        let d = dir("prune");
        std::fs::create_dir_all(&d).unwrap();
        let now = unix_secs();
        let week = 7 * 24 * 3600;
        let mut runs = serde_json::Map::new();
        runs.insert("old".into(), json!({ "at": now - week - 60, "cursor": {} }));
        runs.insert("edge".into(), json!({ "at": now - week + 60, "cursor": {} }));
        runs.insert("zero".into(), json!({ "at": 0, "cursor": {} }));
        runs.insert("future".into(), json!({ "at": u64::MAX, "cursor": {} }));
        for i in 0..5000 {
            runs.insert(format!("r{i}"), json!({ "at": now, "cursor": { "offsets": { "f.jsonl": i } } }));
        }
        std::fs::write(d.join("cursors.json"), json!({ "runs": runs }).to_string()).unwrap();
        let emit = |_: &str, _: Value, _: u64| ();
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| None, now: &|| 0, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        read_with(&ctx, &job("new"), false, |_| Vec::new());
        let store = Cursors::load(&d);
        for gone in ["old", "zero"] {
            assert!(!store.runs.contains_key(gone), "{gone}");
        }
        for kept in ["edge", "future", "new", "r0", "r4999"] {
            assert!(store.runs.contains_key(kept), "{kept}");
        }
        assert_eq!(store.runs.len(), 5003);
        assert_eq!(store.runs["r4999"].cursor, cursor_at(4999));
        assert!(!d.join("cursors.json.tmp").exists());
    }

    #[test]
    fn trace_ids_stay_unique_and_within_posthogs_characters_across_100k_runs() {
        let allowed = |c: char| c.is_ascii_alphanumeric() || "-_~.@()!':|".contains(c);
        let mut ids = std::collections::HashSet::new();
        for _ in 0..100_000 {
            let id = new_trace_id();
            assert!(!id.is_empty() && id.len() <= 100 && id.chars().all(allowed), "{id}");
            assert!(ids.insert(id));
        }
    }

    #[test]
    fn session_label_edge_spellings_name_no_session() {
        let id = "0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f";
        for label in [
            format!("Claude:{id}"),
            format!("CLAUDE:{id}"),
            format!("claude::{id}"),
            format!("claude: {id}"),
            format!("claude:{id} "),
            format!("claude:{{{id}}}"),
            format!("claude:urn:uuid:{id}"),
            format!("claude={id}"),
            format!("claude{id}"),
            format!(" claude:{id}"),
            format!("claude:{id}/../x"),
            id.to_owned(),
        ] {
            assert_eq!(session_id("claude", Some(&label)), None, "{label:?}");
        }
        // Upper-case hex is not a Claude log name: nothing.
        let upper = id.to_ascii_uppercase();
        assert_eq!(session_id("claude", Some(&format!("claude:{upper}"))), None);
        // Codex never names a session, even with its own prefix; an empty kind neither.
        assert_eq!(session_id("codex", Some(&format!("codex:{id}"))), None);
        assert_eq!(session_id("", Some(&format!(":{id}"))), None);
    }

    #[test]
    fn a_restarted_app_keeps_the_runs_session_id_and_an_old_entry_reads_nothing() {
        let d = dir("session-restart");
        let emit = |_: &str, _: Value, _: u64| ();
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        let id = "0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f";
        let mut j = job("term-s");
        j.session = id.into();
        read_with(&ctx, &j, false, |_| vec![turn(None)]);
        let saved = Cursors::load(&d).runs.remove("term-s").unwrap();
        assert_eq!(saved.session, id);
        assert_eq!(saved.job("term-s").unwrap().session, id);
        // A cursor file written before sessions existed loads with no session: nothing is read for it.
        let old = dir("session-old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(
            old.join("cursors.json"),
            r#"{"runs":{"term-o":{"at":1,"trace":"h0x-run-9","started_ms":1,"agent":"claude","folder":"/x","turns":3,"cursor":{}}}}"#,
        )
        .unwrap();
        let entry = Cursors::load(&old).runs.remove("term-o").unwrap();
        let again = entry.job("term-o").unwrap();
        assert_eq!((again.session.as_str(), again.turns.load(Ordering::Relaxed)), ("", 3));
        // A stored session of the wrong shape is kept as text but `turns` reads nothing for it.
        let bad = RunCursor { session: "../x".into(), ..entry };
        assert_eq!(bad.job("term-o").unwrap().session, "../x");
        assert!(!crate::agent_usage::valid_session_id(&bad.session));
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&old);
    }

    #[test]
    fn only_a_valid_claude_session_label_names_a_session_to_read() {
        let id = "0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f";
        assert_eq!(session_id("claude", Some(&format!("claude:{id}"))).as_deref(), Some(id));
        for (kind, label) in [("claude", None), ("claude", Some("")), ("claude", Some("claude:")), ("claude", Some("claude:../x")), ("claude", Some("codex:0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f")), ("codex", Some("codex:0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f")), ("gemini", Some("claude:0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f"))] {
            assert_eq!(session_id(kind, label), None, "{kind} {label:?}");
        }
    }

    #[test]
    fn only_local_claude_and_codex_runs_with_a_folder_are_read() {
        let running = |kind: &'static str, folder: Option<&str>, remote: bool| Running {
            kind,
            since: Instant::now(),
            started: SystemTime::now(),
            folder: folder.map(Into::into),
            session: String::new(),
            trace: "t".into(),
            last_read: Instant::now(),
            turns: Arc::new(AtomicU64::new(0)),
            remote,
        };
        let job = running("codex", Some("C:\\work\\repo"), false).job("a").unwrap();
        assert_eq!((job.kind, job.usage_kind, job.folder), ("codex", AgentKind::Codex, PathBuf::from("C:\\work\\repo")));
        assert!(running("claude", Some("/srv/x"), false).job("a").is_some());
        for (kind, folder, remote) in [
            ("claude", Some("/srv/x"), true),
            ("claude", None, false),
            ("gemini", Some("/srv/x"), false),
            ("opencode", Some("/srv/x"), false),
            ("other", Some("/srv/x"), false),
        ] {
            assert!(running(kind, folder, remote).job("a").is_none(), "{kind} {folder:?} {remote}");
        }
    }

    #[test]
    fn a_stored_run_resumes_under_its_trace_and_a_gone_terminal_can_be_finished() {
        let d = dir("resume");
        let emit = |_: &str, _: Value, _: u64| ();
        let usage = |_: &str, _: u64, _: f64| ();
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        // Keyed by terminal id, with the trace id and what is needed to end the run inside.
        let mut j = job("term-7");
        j.trace = "h0x-run-1".into();
        read_with(&ctx, &j, false, |c| {
            *c = cursor_at(42);
            vec![turn(None), turn(None)]
        });
        let saved = Cursors::load(&d).runs.remove("term-7").unwrap();
        assert_eq!((saved.trace.as_str(), saved.agent.as_str(), saved.turns), ("h0x-run-1", "claude", 2));
        assert_eq!(saved.cursor, cursor_at(42));
        // After a restart the same terminal gets the same trace and the stored count.
        let again = saved.job("term-7").unwrap();
        assert_eq!((again.trace.as_str(), again.kind, again.turns.load(Ordering::Relaxed)), ("h0x-run-1", "claude", 2));
        assert_eq!(again.folder, PathBuf::from("/x/y"));
        // The final read starts from the stored cursor, sends `$ai_trace` with the whole count, and clears the entry.
        let got = std::cell::RefCell::new(Vec::new());
        let emit = |n: &str, p: Value, _: u64| got.borrow_mut().push((n.to_string(), p));
        let ctx = Ctx { dir: &d, since: &|| Some(0), now: &now, token_saver: false, redact: &|_| None, emit: &emit, usage: &usage };
        read_with(&ctx, &again, true, |c| {
            assert_eq!(*c, cursor_at(42));
            vec![turn(None)]
        });
        ctx.trace_ended(&again);
        let got = got.into_inner();
        assert_eq!(got[1].0, "$ai_trace");
        assert_eq!((got[0].1["$ai_trace_id"].clone(), got[1].1["turns"].clone()), (json!("h0x-run-1"), json!(3)));
        assert!(Cursors::load(&d).runs.is_empty());
        // An entry that cannot say what ran where is not finished.
        let bare = RunCursor { at: 1, trace: String::new(), started_ms: 0, agent: String::new(), folder: String::new(), session: String::new(), turns: 0, cursor: TurnCursor::default() };
        assert!(bare.job("t").is_none());
    }

    #[test]
    fn one_bad_entry_in_the_cursor_file_drops_only_that_entry() {
        let d = dir("one-bad");
        std::fs::create_dir_all(&d).unwrap();
        let now = unix_secs();
        let good = json!({ "at": now, "cursor": { "offsets": { "f.jsonl": 3 } } });
        let file = json!({ "runs": { "a": good, "b": { "at": "x", "cursor": 1 }, "c": 5, "d": { "at": now, "cursor": {} }, "e": null } });
        std::fs::write(d.join("cursors.json"), file.to_string()).unwrap();
        let store = Cursors::load(&d);
        let mut keys: Vec<&String> = store.runs.keys().collect();
        keys.sort();
        assert_eq!(keys, ["a", "d"]);
        assert_eq!(store.runs["a"].cursor, cursor_at(3));
    }

    const SID: &str = "0b0c3f5e-1a2b-4c3d-8e4f-5a6b7c8d9e0f";

    /// Unix milliseconds, `s` seconds after 2026-01-01T00:00:00Z.
    fn at(s: u64) -> u64 {
        1_767_225_600_000 + s * 1000
    }

    /// One home with a real Claude transcript: what is typed goes through the reader, the sharing
    /// rule and the queue file, at the times the test names.
    struct World {
        home: PathBuf,
        log: PathBuf,
        app: TestApp,
        /// The run in terminal `term`, started at `at(0)`.
        job: Job,
        lines: std::cell::Cell<u64>,
        redacted: std::cell::RefCell<Vec<String>>,
        booked: std::cell::RefCell<Vec<u64>>,
    }

    impl World {
        fn new(name: &str) -> World {
            let home = dir(name);
            let project = home.join(".claude").join("projects").join("p");
            std::fs::create_dir_all(&project).unwrap();
            let mut j = job("term");
            (j.session, j.started) = (SID.into(), UNIX_EPOCH + Duration::from_millis(at(0)));
            World {
                log: project.join(format!("{SID}.jsonl")),
                app: TestApp::open(&home.join("app"), None),
                home,
                job: j,
                lines: Default::default(),
                redacted: Default::default(),
                booked: Default::default(),
            }
        }

        /// The app quits and starts again at `now`: all it knows comes from its files.
        fn restart(&mut self, share: bool, now: u64) {
            self.app = TestApp::open(&self.home.join("app"), self.app.account());
            self.app.note_sharing(share, now);
            if let Some(run) = Cursors::load(&self.home.join("usage")).runs.remove("term") {
                self.job = run.job("term").unwrap();
            }
        }

        fn line(&self, v: Value) {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.log).unwrap();
            writeln!(f, "{v}").unwrap();
        }

        fn queue_line(&self, operation: &str, ms: u64) {
            self.line(json!({ "type": "queue-operation", "operation": operation, "timestamp": iso8601(ms), "sessionId": SID }));
        }

        /// A prompt line whose `timestamp` is `time`, and the agent's reply to it at `ms`.
        fn say_with(&self, time: Value, ms: u64, text: &str) {
            let n = self.lines.get() + 1;
            self.lines.set(n);
            self.line(json!({ "type": "user", "timestamp": time, "uuid": format!("p{n}"), "message": { "role": "user", "content": text } }));
            let usage = json!({ "input_tokens": 1, "output_tokens": 9 });
            self.line(json!({ "type": "assistant", "timestamp": iso8601(ms), "message": { "id": format!("r{n}"), "model": "claude-sonnet-4-5", "content": [], "usage": usage } }));
        }

        fn say(&self, ms: u64, text: &str) {
            self.say_with(json!(iso8601(ms)), ms, text);
        }

        /// The read at `now`; `during` runs while a prompt is being redacted.
        fn read_while(&self, now: u64, finish: bool, during: &dyn Fn(&TestApp)) -> usize {
            let redact = |text: &str| {
                self.redacted.borrow_mut().push(text.to_owned());
                during(&self.app);
                Some(text.to_owned())
            };
            let emit = |name: &str, props: Value, at: u64| self.app.event_at(name, props, at);
            let usage = |_: &str, tokens: u64, _: f64| self.booked.borrow_mut().push(tokens);
            let ctx = Ctx { dir: &self.home.join("usage"), since: &|| self.app.since(), now: &|| now, token_saver: false, redact: &redact, emit: &emit, usage: &usage };
            let window = (self.job.started, UNIX_EPOCH + Duration::from_millis(now));
            let n = read_with(&ctx, &self.job, finish, |c| crate::agent_usage::turns_under(&self.home, SID, window, c, finish));
            if finish {
                ctx.trace_ended(&self.job);
            }
            n
        }

        fn read(&self, now: u64, finish: bool) -> usize {
            self.read_while(now, finish, &|_| ())
        }

        /// `sent` is in the queue file and in the sent body, `held` in neither, and all is from `sender`.
        #[track_caller]
        fn check(&self, sent: &[&str], held: &[&str], sender: &str, case: &str) {
            let (kept, body) = self.app.out();
            for (place, bytes) in [("queue", &kept), ("body", &body)] {
                for text in sent {
                    assert!(bytes.contains(text), "{case}: {text} missing in the {place}: {bytes}");
                }
                for text in held {
                    assert!(!bytes.contains(text), "{case}: {text} in the {place}: {bytes}");
                }
            }
            for line in kept.lines() {
                assert_eq!(serde_json::from_str::<Value>(line).unwrap()["distinct_id"], sender, "{case}: {line}");
            }
        }
    }

    /// The sender while signed out (the install id) and signed in.
    fn senders() -> [(Option<(&'static str, &'static str)>, String); 2] {
        [(None, "ab".repeat(16)), (Some(("u_1", "github")), "account:u_1".into())]
    }

    #[test]
    fn a_prompt_typed_while_sharing_was_off_is_not_sent_and_one_typed_after_goes_in_the_same_read() {
        for (who, sender) in senders() {
            // With `held`, a read while off leaves the prompt as the open turn the next read closes.
            for held in [false, true] {
                let case = format!("{sender}, held {held}");
                let w = World::new("off-type-on");
                w.app.note_sharing(true, at(0));
                w.app.note_sharing(false, at(10));
                w.app.identify(who);
                w.say(at(20), "bravooff");
                if held {
                    assert_eq!(w.read(at(25), false), 0, "{case}: still open");
                }
                w.app.note_sharing(true, at(30));
                w.say(at(40), "charlieon");
                assert_eq!(w.read(at(50), true), 2, "{case}: both are read");
                assert_eq!(*w.redacted.borrow(), ["charlieon"], "{case}: the core is not asked about a dropped prompt");
                w.check(&["charlieon"], &["bravooff"], &sender, &case);
                assert_eq!(*w.booked.borrow(), [10, 10], "{case}");
            }
        }
    }

    #[test]
    fn a_prompt_typed_while_off_is_not_sent_after_a_restart_either() {
        for (who, sender) in senders() {
            // Switched on again after the restart, or already on when the app starts.
            for on_at_start in [false, true] {
                let case = format!("{sender}, on at start {on_at_start}");
                let mut w = World::new("off-restart");
                w.app.note_sharing(true, at(0));
                w.app.note_sharing(false, at(10));
                w.app.identify(who);
                w.say(at(20), "bravooff");
                w.restart(on_at_start, at(30));
                w.app.note_sharing(true, at(35));
                w.say(at(40), "charlieon");
                assert_eq!(w.read(at(50), true), 2, "{case}");
                w.check(&["charlieon"], &["bravooff"], &sender, &case);
            }
        }
    }

    #[test]
    fn a_prompt_typed_while_the_app_was_closed_is_sent_when_sharing_stayed_on() {
        for (who, sender) in senders() {
            let mut w = World::new("closed-on");
            w.app.identify(who);
            w.app.note_sharing(true, at(0));
            w.say(at(10), "alphaon");
            w.read(at(15), false);
            w.say(at(20), "bravoclosed");
            w.restart(true, at(30));
            assert_eq!(w.app.since(), Some(at(0)), "a start with both on does not move it");
            assert_eq!(w.read(at(50), true), 2, "{sender}");
            w.check(&["alphaon", "bravoclosed"], &[], &sender, &sender);
        }
    }

    #[test]
    fn signing_in_while_off_sends_later_prompts_as_the_account_and_never_the_off_ones() {
        let w = World::new("sign-in-off");
        w.app.note_sharing(true, at(0));
        w.app.note_sharing(false, at(10));
        w.say(at(12), "bravosignedout");
        w.app.identify(Some(("u_1", "github")));
        w.say(at(15), "bravosignedin");
        w.app.note_sharing(true, at(20));
        w.say(at(25), "charlieon");
        w.read(at(30), true);
        w.check(&["charlieon"], &["bravosignedout", "bravosignedin", "$identify"], "account:u_1", "signed in while off");
    }

    #[test]
    fn a_prompt_is_sent_from_the_very_millisecond_sharing_came_on() {
        let w = World::new("boundary");
        let since = at(30);
        w.app.note_sharing(true, since);
        w.say(since - 1, "onebefore");
        w.say(since, "exactlyat");
        w.say(since + 1, "oneafter");
        assert_eq!(w.read(at(50), true), 3);
        w.check(&["exactlyat", "oneafter"], &["onebefore"], &"ab".repeat(16), "boundary");
    }

    #[test]
    fn a_transcript_prompt_without_a_usable_time_is_not_sent() {
        let times = [
            json!(null),
            json!(""),
            json!(0),
            json!("soon"),
            json!("1970-01-01T00:00:00.000Z"),
            json!("1969-12-31T23:59:59.000Z"),
            json!("0000-01-01T00:00:00Z"),
            json!("9999-12-31T23:59:59.999Z"),
        ];
        for time in times {
            let mut w = World::new("bad-time");
            // Even a run that began at 0 does not make such a time a good one.
            w.job.started = UNIX_EPOCH;
            w.app.note_sharing(true, at(10));
            w.say_with(time.clone(), at(20), "bravowhen");
            w.say(at(30), "charlieon");
            w.read(at(50), true);
            w.check(&["charlieon"], &["bravowhen"], &"ab".repeat(16), &time.to_string());
        }
    }

    #[test]
    fn sharing_that_goes_off_during_a_read_stops_the_rest_even_when_it_comes_back_on() {
        for back_on in [false, true] {
            let w = World::new("during");
            w.app.note_sharing(true, at(0));
            w.say(at(10), "alphafirst");
            w.say(at(20), "alphasecond");
            let flip = |a: &TestApp| {
                a.note_sharing(false, at(30));
                if back_on {
                    a.note_sharing(true, at(31));
                }
            };
            assert_eq!(w.read_while(at(40), true, &flip), 2);
            assert_eq!(*w.redacted.borrow(), ["alphafirst"], "back on {back_on}: nothing is redacted after the change");
            // The run began before sharing came back on: no `$ai_trace` either.
            assert_eq!(w.app.out(), Default::default(), "back on {back_on}");
            assert_eq!(*w.booked.borrow(), [10, 10], "booked all the same");
        }
    }

    #[test]
    fn dropped_prompts_are_booked_once_and_no_later_read_or_restart_sends_them() {
        let mut w = World::new("dropped-once");
        w.app.note_sharing(true, at(0));
        w.app.note_sharing(false, at(10));
        w.say(at(20), "bravoone");
        w.say(at(21), "bravotwo");
        assert_eq!(w.read(at(25), false), 1, "the last one is still open");
        w.app.note_sharing(true, at(30));
        w.say(at(40), "charlieon");
        assert_eq!(w.read(at(45), false), 1);
        w.restart(true, at(50));
        assert_eq!(w.read(at(55), false), 0);
        assert_eq!(w.read(at(60), true), 1);
        assert_eq!(*w.booked.borrow(), [10, 10, 10]);
        w.check(&["charlieon"], &["bravoone", "bravotwo"], &"ab".repeat(16), "across reads");
    }

    #[test]
    fn prompts_queued_while_on_still_go_after_the_switch_is_off() {
        let w = World::new("queued-then-off");
        w.app.note_sharing(true, at(0));
        w.say(at(10), "alphaon");
        w.say(at(11), "alphaopen");
        w.read(at(15), false);
        w.app.note_sharing(false, at(20));
        w.read(at(25), true);
        w.check(&["alphaon"], &["alphaopen"], &"ab".repeat(16), "off after queueing");
    }

    #[test]
    fn a_message_queued_while_off_and_delivered_while_on_is_not_sent_but_later_prompts_are() {
        // How the message enters and leaves the queue; the last field: without a readable time.
        let ways: [(&str, &[&str], bool); 6] = [
            ("enqueue", &["dequeue"], false),
            ("enqueue", &["remove"], false),
            ("enqueue", &["popAll"], false),
            ("enqueue", &["dequeue"], true),
            ("hold", &[], false),
            ("hold", &[], true),
        ];
        for (enter, leave, no_time) in ways {
            // `busy`: an agent turn is open while it is queued. `split`: a read and a restart come between.
            for (busy, split) in [(false, false), (false, true), (true, false), (true, true)] {
                let case = format!("{enter} {leave:?}, no time {no_time}, busy {busy}, split {split}");
                let mut w = World::new("queued-off");
                w.app.note_sharing(false, at(0));
                if busy {
                    w.say(at(10), "bravofirst");
                }
                if no_time {
                    w.line(json!({ "type": "queue-operation", "operation": enter, "timestamp": "soon", "content": "bravoqueued" }));
                } else {
                    w.queue_line(enter, at(20));
                }
                w.app.note_sharing(true, at(30));
                if split {
                    w.read(at(31), false);
                    w.restart(true, at(32));
                }
                for op in leave {
                    w.queue_line(op, at(40));
                }
                // Lines that are no typed prompt do not use up what is known of the queue.
                w.line(json!({ "type": "user", "timestamp": iso8601(at(41)), "toolUseResult": {}, "message": { "content": [{ "type": "tool_result", "content": "ok" }] } }));
                w.line(json!({ "type": "user", "timestamp": iso8601(at(42)), "isMeta": true, "message": { "content": "meta" } }));
                w.line(json!({ "type": "user", "timestamp": iso8601(at(43)), "message": { "content": "<command-name>/clear</command-name>" } }));
                w.say(at(44), "bravoqueued");
                w.say(at(50), "charlieon");
                w.read(at(60), true);
                w.check(&["charlieon"], &["bravofirst", "bravoqueued"], &"ab".repeat(16), &case);
            }
        }
    }

    #[test]
    fn of_several_queued_messages_the_one_typed_while_off_is_never_sent() {
        // Delivered one by one, or both in one prompt.
        for together in [false, true] {
            let w = World::new("several-queued");
            w.app.note_sharing(false, at(0));
            w.queue_line("enqueue", at(20));
            w.app.note_sharing(true, at(30));
            w.queue_line("enqueue", at(35));
            w.queue_line("dequeue", at(40));
            if together {
                w.queue_line("dequeue", at(40));
                w.say(at(41), "deltaon\nbravooff");
            } else {
                w.say(at(41), "bravooff");
                w.queue_line("dequeue", at(45));
                w.say(at(46), "deltaon");
            }
            w.say(at(50), "charlieon");
            w.read(at(60), true);
            w.check(&["charlieon"], &["bravooff"], &"ab".repeat(16), &format!("together {together}"));
        }
    }

    #[test]
    fn a_message_queued_and_delivered_while_on_is_sent() {
        let w = World::new("queued-on");
        w.app.note_sharing(true, at(10));
        w.queue_line("enqueue", at(20));
        w.queue_line("dequeue", at(30));
        w.say(at(31), "alphaqueued");
        w.read(at(40), true);
        w.check(&["alphaqueued"], &[], &"ab".repeat(16), "queued while on");
    }

    #[test]
    fn a_trace_counts_the_sent_turns_only_and_needs_a_run_begun_since_sharing_came_on() {
        let traces = |w: &World| -> Vec<Value> {
            let (kept, _) = w.app.out();
            let events = kept.lines().map(|l| serde_json::from_str::<Value>(l).unwrap());
            events.filter(|e| e["event"] == "$ai_trace").map(|e| e["properties"]["turns"].clone()).collect()
        };
        // The run starts at `at(0)`: sharing came on a millisecond after, with, or before it.
        for (since, want) in [(at(0) + 1, vec![]), (at(0), vec![json!(2)]), (at(0) - 1, vec![json!(2)])] {
            let mut w = World::new("trace");
            w.app.note_sharing(true, since);
            w.say(at(10), "alphaone");
            // Taken from the queue at an unknown time: read and booked, not sent, not counted.
            w.queue_line("dequeue", at(20));
            w.say(at(21), "alphaunknown");
            w.read(at(25), false);
            w.restart(true, at(26));
            w.say(at(30), "alphathree");
            w.read(at(40), true);
            assert_eq!(w.booked.borrow().len(), 3);
            assert_eq!(traces(&w), want, "since {since}");
        }
        // A run with an off period in it, and one that ends while off.
        for back_on in [true, false] {
            let w = World::new("trace-gap");
            w.app.note_sharing(true, at(0));
            w.say(at(10), "alphaone");
            w.app.note_sharing(false, at(20));
            if back_on {
                w.app.note_sharing(true, at(30));
            }
            w.read(at(40), true);
            assert_eq!(traces(&w), Vec::<Value>::new(), "back on {back_on}");
        }
    }

    #[test]
    fn no_event_carries_a_lifetime_total_and_the_booking_is_always_noted() {
        for source in [include_str!("events.rs"), include_str!("../analytics.rs")] {
            let code = source.split("#[cfg(test)]").next().unwrap();
            assert!(!code.contains("saved_total") && !code.contains("outputs_total"), "a lifetime total holds savings from while sharing was off");
        }
        // The booking goes through the store and `Analytics::book` first, whatever the switch says.
        let code = include_str!("events.rs").split("pub fn token_saver_daily(").nth(1).unwrap();
        let code = &code[..code.find("\n}").unwrap()];
        let (booked, asked) = (code.find("book_saved(total)").unwrap(), code.find("if crate::analytics::booked_while_sharing()").unwrap());
        assert!(booked < asked && asked < code.find("event(\"token_saver_daily\"").unwrap(), "{code}");
    }

    /// Runs the test `name` again in a process with an app home of its own: a flush writes there. True in that process.
    fn in_own_home(name: &str) -> bool {
        const CHILD: &str = "H0X_TEST_EVENTS_OWN_HOME";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = dir(&format!("home-{name}"));
        std::fs::create_dir_all(&home).unwrap();
        // Named from the crate's root: how the file is included decides the path.
        let test = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    /// Reads `address`'s turns up to the `upto`th, 30 tokens and half a dollar each. Its stored place says how many were read.
    fn read_up_to(address: &str, started: SystemTime, upto: u64) -> usize {
        read_up_to_while(address, started, upto, &|| ())
    }

    fn read_up_to_while(address: &str, started: SystemTime, upto: u64, during: &dyn Fn()) -> usize {
        let redact = |_: &str| {
            during();
            None
        };
        let ctx = Ctx { dir: &usage_dir(), since: &|| Some(0), now: &now, token_saver: false, redact: &redact, emit: &|_, _, _| (), usage: &crate::activity::add_usage };
        read_with(&ctx, &Job { started, ..job(address) }, false, |c| {
            let done = (0..=upto).find(|n| *c == cursor_at(*n)).unwrap_or(0);
            *c = cursor_at(upto);
            vec![turn(Some("go")); (upto - done) as usize]
        })
    }

    /// The app ended and starts again: only the files are left.
    fn restart() {
        UNSAVED.lock().unwrap().clear();
        crate::activity::tests::forget_pending();
    }

    /// Tokens and cost in activity.json.
    fn booked_in_file() -> (u64, f64) {
        let Ok(text) = std::fs::read_to_string(usage_dir().join("activity.json")) else { return (0, 0.0) };
        let file: Value = serde_json::from_str(&text).unwrap();
        let days = file["days"].as_object().unwrap();
        (days.values().map(|d| d["tokens"].as_u64().unwrap()).sum(), days.values().map(|d| d["cost_usd"].as_f64().unwrap_or(0.0)).sum())
    }

    #[test]
    fn usage_is_booked_once_while_the_place_of_the_last_read_cannot_be_written() {
        if !in_own_home("usage_is_booked_once_while_the_place_of_the_last_read_cannot_be_written") {
            return;
        }
        let started = SystemTime::now();
        let blocker = usage_dir().join("cursors.json.tmp");
        for restarted in [false, true] {
            let _ = std::fs::remove_dir_all(usage_dir());
            restart();
            std::fs::create_dir_all(&blocker).unwrap();
            assert_eq!(read_up_to("u", started, 2), 2);
            crate::activity::session_started();
            crate::activity::finish();
            assert_eq!(booked_in_file(), (0, 0.0), "the next start would read these turns again");
            assert!(std::fs::read_to_string(usage_dir().join("activity.json")).unwrap().contains("\"sessions\": 1"), "the rest is written");
            assert_eq!(read_up_to("u", started, 2), 0, "this run goes on from the place in memory");
            assert_eq!(read_up_to("u", started, 3), 1);
            crate::activity::finish();
            crate::activity::finish();
            assert_eq!(booked_in_file(), (0, 0.0));
            if restarted {
                restart();
            }
            std::fs::remove_dir(&blocker).unwrap();
            assert_eq!(read_up_to("u", started, 4), if restarted { 4 } else { 1 });
            crate::activity::finish();
            crate::activity::finish();
            assert_eq!(booked_in_file(), (120, 2.0), "restarted: {restarted}");
            restart();
            assert_eq!(read_up_to("u", started, 4), 0, "the place is saved now");
            crate::activity::finish();
            assert_eq!(booked_in_file(), (120, 2.0));
        }
    }

    #[test]
    fn turns_wait_while_the_place_of_the_last_read_cannot_be_read() {
        if !in_own_home("turns_wait_while_the_place_of_the_last_read_cannot_be_read") {
            return;
        }
        let started = SystemTime::now();
        read_up_to("u", started, 2);
        crate::activity::finish();
        let file = usage_dir().join("cursors.json");
        let before = std::fs::read(&file).unwrap();
        {
            let _held = crate::persist::Held::unreadable(&file);
            for _ in 0..3 {
                assert_eq!(read_up_to("u", started, 3), 0);
                crate::activity::finish();
            }
            restart();
            assert_eq!(read_up_to("u", started, 3), 0);
        }
        assert_eq!(std::fs::read(&file).unwrap(), before, "not written over");
        assert_eq!(booked_in_file(), (60, 1.0));
        assert_eq!(read_up_to("u", started, 3), 1);
        crate::activity::finish();
        assert_eq!(booked_in_file(), (90, 1.5));
    }

    #[test]
    fn usage_stays_until_the_record_can_be_written_whichever_file_works_first() {
        if !in_own_home("usage_stays_until_the_record_can_be_written_whichever_file_works_first") {
            return;
        }
        let started = SystemTime::now();
        let (record, place) = (usage_dir().join("activity.json"), usage_dir().join("cursors.json.tmp"));
        for blocked in [vec![&record], vec![&record, &place], vec![&place, &record]] {
            let _ = std::fs::remove_dir_all(usage_dir());
            restart();
            for path in &blocked {
                std::fs::create_dir_all(path.join("inside")).unwrap();
            }
            read_up_to("u", started, 2);
            for path in &blocked {
                crate::activity::finish();
                crate::activity::finish();
                std::fs::remove_dir_all(path).unwrap();
            }
            read_up_to("u", started, 3);
            crate::activity::finish();
            crate::activity::finish();
            assert_eq!(booked_in_file(), (90, 1.5), "{blocked:?}");
        }
    }

    #[test]
    fn usage_whose_place_was_saved_is_written_although_a_later_place_is_not() {
        if !in_own_home("usage_whose_place_was_saved_is_written_although_a_later_place_is_not") {
            return;
        }
        let started = SystemTime::now();
        read_up_to("u", started, 1);
        let blocker = usage_dir().join("cursors.json.tmp");
        std::fs::create_dir_all(&blocker).unwrap();
        read_up_to("u", started, 2);
        crate::activity::finish();
        restart();
        std::fs::remove_dir(&blocker).unwrap();
        read_up_to("u", started, 2);
        crate::activity::finish();
        assert_eq!(booked_in_file(), (60, 1.0));
    }

    /// The window writes the record about once a minute, also while turns are being read.
    #[test]
    fn a_record_written_during_a_read_whose_place_then_cannot_be_saved_counts_nothing_twice() {
        if !in_own_home("a_record_written_during_a_read_whose_place_then_cannot_be_saved_counts_nothing_twice") {
            return;
        }
        let started = SystemTime::now();
        let blocker = usage_dir().join("cursors.json.tmp");
        std::fs::create_dir_all(&blocker).unwrap();
        read_up_to_while("u", started, 1, &crate::activity::finish);
        crate::activity::finish();
        restart();
        std::fs::remove_dir(&blocker).unwrap();
        read_up_to("u", started, 1);
        crate::activity::finish();
        assert_eq!(booked_in_file(), (30, 0.5));
    }

    #[test]
    fn after_a_damaged_place_file_nothing_booked_is_booked_again_and_new_turns_count() {
        if !in_own_home("after_a_damaged_place_file_nothing_booked_is_booked_again_and_new_turns_count") {
            return;
        }
        let file = usage_dir().join("cursors.json");
        let started = SystemTime::now() - Duration::from_secs(60);
        read_up_to("old", started, 2);
        let good = std::fs::read(&file).unwrap();
        let mut bom = b"\xef\xbb\xbf".to_vec();
        bom.extend(&good);
        let wrong_entry = json!({ "runs": { "old": { "at": "x" } } }).to_string().into_bytes();
        for (what, bad) in [
            ("empty", Vec::new()),
            ("cut off", good[..good.len() / 2].to_vec()),
            ("zeros", vec![0; 32]),
            ("not text", b"\xff\xfe{}".to_vec()),
            ("a BOM", bom),
            ("no runs", b"{}".to_vec()),
            ("runs of another shape", br#"{"runs":[]}"#.to_vec()),
            ("one entry of another shape", wrong_entry),
        ] {
            let _ = std::fs::remove_dir_all(usage_dir());
            restart();
            read_up_to("old", started, 2);
            crate::activity::finish();
            assert_eq!(booked_in_file(), (60, 1.0), "{what}");
            std::fs::write(&file, bad).unwrap();
            restart();
            read_up_to("old", started, 2);
            crate::activity::finish();
            assert_eq!(booked_in_file(), (60, 1.0), "{what}");
            // From there on it counts, also after another start, and so does an agent begun since.
            restart();
            assert_eq!(read_up_to("old", started, 3), 1, "{what}");
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(read_up_to("new", SystemTime::now(), 2), 2, "{what}");
            crate::activity::finish();
            assert_eq!(booked_in_file(), (150, 2.5), "{what}");
        }
    }

    #[test]
    fn a_damaged_place_file_that_cannot_be_replaced_either_books_nothing_again() {
        if !in_own_home("a_damaged_place_file_that_cannot_be_replaced_either_books_nothing_again") {
            return;
        }
        let started = SystemTime::now() - Duration::from_secs(60);
        read_up_to("old", started, 2);
        crate::activity::finish();
        std::fs::write(usage_dir().join("cursors.json"), "{ nope").unwrap();
        let blocker = usage_dir().join("cursors.json.tmp");
        std::fs::create_dir_all(&blocker).unwrap();
        for _ in 0..3 {
            restart();
            read_up_to("old", started, 2);
            crate::activity::finish();
            assert_eq!(booked_in_file(), (60, 1.0));
        }
        std::fs::remove_dir(&blocker).unwrap();
        crate::activity::finish();
        assert_eq!(read_up_to("old", started, 3), 1);
        crate::activity::finish();
        assert_eq!(booked_in_file(), (90, 1.5));
    }

    #[test]
    fn a_damaged_activity_record_is_told_once_with_the_place_it_went() {
        if !in_own_home("a_damaged_activity_record_is_told_once_with_the_place_it_went") {
            return;
        }
        std::fs::create_dir_all(usage_dir()).unwrap();
        std::fs::write(usage_dir().join("activity.json"), "{ cut").unwrap();
        for _ in 0..3 {
            crate::activity::session_started();
            crate::activity::finish();
        }
        let aside = std::fs::read_dir(usage_dir()).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().contains("damaged")).unwrap();
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "{ cut");
        let told: Vec<_> = crate::mods::take_troubles().into_iter().filter(|(title, _)| title.contains("activity")).collect();
        assert!(told.len() == 1 && told[0].1.contains(&aside.display().to_string()), "{told:?}");
        assert!(crate::mods::take_troubles().is_empty(), "each once");
    }
}
