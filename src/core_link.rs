//! One framed connection to h0x-core through `h0x-core connect`: JSON-RPC on
//! channel 0, terminal byte streams on their own channels.

use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HEADER: usize = 9;
/// A core drops a client rather than queue more than this for it (its `MAX_CONTROL`).
const MAX_FRAME: usize = 64 << 20;
/// An event line still without its end past this is not waited for.
const MAX_LINE: usize = 16 << 20;
/// Output kept for attaches still waiting for their reply; a core sends 256 KiB a channel without credit.
const MAX_EARLY: usize = 16 << 20;
pub const DATA: u8 = 0;
pub const CREDIT: u8 = 1;
pub const CLOSE: u8 = 2;
pub const RESIZE: u8 = 3;
pub const FOCUS: u8 = 4;
pub const FACTS: u8 = 5;
pub const AUTOMATIC_INPUT: u8 = 6;

pub enum Stream {
    Data(Vec<u8>),
    /// The core ended the stream; the payload says why (e.g. the program exited).
    Closed(Value),
    /// The connection to the core dropped. The program is most likely still
    /// running (cores restart and their programs survive), so reattach later.
    Lost,
}

/// Event streams are lines; DATA frame boundaries can fall anywhere in a line.
#[derive(Default)]
pub struct EventLines {
    pending: Vec<u8>,
    /// The last event applied: older ones were in the snapshot.
    seq: u64,
    /// Every terminal the stream describes, in its order (schema/README.md, Events).
    terminals: Vec<Value>,
    /// Each terminal's highest `h0x.seen` among the label changes since the
    /// last `take_seen`: `terminals` keeps only the last, which may hide a
    /// write of ours under a later, lower one (docs/labels.md).
    seen: HashMap<String, u64>,
    /// A fresh snapshot replaced the terminals since the last `take_seen`.
    resynced: bool,
    /// Another computer's word and since when, by this computer's clock: theirs may be hours off.
    words: HashMap<String, (Value, u64)>,
}

/// What a push changed.
#[derive(Default)]
pub struct Pushed {
    /// A layout document changed, or events were missed: read them again.
    pub docs: bool,
    pub terminals: bool,
}

impl EventLines {
    /// From `events.subscribe`'s reply: its `seq` and `terminals`.
    pub fn new(snapshot: &Value) -> Self {
        let terminals = snapshot["terminals"].as_array().cloned().unwrap_or_default();
        let mut lines = EventLines { seq: snapshot["seq"].as_u64().unwrap_or(0), terminals, resynced: true, ..Default::default() };
        lines.note_words();
        lines
    }

    fn note_words(&mut self) {
        let now = crate::model::now_ms();
        let before = std::mem::take(&mut self.words);
        for t in &self.terminals {
            let word = &t["status"]["state"];
            let Some(address) = t["address"].as_str().filter(|a| a.contains('/') && !word.is_null()) else { continue };
            let since = before.get(address).filter(|(w, _)| w == word).map_or(now, |(_, since)| *since);
            self.words.insert(address.to_owned(), (word.clone(), since));
        }
    }

    /// The `h0x.seen` values that went by, and whether a snapshot replaced everything.
    pub fn take_seen(&mut self) -> (HashMap<String, u64>, bool) {
        (std::mem::take(&mut self.seen), std::mem::take(&mut self.resynced))
    }

    fn note_seen(&mut self, address: &Value, labels: &Value) {
        let (Some(address), Some(seen)) = (address.as_str(), labels["h0x.seen"].as_str().and_then(|s| s.parse::<u64>().ok())) else { return };
        let high = self.seen.entry(address.to_owned()).or_default();
        *high = (*high).max(seen);
    }

    /// The live terminals, as `terminal.list` puts them.
    pub fn live(&self) -> Value {
        let live: Vec<&Value> = self.terminals.iter().filter(|t| t["state"] == "live").collect();
        json!({ "terminals": live })
    }

    /// Parent references from cores may still use host names. All app
    /// consumers need the same addresses as the terminal records themselves.
    pub fn live_for(&self, hello: &Value, machines: &Value) -> Value {
        let mut live = self.live();
        for terminal in live["terminals"].as_array_mut().into_iter().flatten() {
            if let Some((_, since)) = terminal["address"].as_str().and_then(|a| self.words.get(a)) {
                terminal["status_ms"] = (*since).into();
            }
            let Some(parent) = terminal["parent"].as_str() else { continue };
            let Some((prefix, id)) = parent.split_once('/') else { continue };
            let local = [hello["core"]["id"].as_str(), hello["core"]["name"].as_str()].contains(&Some(prefix));
            if local {
                terminal["parent"] = id.into();
                continue;
            }
            let known = machines["machines"].as_array().into_iter().flatten();
            // Preserve normalized names before considering a core's host name.
            let machine = known.clone().find(|m| m["name"] == prefix || m["id"] == prefix)
                .or_else(|| {
                    let mut hosts = known.filter(|m| m["host"] == prefix);
                    match (hosts.next(), hosts.next()) {
                        (Some(machine), None) => Some(machine),
                        _ => None,
                    }
                });
            let Some(name) = machine.and_then(|m| m["name"].as_str()) else { continue };
            terminal["parent"] = format!("{name}/{id}").into();
        }
        live
    }

    pub fn push(&mut self, bytes: &[u8]) -> Pushed {
        // What was kept has no line end.
        let scanned = self.pending.len();
        self.pending.extend_from_slice(bytes);
        let mut consumed = 0;
        let mut pushed = Pushed::default();
        let lines: Vec<Value> = self
            .pending
            .iter()
            .enumerate()
            .skip(scanned)
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| {
                let line = serde_json::from_slice::<Value>(&self.pending[consumed..i]).unwrap_or_default();
                consumed = i + 1;
                line
            })
            .collect();
        self.pending.drain(..consumed);
        for line in lines {
            let p = &line["params"];
            match line["method"].as_str() {
                Some("missed") => {
                    self.terminals = p["terminals"].as_array().cloned().unwrap_or_default();
                    self.seq = p["seq"].as_u64().unwrap_or(self.seq);
                    self.resynced = true;
                    pushed.docs = true;
                    pushed.terminals = true;
                }
                Some("event") if p["seq"].as_u64().is_none_or(|s| s > self.seq) => {
                    self.seq = p["seq"].as_u64().unwrap_or(self.seq);
                    if p["type"] == "doc" {
                        pushed.docs = true;
                    } else {
                        pushed.terminals |= self.apply(p);
                    }
                }
                _ => {}
            }
        }
        self.note_words();
        pushed
    }

    /// One event's change to the terminal it names (schema/README.md, Events).
    fn apply(&mut self, p: &Value) -> bool {
        let (kind, address, data) = (p["type"].as_str().unwrap_or_default(), &p["terminal"], &p["data"]);
        if matches!(kind, "created" | "restarted" | "labels") {
            self.note_seen(address, &data["labels"]);
        }
        let at = self.terminals.iter().position(|t| &t["address"] == address);
        let whole = match kind {
            "created" | "restarted" => Some(data),
            "labels" => data.get("record"),
            _ => None,
        };
        if let Some(record) = whole {
            match at {
                Some(i) => self.terminals[i] = record.clone(),
                None => self.terminals.push(record.clone()),
            }
            return true;
        }
        let Some(i) = at else { return false };
        if kind == "removed" {
            self.terminals.remove(i);
            return true;
        }
        let t = &mut self.terminals[i];
        let word = t["status"]["state"].clone();
        let mut set = |keys: &[&str]| keys.iter().for_each(|k| t[*k] = data[*k].clone());
        match kind {
            "finished" | "lost" => {
                set(&["reason", "exit_code", "signal", "finished_ms"]);
                t["state"] = if kind == "lost" { "live" } else { "finished" }.into();
                if kind == "lost" {
                    t["pid"] = Value::Null;
                }
                t.as_object_mut().map(|r| r.remove("foreground"));
            }
            "status" => {
                set(&["status", "records", "reported"]);
                // The event does not say when: the listing would keep an earlier word's time.
                if data["status"]["state"] != word {
                    t["status_ms"] = crate::model::now_ms().into();
                }
            }
            "turn" => set(&["turn"]),
            "report" => set(&["last_report"]),
            "title" => set(&["title"]),
            "labels" => set(&["labels"]),
            "keep" => set(&["keep"]),
            "size" => set(&["cols", "rows"]),
            "asleep" => {
                set(&["asleep"]);
                if data["asleep"] == true {
                    t["pid"] = Value::Null;
                    t.as_object_mut().map(|r| r.remove("foreground"));
                }
            }
            "foreground" => t["foreground"] = data.clone(),
            _ => return false,
        }
        true
    }
}

#[derive(Default)]
struct Routes {
    closed: bool,
    /// The core's process, once `answers` has asked.
    pid: Option<u32>,
    /// The processes that keep the terminals, asked with it.
    holders: Vec<u32>,
    automatic_input: HashSet<u32>,
    replies: HashMap<u64, mpsc::Sender<Result<Value, Value>>>,
    streams: HashMap<u32, async_channel::Sender<Stream>>,
    /// Frames for a channel whose attach reply hasn't been handled yet.
    early: HashMap<u32, Vec<Stream>>,
    early_bytes: usize,
    /// Attach and subscribe calls under way: only then is `early` filled.
    opening: usize,
    /// Event channels, each with the length of its unfinished line.
    unfinished: HashMap<u32, usize>,
}

impl Routes {
    /// Hands a frame to its channel. True: an event line passed `MAX_LINE`, so
    /// the channel ended here and the core is to be told.
    fn deliver(&mut self, channel: u32, item: Stream) -> bool {
        if let (Some(line), Stream::Data(bytes)) = (self.unfinished.get_mut(&channel), &item) {
            *line = match bytes.iter().rposition(|&b| b == b'\n') {
                Some(end) => bytes.len() - end - 1,
                None => *line + bytes.len(),
            };
            if *line > MAX_LINE {
                tracing::warn!("an event line passed {MAX_LINE} bytes: subscribing again");
                if let Some(tx) = self.streams.get(&channel) {
                    let _ = tx.try_send(Stream::Closed(Value::Null));
                }
                self.forget(channel);
                return true;
            }
        }
        let closing = matches!(item, Stream::Closed(_));
        match self.streams.get(&channel) {
            Some(tx) => {
                let _ = tx.try_send(item);
            }
            None if self.opening > 0 => {
                let len = match &item { Stream::Data(bytes) => bytes.len(), _ => 0 };
                if self.early_bytes + len <= MAX_EARLY {
                    self.early_bytes += len;
                    self.early.entry(channel).or_default().push(item);
                }
            }
            None => {}
        }
        if closing {
            self.automatic_input.remove(&channel);
            self.streams.remove(&channel);
            self.unfinished.remove(&channel);
        }
        false
    }

    fn take_early(&mut self, channel: u32) -> Vec<Stream> {
        let items = self.early.remove(&channel).unwrap_or_default();
        self.early_bytes -= items.iter().map(|i| match i { Stream::Data(bytes) => bytes.len(), _ => 0 }).sum::<usize>();
        items
    }

    fn open(&mut self, channel: u32, tx: async_channel::Sender<Stream>) {
        self.streams.insert(channel, tx);
        for item in self.take_early(channel) {
            self.deliver(channel, item);
        }
    }

    fn forget(&mut self, channel: u32) {
        self.streams.remove(&channel);
        self.automatic_input.remove(&channel);
        self.unfinished.remove(&channel);
        self.take_early(channel);
    }
}

/// An attach or subscribe call under way.
struct Opening<'a>(&'a Mutex<Routes>);

impl<'a> Opening<'a> {
    fn new(routes: &'a Mutex<Routes>) -> Self {
        routes.lock().unwrap().opening += 1;
        Opening(routes)
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let mut r = self.0.lock().unwrap();
        r.opening -= 1;
        if r.opening == 0 {
            r.early.clear();
            r.early_bytes = 0;
        }
    }
}

/// The supported core API generation; a generation change requires a matching app update.
pub const GENERATION: u64 = 1;
/// What the app calls on the core: a core without one of them can't run it.
pub const USES: &[&str] = &["terminal.run", "terminal.list", "terminal.kill", "terminal.label", "terminal.attach", "terminal.keep", "doc.get", "doc.set", "events.subscribe"];

#[derive(Debug)]
pub struct RpcError(pub Value);

impl RpcError {
    pub fn kind(&self) -> Option<&str> { self.0.pointer("/data/kind").and_then(Value::as_str) }
}
impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.get("message").and_then(Value::as_str).unwrap_or("core call failed"))?;
        if let Some(hint) = self.0.pointer("/data/hint").and_then(Value::as_str) { write!(f, " ({hint})")?; }
        Ok(())
    }
}
impl std::error::Error for RpcError {}

pub fn error_kind(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<RpcError>().and_then(RpcError::kind)
}

/// Why a running core can't serve this app.
#[derive(Debug, Clone, PartialEq)]
pub enum Mismatch {
    /// Older than the oldest core this app works with: update the core.
    TooOld { have: String, need: String },
    /// A newer generation than this app speaks: update the app.
    Newer { generation: u64 },
    /// It lacks methods the app calls (an unusual build): update the core.
    Missing(Vec<String>),
}

/// The oldest core this app works with (distribution/core-version).
pub fn core_min() -> &'static str {
    include_str!("../distribution/core-version").trim()
}

fn semver(v: &str) -> (u64, u64, u64) {
    let mut p = v.trim().trim_start_matches("h0x-core ").split(['.', '-']).map(|n| n.parse::<u64>().unwrap_or(0));
    (p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0))
}

/// Whether a core's hello says it can serve this app.
pub fn check(hello: &Value) -> Result<(), Mismatch> {
    let generation = hello.get("generation").and_then(Value::as_u64).unwrap_or(0);
    if generation > GENERATION {
        return Err(Mismatch::Newer { generation });
    }
    let have = hello.get("version").and_then(Value::as_str).unwrap_or("0.0.0").to_owned();
    if generation < GENERATION || semver(&have) < semver(core_min()) {
        return Err(Mismatch::TooOld { have, need: core_min().to_owned() });
    }
    let methods: Vec<&str> = hello.get("methods").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    let missing: Vec<String> = USES.iter().filter(|m| !methods.contains(m)).map(|m| m.to_string()).collect();
    if missing.is_empty() { Ok(()) } else { Err(Mismatch::Missing(missing)) }
}

pub struct Core {
    /// What the core said when we connected (generation, version, methods).
    pub hello: Value,
    /// Frames for the writer thread: a core that stops reading never blocks the caller (the UI).
    writer: mpsc::Sender<Vec<u8>>,
    routes: Arc<Mutex<Routes>>,
    next_id: AtomicU64,
    child: Mutex<Child>,
    /// Closes when the connection to the core drops.
    lost: async_channel::Receiver<()>,
}

pub struct Attached {
    pub channel: u32,
    pub stream: async_channel::Receiver<Stream>,
    pub terminal: Value,
}

fn encode(channel: u32, kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend_from_slice(&channel.to_le_bytes());
    out.push(kind);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

fn read_frame(r: &mut impl Read) -> Option<(u32, u8, Vec<u8>)> {
    let mut h = [0u8; HEADER];
    r.read_exact(&mut h).ok()?;
    let channel = u32::from_le_bytes(h[0..4].try_into().unwrap());
    let len = u32::from_le_bytes(h[5..9].try_into().unwrap()) as usize;
    if len > MAX_FRAME {
        tracing::error!("the core announced a message of {len} bytes, over the {MAX_FRAME} limit: closing the connection");
        return None;
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload).ok()?;
    Some((channel, h[4], payload))
}

#[derive(Debug)]
pub struct ConnectError(pub String);

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConnectError {}

/// The core's own startup error (its JSON on stderr), with the recovery hint.
/// The reply is the whole of stderr, or else its last non-empty line that is a
/// JSON object (a log line may come before it).
fn connect_error(stderr: &str) -> Option<ConnectError> {
    let object = |text: &str| serde_json::from_str::<Value>(text).ok().filter(Value::is_object);
    let reply = object(stderr.trim()).or_else(|| stderr.lines().rev().map(str::trim).filter(|l| !l.is_empty()).find_map(object))?;
    let error = reply.get("error")?;
    let message = error.get("message")?.as_str()?;
    Some(ConnectError(match error.get("hint").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(hint) => format!("{message}\n\n{hint}"),
        None => message.to_owned(),
    }))
}

/// How long a core gets to answer the hello. A core that is not running yet is
/// started by `connect` and waits up to 15 s for it, so this is longer; one
/// that never answers must not hold startup forever.
const HELLO_WAIT: Duration = Duration::from_secs(20);

impl Core {
    /// Connects to the user's core (starting it if needed) and switches to framed mode.
    pub fn connect() -> Result<Arc<Core>> {
        Self::connect_within(HELLO_WAIT)
    }

    fn connect_within(hello_wait: Duration) -> Result<Arc<Core>> {
        let mut child = crate::spawn::command(crate::core_bin::path())
            .arg("connect")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("cannot run `h0x-core connect`: is h0x-core installed?")?;
        let mut stderr = child.stderr.take().unwrap();
        let (error_tx, errors) = mpsc::channel();
        std::thread::Builder::new().name("core-stderr".into()).spawn(move || {
            let mut captured = Vec::new();
            let mut buffer = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                let _ = std::io::stderr().write_all(&buffer[..n]);
                captured.extend_from_slice(&buffer[..n.min(65536 - captured.len())]);
            }
            let _ = error_tx.send(String::from_utf8_lossy(&captured).into_owned());
        })?;
        let mut stdin = child.stdin.take().unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        // On a thread, so a core that never answers can be given up on.
        let (hello_tx, hello_rx) = mpsc::channel();
        std::thread::Builder::new().name("core-hello".into()).spawn(move || {
            let hello = (|| -> Result<_> {
                stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")?;
                let mut line = String::new();
                reader.read_line(&mut line)?;
                let hello: Value = serde_json::from_str(&line).context("bad hello reply from core")?;
                Ok((stdin, reader, hello))
            })();
            let _ = hello_tx.send(hello);
        })?;
        let hello = hello_rx.recv_timeout(hello_wait).unwrap_or_else(|_| Err(ConnectError(format!("h0x-core did not answer within {} seconds", hello_wait.as_secs_f32())).into()));
        let (mut stdin, mut reader, hello) = match hello {
            Ok(hello) => hello,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(error) = connect_error(&errors.recv_timeout(Duration::from_secs(1)).unwrap_or_default()) {
                    return Err(error.into());
                }
                return Err(error);
            }
        };
        if let Some(err) = hello.get("error") {
            bail!("core refused hello: {err}");
        }

        let (writer, frames) = mpsc::channel::<Vec<u8>>();
        std::thread::Builder::new().name("core-writer".into()).spawn(move || {
            while let Ok(frame) = frames.recv() {
                if stdin.write_all(&frame).is_err() {
                    break;
                }
            }
        })?;

        let routes = Arc::new(Mutex::new(Routes::default()));
        let (lost_tx, lost) = async_channel::bounded::<()>(1);
        let closer = writer.clone();
        let core = Arc::new(Core {
            hello: hello.get("result").cloned().unwrap_or(Value::Null),
            writer,
            routes: routes.clone(),
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
            lost,
        });
        std::thread::Builder::new().name("core-reader".into()).spawn(move || {
            let _lost_tx = lost_tx;
            while let Some((channel, kind, payload)) = read_frame(&mut reader) {
                let mut r = routes.lock().unwrap();
                if channel == 0 {
                    let Ok(msg) = serde_json::from_slice::<Value>(&payload) else { continue };
                    let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                    if let Some(tx) = r.replies.remove(&id) {
                        let _ = tx.send(match msg.get("error") {
                            Some(e) => Err(e.clone()),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        });
                    }
                    continue;
                }
                let item = match kind {
                    DATA => Stream::Data(payload),
                    CLOSE => Stream::Closed(serde_json::from_slice(&payload).unwrap_or(Value::Null)),
                    _ => continue,
                };
                if r.deliver(channel, item) {
                    let _ = closer.send(encode(channel, CLOSE, &[]));
                }
            }
            // The core went away: tell every pane, and fail calls still waiting.
            let mut r = routes.lock().unwrap();
            r.closed = true;
            r.automatic_input.clear();
            for (_, tx) in r.streams.drain() {
                let _ = tx.try_send(Stream::Lost);
            }
            for (_, tx) in r.replies.drain() {
                let _ = tx.send(Err(json!({"message": "lost the core"})));
            }
        })?;
        Ok(core)
    }

    /// Resolves once the connection to the core is gone.
    pub fn is_lost(&self) -> bool {
        self.routes.lock().unwrap().closed
    }

    pub async fn closed(&self) {
        let _ = self.lost.recv().await;
    }

    pub fn send(&self, channel: u32, kind: u8, payload: &[u8]) {
        let _ = self.writer.send(encode(channel, kind, payload));
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_timeout(method, params, Duration::from_secs(10))
    }

    pub fn call_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed { bail!("{method}: lost the core"); }
            routes.replies.insert(id, tx);
        }
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(0, DATA, req.to_string().as_bytes());
        match rx.recv_timeout(timeout) {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(anyhow::Error::new(RpcError(e)).context(method.to_owned())),
            Err(_) => {
                self.routes.lock().unwrap().replies.remove(&id);
                Err(anyhow!("{method}: no reply from core"))
            },
        }
    }

    /// Whether the core answers within `timeout`. A closed link is no silence: the app reconnects.
    pub fn answers(&self, timeout: Duration) -> bool {
        match self.call_timeout("server.status", json!({}), timeout) {
            Ok(status) => {
                let number = |v: &Value| v["pid"].as_u64().and_then(|pid| pid.try_into().ok());
                let mut routes = self.routes.lock().unwrap();
                routes.pid = number(&status);
                routes.holders = status["holders"].as_array().into_iter().flatten().filter_map(number).collect();
                true
            }
            Err(e) => e.downcast_ref::<RpcError>().is_some() || self.routes.lock().unwrap().closed,
        }
    }

    /// The core's process and its holders', once it has answered.
    pub fn pids(&self) -> (Option<u32>, Vec<u32>) {
        let routes = self.routes.lock().unwrap();
        (routes.pid, routes.holders.clone())
    }

    /// Ends the core process, for one that hangs: its holder keeps the programs, and the reconnect starts a new core.
    pub fn end(&self) -> std::result::Result<(), String> {
        let pid = {
            let routes = self.routes.lock().unwrap();
            // Open link: the process is still the core, not another one with its number.
            if routes.closed {
                return Err("h0x-core is not connected; Hyper-0x ADE connects again by itself".into());
            }
            routes.pid
        };
        let pid = pid.ok_or("Couldn't restart h0x-core: it has not answered yet, so its process is not known")?.to_string();
        let mut kill = crate::spawn::command(crate::update::system(if cfg!(windows) { "taskkill" } else { "kill" }));
        kill.args(if cfg!(windows) { ["/F", "/PID"].as_slice() } else { ["-9"].as_slice() }).arg(&pid);
        match crate::spawn::output_within(&mut kill, Duration::from_secs(5), 4096) {
            Ok(Some(out)) if out.status.success() => Ok(()),
            Ok(Some(out)) => Err(format!("Couldn't restart h0x-core: {}", String::from_utf8_lossy(&out.stderr).trim())),
            Ok(None) => Err("Couldn't restart h0x-core: it did not end".into()),
            Err(e) => Err(format!("Couldn't restart h0x-core: {e}")),
        }
    }

    /// Starts a program in a new core terminal and returns its address (`tN`). `claude`: the program asked for is
    /// Claude, which `argv` may hide in a shell.
    /// Starts a terminal, here or on another machine (`on`: its name in `h0x-core machine ls`).
    pub fn run(
        &self,
        argv: Vec<String>,
        cwd: Option<String>,
        labels: Value,
        on: Option<&str>,
        size: Option<(u16, u16)>,
        display: Value,
        token_saver: Option<&str>,
        claude: bool,
    ) -> Result<String> {
        self.run_with(json!({}), argv, cwd, labels, on, size, display, token_saver, claude)
    }

    /// `run` with more `terminal.run` parameters (`parent`, `name`).
    #[allow(clippy::too_many_arguments)]
    pub fn run_with(
        &self,
        more: Value,
        argv: Vec<String>,
        cwd: Option<String>,
        labels: Value,
        on: Option<&str>,
        size: Option<(u16, u16)>,
        display: Value,
        token_saver: Option<&str>,
        claude: bool,
    ) -> Result<String> {
        let mut env = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "h0x"});
        // The core's `claude` shim reads it to choose its HyperOx settings.
        if let Some(v) = token_saver {
            env["H0X_TOKEN_SAVER"] = v.into();
        }
        // Pavii Memory: this computer only, its files are here.
        if claude && on.is_none() && crate::settings::get().pavii_memory {
            for (key, value) in crate::memory::terminal_env(&crate::mods::app_dir()).into_iter().flatten() {
                env[key] = value.into();
            }
        }
        // No pane for new sessions: the core then tells an agent nothing about them.
        if !crate::settings::get().sessions_beside {
            env["H0X_SESSIONS_HINT"] = "0".into();
        }
        let mut params = json!({"argv": argv, "cwd": cwd, "env": env, "labels": labels, "on": on, "keep": true, "display": display});
        for (key, value) in more.as_object().into_iter().flatten() {
            params[key.as_str()] = value.clone();
        }
        // Released cores ignore unknown parameters, including when forwarding to another machine.
        if let Some((cols, rows)) = size {
            params["size"] = json!({"cols": cols, "rows": rows});
        }
        let r = self.call("terminal.run", params)?;
        r.get("address")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("terminal.run returned no address: {r}"))
    }

    /// One subscription includes local and forwarded remote events.
    /// The event stream, and its snapshot (`seq`, `terminals`) to apply it to.
    pub fn subscribe(&self) -> Result<(u32, async_channel::Receiver<Stream>, Value)> {
        let _opening = Opening::new(&self.routes);
        let result = self.call("events.subscribe", json!({}))?;
        let channel = result["channel"].as_u64().ok_or_else(|| anyhow!("subscription returned no channel"))? as u32;
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        r.unfinished.insert(channel, 0);
        r.open(channel, tx);
        drop(r);
        self.credit(channel, 1024 * 1024);
        Ok((channel, rx, result))
    }

    pub fn attach(&self, terminal: &str, cols: u16, rows: u16, display: Value) -> Result<Attached> {
        let _opening = Opening::new(&self.routes);
        let result = self.call(
            "terminal.attach",
            json!({"terminal": terminal, "cols": cols, "rows": rows, "history": 2000, "display": display}),
        )?;
        let channel = result["channel"].as_u64().ok_or_else(|| anyhow!("attach returned no channel"))? as u32;
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        if self.hello["features"].as_array().is_some_and(|features| features.iter().any(|f| f == "automatic_input")) && result["automatic_input"] == true {
            r.automatic_input.insert(channel);
        }
        r.open(channel, tx);
        Ok(Attached { channel, stream: rx, terminal: result["terminal"].clone() })
    }

    pub fn input(&self, channel: u32, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.send(channel, DATA, bytes);
        }
    }

    /// Terminal-engine replies are not typing. Older paths require legacy DATA.
    pub fn automatic_input(&self, channel: u32, bytes: &[u8]) {
        if !bytes.is_empty() {
            let kind = if self.routes.lock().unwrap().automatic_input.contains(&channel) { AUTOMATIC_INPUT } else { DATA };
            self.send(channel, kind, bytes);
        }
    }

    pub fn credit(&self, channel: u32, n: usize) {
        self.send(channel, CREDIT, &(n as u32).to_le_bytes());
    }

    pub fn resize(&self, channel: u32, cols: u16, rows: u16) {
        let mut p = cols.to_le_bytes().to_vec();
        p.extend(rows.to_le_bytes());
        self.send(channel, RESIZE, &p);
    }

    /// This viewer's display facts changed (colors, cell size): the core
    /// answers the program's queries with them.
    pub fn facts(&self, channel: u32, display: &Value) {
        self.send(channel, FACTS, display.to_string().as_bytes());
    }

    pub fn focus(&self, channel: u32, focused: bool) {
        self.send(channel, FOCUS, &[focused as u8]);
    }

    pub fn detach(&self, channel: u32) {
        self.routes.lock().unwrap().forget(channel);
        self.send(channel, CLOSE, &[]);
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// A core that is never there, for tests that open the window: every call
/// fails at once, and it never reports the loss (so nothing reconnects).
#[cfg(test)]
pub fn offline() -> Arc<Core> {
    let (writer, frames) = mpsc::channel();
    std::mem::forget(frames);
    let (lost_tx, lost) = async_channel::bounded(1);
    std::mem::forget(lost_tx);
    let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    Arc::new(Core {
        hello: Value::Null,
        writer,
        routes: Arc::new(Mutex::new(Routes { closed: true, ..Default::default() })),
        next_id: AtomicU64::new(1),
        child: Mutex::new(child),
        lost,
    })
}

/// A core for tests that answers each call with what `answer` gives for its method
/// and parameters, at once; `None`: it never answers.
#[cfg(test)]
pub fn answering(answer: impl Fn(&str, &Value) -> Option<Result<Value, Value>> + Send + 'static) -> Arc<Core> {
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let mut core = Arc::into_inner(offline()).unwrap();
    core.writer = writer;
    core.routes = Arc::default();
    let routes = core.routes.clone();
    std::thread::spawn(move || {
        for frame in frames {
            // Only calls have an id: terminal input and credits don't.
            let Ok(request) = serde_json::from_slice::<Value>(&frame[HEADER..]) else { continue };
            let (Some(id), Some(method)) = (request["id"].as_u64(), request["method"].as_str()) else { continue };
            let Some(reply) = answer(method, &request["params"]) else { continue };
            if let Some(waiting) = routes.lock().unwrap().replies.remove(&id) {
                let _ = waiting.send(reply);
            }
        }
    });
    Arc::new(core)
}

/// A core for tests that keeps what channel 1 is sent: `typed` or `automatic` input, `other` for the rest, with its text.
#[cfg(test)]
pub fn recording() -> (Arc<Core>, impl Fn() -> Vec<(&'static str, String)>) {
    let (writer, frames) = mpsc::channel::<Vec<u8>>();
    let mut core = Arc::into_inner(offline()).unwrap();
    core.writer = writer;
    core.routes = Arc::default();
    core.routes.lock().unwrap().automatic_input.insert(1);
    let sent = move || {
        frames.try_iter().filter(|f| f[..4] == 1u32.to_le_bytes()).map(|f| {
            let kind = match f[4] { DATA => "typed", AUTOMATIC_INPUT => "automatic", _ => "other" };
            (kind, String::from_utf8_lossy(&f[HEADER..]).into_owned())
        }).collect()
    };
    (Arc::new(core), sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_errors_keep_the_cores_message_and_recovery_hint() {
        let stderr = json!({"error": {
            "kind": "unavailable", "message": "the core pipe cannot be accessed",
            "hint": "stop it with h0x-core server stop in an elevated terminal"
        }}).to_string();
        assert_eq!(connect_error(&stderr).unwrap().to_string(), "the core pipe cannot be accessed\n\nstop it with h0x-core server stop in an elevated terminal");
        assert!(connect_error("not JSON").is_none());
    }

    #[test]
    fn startup_errors_without_a_hint_or_message_or_with_noise_around_them() {
        let no_hint = json!({"error": {"message": "boom"}}).to_string();
        assert_eq!(connect_error(&no_hint).unwrap().to_string(), "boom");
        let empty_hint = json!({"error": {"message": "boom", "hint": ""}}).to_string();
        assert_eq!(connect_error(&empty_hint).unwrap().to_string(), "boom");
        assert_eq!(connect_error(&format!("  {no_hint}\n")).unwrap().to_string(), "boom");
        assert!(connect_error("").is_none());
        assert!(connect_error(&json!({"error": {"hint": "only a hint"}}).to_string()).is_none());
        assert!(connect_error(&json!({"result": {}}).to_string()).is_none());
        assert!(connect_error(&json!({"error": {"message": 7}}).to_string()).is_none());
    }

    #[test]
    fn startup_error_json_counts_only_as_one_top_level_error_object() {
        let text = |stderr: &str| connect_error(stderr).map(|e| e.to_string());
        assert_eq!(text(r#"{"result":{"error":{"message":"nested"}}}"#), None);
        assert_eq!(text(r#"{"error":"boom"}"#), None);
        assert_eq!(text(r#"[{"error":{"message":"in an array"}}]"#), None);
        assert_eq!(text(r#""{\"error\":{\"message\":\"a string\"}}""#), None);
        assert_eq!(text("null"), None);
        assert_eq!(text("18446744073709551616"), None);
        // Duplicate keys: the last one wins, as serde_json reads them.
        assert_eq!(text(r#"{"error":{"message":"first","message":"second"}}"#).as_deref(), Some("second"));
        assert_eq!(text(r#"{"error":{"message":"a"},"error":{"message":"b","hint":"h"}}"#).as_deref(), Some("b\n\nh"));
        // Fields the app doesn't read can hold anything, even a number past u64.
        assert_eq!(text(r#"{"error":{"message":"m","code":184467440737095516160000,"data":[[[{}]]]}}"#).as_deref(), Some("m"));
        assert_eq!(text(r#"{"error":{"message":"m","hint":{"text":"h"}}}"#).as_deref(), Some("m"));
        // A message that is JSON itself is shown as it is, not read again.
        assert_eq!(text(r#"{"error":{"message":"{\"error\":{\"message\":\"inner\"}}"}}"#).as_deref(), Some(r#"{"error":{"message":"inner"}}"#));
        // Windows line ends after the JSON are trimmed; inside the hint they stay.
        assert_eq!(text("{\"error\":{\"message\":\"m\",\"hint\":\"a\\r\\nb\"}}\r\n").as_deref(), Some("m\n\na\r\nb"));
        // Several JSON lines are not one document: the last JSON object line wins
        // (spec change: this used to be "none wins"), so a log line before it is fine.
        let two = format!("{}\n{}", json!({"error": {"message": "first"}}), json!({"error": {"message": "second"}}));
        assert_eq!(text(&two).as_deref(), Some("second"));
        let logged = format!("starting the core\n{}\n\n", json!({"error": {"message": "boom", "hint": "retry"}}));
        assert_eq!(text(&logged).as_deref(), Some("boom\n\nretry"));
        assert_eq!(text("starting the core\nnot an error either\n"), None);
    }

    // Fakes the core with shell scripts. BIN is process-wide: runs in a child process.
    #[cfg(unix)]
    #[test]
    fn startup_errors_on_stderr_reach_the_setup_screen_and_retry_reconnects() {
        const CHILD: &str = "H0X_TEST_CORE_STDERR";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "core_link::tests::startup_errors_on_stderr_reach_the_setup_screen_and_retry_reconnects", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            // The fake cores' stderr is echoed (64 KiB lines): show only its end.
            let stderr = String::from_utf8_lossy(&output.stderr);
            let tail: String = stderr.chars().skip(stderr.chars().count().saturating_sub(4000)).collect();
            assert!(output.status.success(), "{}\n{tail}", String::from_utf8_lossy(&output.stdout));
            return;
        }
        use crate::setup::Need;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        let root = std::env::temp_dir().join(format!("h0x-core-stderr-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // A fake core that writes `stderr` to its stderr, then runs `body`.
        let fake = |name: &str, stderr: &[u8], body: &str| {
            let bin = root.join(name);
            std::fs::write(root.join(format!("{name}.err")), stderr).unwrap();
            std::fs::write(&bin, format!("#!/bin/sh\ncat \"$0.err\" >&2\n{body}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        // Some(text): the retry screen with that text; None: the install screen.
        let screen = |bin: &Path| -> Option<String> {
            crate::core_bin::use_core(bin.to_path_buf());
            let started = std::time::Instant::now();
            let error = match Core::connect() {
                Ok(_) => panic!("{} connected", bin.display()),
                Err(e) => e,
            };
            assert!(started.elapsed() < Duration::from_secs(10), "{} took {:?}", bin.display(), started.elapsed());
            match Need::connection(error) {
                Need::Connect(text) => Some(text),
                Need::Install => None,
                Need::Fix(_) => panic!("a connection error is never a version mismatch"),
            }
        };
        let error = json!({"error": {"kind": "unavailable", "message": "the core pipe cannot be accessed", "hint": "run it unelevated"}}).to_string();
        let shown = Some("the core pipe cannot be accessed\n\nrun it unelevated");
        assert_eq!(screen(&fake("crlf", format!("{error}\r\n").as_bytes(), "exit 1")).as_deref(), shown);

        // One long line of exactly 64 KiB is kept whole; one byte more is cut and is no longer JSON.
        let frame = r#"{"error":{"message":""}}"#.len();
        let at_cap = format!(r#"{{"error":{{"message":"{}"}}}}"#, "x".repeat(65536 - frame));
        assert_eq!(at_cap.len(), 65536);
        assert_eq!(screen(&fake("at-cap", at_cap.as_bytes(), "exit 1")).map(|t| t.len()), Some(65536 - frame));
        let over = format!(r#"{{"error":{{"message":"{}"}}}}"#, "x".repeat(65537 - frame));
        assert_eq!(screen(&fake("over-cap", over.as_bytes(), "exit 1")), None);

        // Invalid UTF-8 in the message becomes U+FFFD; the error still shows.
        let mut invalid = br#"{"error":{"message":"bad "#.to_vec();
        invalid.push(0xff);
        invalid.extend_from_slice(br#" byte"}}"#);
        assert_eq!(screen(&fake("invalid-utf8", &invalid, "exit 1")).as_deref(), Some("bad \u{fffd} byte"));

        // Stderr closed before the hello fails: nothing to show, so install.
        assert_eq!(screen(&fake("closed", b"", "exec 2>&-\nread hello\necho not-json")), None);

        // A core that answers garbage and would never exit is killed, and its error still shows.
        let pid = root.join("hung.pid");
        let hung = fake("hung", error.as_bytes(), &format!("echo $$ > '{}'\nread hello\necho not-json\nexec sleep 20", pid.display()));
        assert_eq!(screen(&hung).as_deref(), shown);
        let pid = std::fs::read_to_string(&pid).unwrap();
        let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success();
        assert!(!alive, "the hung core {} still runs", pid.trim());

        // A refused hello, a missing core and a bare name not on PATH: install.
        assert_eq!(screen(&fake("refuses", error.as_bytes(), "read hello\necho '{\"error\":{\"message\":\"no\"}}'")), None);
        assert_eq!(screen(&root.join("missing")), None);
        assert_eq!(screen(Path::new("no-such-h0x-core")), None);

        // Retry, once the person has fixed the core, reconnects to the same one.
        let fixed = root.join("retry.fixed");
        let retry = fake("retry", error.as_bytes(), &format!("[ -f '{}' ] || exit 1\nread hello\necho '{{\"result\":{{\"retried\":true}}}}'", fixed.display()));
        assert_eq!(screen(&retry).as_deref(), shown);
        std::fs::write(&fixed, "").unwrap();
        let core = Core::connect().unwrap_or_else(|e| panic!("retry: {e:#}"));
        assert_eq!(crate::core_bin::path(), retry);
        assert_eq!(core.hello["retried"], true);
        drop(core);
        std::fs::remove_dir_all(root).unwrap();
    }

    // A core that reads the hello and never answers is given up on, and killed.
    #[cfg(unix)]
    #[test]
    fn a_core_that_never_answers_the_hello_is_given_up_on_and_killed() {
        const CHILD: &str = "H0X_TEST_CORE_SILENT";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "core_link::tests::a_core_that_never_answers_the_hello_is_given_up_on_and_killed", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("h0x-core-silent-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let pid = root.join("silent.pid");
        let bin = root.join("silent");
        std::fs::write(&bin, format!("#!/bin/sh\necho $$ > '{}'\nread hello\nexec sleep 30\n", pid.display())).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        crate::core_bin::use_core(bin);
        let started = std::time::Instant::now();
        // macOS checks a new executable on its first run, which can take about a second:
        // the wait must outlast that, or the core is killed before it writes its pid.
        let error = match Core::connect_within(Duration::from_secs(5)) {
            Ok(_) => panic!("a silent core connected"),
            Err(e) => e,
        };
        assert!(started.elapsed() < Duration::from_secs(10), "took {:?}", started.elapsed());
        assert!(error.to_string().contains("did not answer"), "{error:#}");
        // It is reachable but not answering: the retry screen, not the install one.
        assert!(matches!(crate::setup::Need::connection(error), crate::setup::Need::Connect(_)));
        let pid = std::fs::read_to_string(&pid).unwrap();
        let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success();
        assert!(!alive, "the silent core {} still runs", pid.trim());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_event_stream_keeps_the_terminals_as_the_core_has_them() {
        let event = |seq: u64, kind: &str, t: &str, data: Value| {
            format!("{}\n", json!({"method": "event", "params": {"seq": seq, "type": kind, "terminal": t, "data": data}}))
        };
        let rec = |a: &str| json!({"address": a, "state": "live", "title": "", "labels": {}, "status": null});
        let mut lines = EventLines::new(&json!({"seq": 5, "terminals": [rec("t1")]}));
        let addresses = |l: &EventLines| l.live()["terminals"].as_array().unwrap().iter().map(|t| t["address"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(addresses(&lines), ["t1"]);
        assert!(!lines.push(event(5, "title", "t1", json!({"title": "old"})).as_bytes()).terminals, "not newer than the snapshot");
        let got = lines.push(format!("{}{}", event(6, "created", "t2", rec("t2")), event(7, "title", "t1", json!({"title": "hi"}))).as_bytes());
        assert!(got.terminals && !got.docs);
        assert_eq!(addresses(&lines), ["t1", "t2"]);
        assert_eq!(lines.live()["terminals"][0]["title"], "hi");
        lines.push(event(8, "status", "t2", json!({"status": {"state": "working"}, "records": {}, "reported": true})).as_bytes());
        lines.push(event(9, "foreground", "t2", json!({"pid": 7, "name": "vim", "argv": ["vim"], "cwd": "/src"})).as_bytes());
        assert_eq!(lines.live()["terminals"][1]["status"]["state"], "working");
        assert_eq!(lines.live()["terminals"][1]["foreground"]["cwd"], "/src");
        lines.push(event(10, "finished", "t1", json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 1})).as_bytes());
        assert_eq!(addresses(&lines), ["t2"], "finished: no longer live");
        lines.push(event(11, "removed", "t2", json!({})).as_bytes());
        assert!(addresses(&lines).is_empty());
        let missed = format!("{}\n", json!({"method": "missed", "params": {"seq": 20, "terminals": [rec("t9")]}}));
        let got = lines.push(missed.as_bytes());
        assert!(got.terminals && got.docs, "missed: everything again");
        assert_eq!(addresses(&lines), ["t9"]);
        assert!(lines.push(format!("{}\n", json!({"method": "event", "params": {"seq": 21, "type": "doc"}})).as_bytes()).docs);
    }

    #[test]
    fn a_report_event_sets_the_last_report_at_once_and_nothing_else() {
        let event = |seq: u64, t: Value, data: Value| {
            format!("{}\n", json!({"method": "event", "params": {"seq": seq, "type": "report", "terminal": t, "data": data}}))
        };
        let rec = |a: &str| json!({"address": a, "state": "live", "name": "docs", "title": "x", "labels": {"h0x.space": "sp1"}, "status": {"state": "idle"}, "turn": 2, "parent": "t9", "last_report": {"turn": 0, "text": "old"}});
        let report = json!({"turn": 1, "text": "done \u{2713}\nnext"});
        let good = json!({"last_report": report});
        // Before the first listing there is nothing to change; the listing after it has all.
        let mut early = EventLines::default();
        assert!(!early.push(event(1, json!("t1"), good.clone()).as_bytes()).terminals);
        assert_eq!(early.live(), json!({"terminals": []}));

        let before = json!({"terminals": [rec("t1"), rec("m/t1")]});
        for (at, address) in ["t1", "m/t1"].into_iter().enumerate() {
            let mut lines = EventLines::new(&json!({"seq": 5, "terminals": before["terminals"]}));
            for (what, line) in [
                ("not newer than the listing", event(5, json!(address), good.clone())),
                ("an unknown terminal", event(6, json!("t7"), good.clone())),
                ("the same number on an unknown machine", event(7, json!("n/t1"), good.clone())),
                ("no terminal", event(8, Value::Null, good.clone())),
                ("no address", event(9, json!(1), good.clone())),
                ("not JSON", "{\"method\":\"event\",\"params\":{\"type\":\"report\"\n".to_owned()),
            ] {
                assert!(!lines.push(line.as_bytes()).terminals, "{what}");
                assert_eq!(lines.live(), before, "{what}");
            }
            let mut want = before.clone();
            want["terminals"][at]["last_report"] = report.clone();
            let got = lines.push(event(10, json!(address), good.clone()).as_bytes());
            assert!(got.terminals && !got.docs, "{address}");
            assert_eq!(lines.live(), want, "{address}: every other field and terminal as it was");
            // Data that isn't what the core sends names no finished turn, and harms nothing else.
            for (seq, data) in [json!({}), Value::Null, json!("done"), json!([]), json!({"last_report": 1})].into_iter().enumerate() {
                lines.push(event(11 + seq as u64, json!(address), data.clone()).as_bytes());
                let mut live = lines.live();
                assert!(live["terminals"][at]["last_report"]["turn"].is_null(), "{data}");
                live["terminals"][at]["last_report"] = report.clone();
                assert_eq!(live, want, "{data}");
            }
        }
    }

    #[test]
    fn a_status_event_sets_the_time_only_when_the_word_changes() {
        let is = |word: &str, kind: &str| json!({"state": word, "kind": kind});
        for (what, before, ms, data, changes) in [
            ("the first word ever", Value::Null, Value::Null, json!({"status": is("working", "")}), true),
            ("another word", is("working", ""), json!(5), json!({"status": is("blocked", "permission")}), true),
            ("the same word", is("blocked", "question"), json!(5), json!({"status": is("blocked", "question")}), false),
            ("the same word for another reason", is("blocked", "permission"), json!(5), json!({"status": is("blocked", "question")}), false),
            ("the same word, whose time is not known", is("blocked", ""), Value::Null, json!({"status": is("blocked", "")}), false),
            ("no word any more", is("blocked", ""), json!(5), json!({"status": null}), true),
            ("still no word", Value::Null, Value::Null, json!({"status": null}), false),
            ("data without a status, never a word", Value::Null, Value::Null, json!({}), false),
        ] {
            for (at, address) in ["t1", "m/t1"].into_iter().enumerate() {
                let rec = |a: &str| json!({"address": a, "state": "live", "status": before, "status_ms": ms});
                let mut lines = EventLines::new(&json!({"seq": 1, "terminals": [rec("t1"), rec("m/t1")]}));
                let event = json!({"method": "event", "params": {"seq": 2, "type": "status", "terminal": address, "data": data}});
                let start = crate::model::now_ms();
                assert!(lines.push(format!("{event}\n").as_bytes()).terminals, "{what}");
                let live = lines.live();
                let (got, other) = (&live["terminals"][at], &live["terminals"][1 - at]);
                assert_eq!(got["status"], data["status"], "{what}");
                if changes {
                    let set = got["status_ms"].as_u64().unwrap_or_else(|| panic!("{what}: {got}"));
                    assert!((start..=crate::model::now_ms()).contains(&set), "{what}: {set}");
                } else {
                    assert_eq!(got["status_ms"], ms, "{what}");
                }
                assert_eq!((&other["status"], &other["status_ms"]), (&before, &ms), "{what}: the same number on another machine");
            }
        }
    }

    #[test]
    fn a_terminal_put_to_sleep_stays_listed_without_its_program_until_it_wakes() {
        let event = |seq: u64, t: &str, data: Value| format!("{}\n", json!({"method": "event", "params": {"seq": seq, "type": "asleep", "terminal": t, "data": data}}));
        let rec = |a: &str| json!({"address": a, "state": "live", "pid": 7, "foreground": {"argv": ["vim"], "cwd": "/src"}, "labels": {"h0x.session": "claude:a1"}});
        let mut lines = EventLines::new(&json!({"seq": 1, "terminals": [rec("t1"), rec("t2")]}));
        assert!(!lines.push(event(2, "t9", json!({"asleep": true})).as_bytes()).terminals, "an unknown terminal");
        assert!(lines.push(event(3, "t1", json!({"asleep": true})).as_bytes()).terminals);
        let live = lines.live();
        assert_eq!(live["terminals"][0], json!({"address": "t1", "state": "live", "pid": null, "labels": {"h0x.session": "claude:a1"}, "asleep": true}));
        assert_eq!(live["terminals"][1], rec("t2"));
        lines.push(event(4, "t1", json!({"asleep": false})).as_bytes());
        assert_eq!(lines.live()["terminals"][0]["asleep"], false);
        // Waking one that runs takes nothing from it, nor does data without an answer.
        for (seq, data) in [(5, json!({"asleep": false})), (6, json!({})), (7, Value::Null)] {
            lines.push(event(seq, "t2", data).as_bytes());
            assert_eq!((&lines.live()["terminals"][1]["pid"], &lines.live()["terminals"][1]["foreground"]["argv"]), (&json!(7), &json!(["vim"])));
        }
    }

    #[test]
    fn a_seen_write_stays_known_under_a_later_lower_one() {
        let labels = |seq: u64, seen: &str| {
            format!("{}\n", json!({"method": "event", "params": {"seq": seq, "type": "labels", "terminal": "t1", "data": {"labels": {"h0x.seen": seen}}}}))
        };
        let mut lines = EventLines::new(&json!({"seq": 1, "terminals": [{"address": "t1", "state": "live", "labels": {}}]}));
        assert_eq!(lines.take_seen(), (HashMap::new(), true), "a snapshot: can't tell");
        // Ours (5), then another client's mark unread (4), in one drain.
        lines.push(format!("{}{}", labels(2, "5"), labels(3, "4")).as_bytes());
        assert_eq!(lines.live()["terminals"][0]["labels"]["h0x.seen"], "4");
        assert_eq!(lines.take_seen(), (HashMap::from([("t1".to_owned(), 5)]), false));
        assert_eq!(lines.take_seen(), (HashMap::new(), false));
        lines.push(format!("{}\n", json!({"method": "missed", "params": {"seq": 9, "terminals": []}})).as_bytes());
        assert!(lines.take_seen().1, "missed: can't tell");
    }

    #[test]
    fn parent_addresses_match_the_viewing_cores_terminal_addresses() {
        let lines = EventLines::new(&json!({"terminals": [
            {"address": "beta/t2", "state": "live", "parent": "host-local/t1"},
            {"address": "beta/t3", "state": "live", "parent": "host-alpha/t4"},
            {"address": "beta/t6", "state": "live", "parent": "t7"},
            {"address": "t10", "state": "live", "parent": "alpha-id/t4"},
            {"address": "t11", "state": "live", "parent": "local-id/t1"},
            {"address": "t12", "state": "live", "parent": "alpha/t4"},
            {"address": "t13", "state": "live", "parent": "unknown/t1"},
            {"address": "t14", "state": "live", "parent": null},
            {"address": "t15", "state": "live", "parent": "shared-host/t4"},
            {"address": "t16", "state": "live", "parent": "beta/t4"}
        ]}));
        let hello = json!({"core": {"id": "local-id", "name": "host-local"}});
        let machines = json!({"machines": [
            {"name": "alpha", "id": "alpha-id", "host": "host-alpha"},
            {"name": "beta", "id": "beta-id", "host": "host-beta"},
            {"name": "gamma", "id": "gamma-id", "host": "shared-host"},
            {"name": "delta", "id": "delta-id", "host": "shared-host"},
            {"name": "epsilon", "id": "epsilon-id", "host": "beta"}
        ]});
        let parents = |machines: &Value| lines.live_for(&hello, machines)["terminals"].as_array().unwrap()
            .iter().map(|t| t["parent"].clone()).collect::<Vec<_>>();
        assert_eq!(parents(&machines), vec![
            json!("t1"), json!("alpha/t4"), json!("t7"), json!("alpha/t4"),
            json!("t1"), json!("alpha/t4"), json!("unknown/t1"), Value::Null,
            json!("shared-host/t4"), json!("beta/t4"),
        ]);
    }

    #[test]
    fn parent_addresses_stay_as_they_are_without_core_or_machine_facts() {
        let lines = EventLines::new(&json!({"terminals": [
            {"address": "t1", "state": "live", "parent": "host-a/t2"},
            {"address": "t3", "state": "live", "parent": "t4"},
            {"address": "t5", "state": "live", "parent": "/t6"},
            {"address": "t7", "state": "live", "parent": "host-b/t8/x"},
            {"address": "t9", "state": "live", "parent": 12}
        ]}));
        let parents = |hello: &Value, machines: &Value| lines.live_for(hello, machines)["terminals"].as_array().unwrap()
            .iter().map(|t| t["parent"].clone()).collect::<Vec<_>>();
        let unchanged = vec![json!("host-a/t2"), json!("t4"), json!("/t6"), json!("host-b/t8/x"), json!(12)];
        // A core that said nothing about itself and an empty machine list.
        assert_eq!(parents(&Value::Null, &Value::Null), unchanged);
        assert_eq!(parents(&json!({}), &json!({"machines": []})), unchanged);
        // A machine known by host but without a name gives no address to use.
        assert_eq!(parents(&Value::Null, &json!({"machines": [{"id": "a-id", "host": "host-a"}]})), unchanged);
        // Only the first `/` splits the machine from the id.
        let named = json!({"machines": [{"name": "beta", "id": "b-id", "host": "host-b"}]});
        assert_eq!(parents(&Value::Null, &named)[3], json!("beta/t8/x"));
        // The local core by name: the id after it is local.
        assert_eq!(parents(&json!({"core": {"name": "host-b"}}), &named)[3], json!("t8/x"));
        // No terminals at all.
        assert_eq!(EventLines::new(&json!({"terminals": []})).live_for(&Value::Null, &named), json!({"terminals": []}));
    }

    #[test]
    fn document_and_missed_events_survive_arbitrary_frame_boundaries() {
        for line in [b"{\"method\":\"event\",\"params\":{\"type\":\"doc\"}}\n".as_slice(), b"{\"method\":\"missed\",\"params\":{\"terminals\":[]}}\n".as_slice()] {
            for at in 1..line.len() {
                let mut lines = EventLines::default();
                assert!(!lines.push(&line[..at]).docs);
                assert!(lines.push(&line[at..]).docs);
                assert!(lines.pending.is_empty());
            }
            let mut lines = EventLines::default();
            let mut refresh = false;
            for chunk in line.chunks(3) { refresh |= lines.push(chunk).docs; }
            assert!(refresh);
        }
        let mut old = EventLines::default();
        old.push(b"{\"method\":\"mis");
        let mut replacement = EventLines::default();
        assert!(replacement.push(b"{\"method\":\"missed\"}\n").docs);
    }

    #[test]
    fn an_event_line_without_an_end_ends_the_subscription() {
        let core = answering(|_, _| Some(Ok(json!({"channel": 7}))));
        let (channel, events, _) = core.subscribe().unwrap();
        let mut lines = EventLines::default();
        let mut ended = false;
        for _ in 0..20 * 16 {
            ended |= core.routes.lock().unwrap().deliver(channel, Stream::Data(vec![b'x'; 64 << 10]));
        }
        let mut closed = false;
        while let Ok(item) = events.try_recv() {
            match item {
                Stream::Data(bytes) => { lines.push(&bytes); }
                _ => closed = true,
            }
        }
        assert!(ended && closed);
        assert!(lines.pending.len() <= MAX_LINE);
        let r = core.routes.lock().unwrap();
        assert!(r.streams.is_empty() && r.early.is_empty() && r.unfinished.is_empty());
    }

    #[test]
    fn output_for_detached_channels_is_not_kept_and_first_output_is() {
        let (writer, frames) = mpsc::channel::<Vec<u8>>();
        let mut core = Arc::into_inner(offline()).unwrap();
        core.writer = writer;
        core.routes = Arc::default();
        let routes = core.routes.clone();
        std::thread::spawn(move || {
            let mut channel = 0;
            for frame in frames {
                let Ok(request) = serde_json::from_slice::<Value>(&frame[HEADER..]) else { continue };
                let Some(id) = request["id"].as_u64() else { continue };
                channel += 1;
                let mut r = routes.lock().unwrap();
                r.deliver(channel, Stream::Data(b"first".to_vec()));
                let _ = r.replies.remove(&id).unwrap().send(Ok(json!({"channel": channel})));
            }
        });
        for _ in 0..1000 {
            let attached = core.attach("t1", 80, 24, json!({})).unwrap();
            assert!(matches!(attached.stream.try_recv(), Ok(Stream::Data(bytes)) if bytes == b"first"));
            core.detach(attached.channel);
            core.routes.lock().unwrap().deliver(attached.channel, Stream::Data(b"late".to_vec()));
        }
        let r = core.routes.lock().unwrap();
        assert!(r.early.is_empty() && r.streams.is_empty());
        assert_eq!((r.early_bytes, r.opening), (0, 0));
    }

    #[test]
    fn calls_after_disconnect_fail_without_waiting_for_a_reply() {
        let (writer, _frames) = mpsc::channel();
        let (_lost_tx, lost) = async_channel::bounded(1);
        let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let core = Core {
            hello: Value::Null,
            writer,
            routes: Arc::new(Mutex::new(Routes { closed: true, ..Default::default() })),
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
            lost,
        };
        let start = std::time::Instant::now();
        assert!(core.call("doc.get", json!({"name":"h0x-ade"})).unwrap_err().to_string().contains("lost the core"));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(core.routes.lock().unwrap().replies.is_empty());
    }

    #[test]
    fn run_sends_initial_size_and_display_together() {
        let (writer, frames) = mpsc::channel();
        let (_lost_tx, lost) = async_channel::bounded(1);
        let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let core = Core {
            hello: Value::Null, writer, routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1), child: Mutex::new(child), lost,
        };
        let routes = core.routes.clone();
        let display = json!({"fg": "#25272c", "bg": "#ffffff", "cursor": "#25272c", "cell": [9, 18]});
        let expected = display.clone();
        let peer = std::thread::spawn(move || {
            let frame = frames.recv().unwrap();
            let request: Value = serde_json::from_slice(&frame[HEADER..]).unwrap();
            assert_eq!(request["method"], "terminal.run");
            assert_eq!(request["params"]["size"], json!({"cols": 80, "rows": 24}));
            assert_eq!(request["params"]["display"], expected);
            routes.lock().unwrap().replies.remove(&request["id"].as_u64().unwrap()).unwrap()
                .send(Ok(json!({"address": "t1"}))).unwrap();
        });
        assert_eq!(core.run(vec![], None, json!({}), None, Some((80, 24)), display, None, false).unwrap(), "t1");
        peer.join().unwrap();
    }

    /// The `terminal.run` params that `core.run` sends for `argv` on `on` with `token_saver`.
    fn run_params(argv: &[&str], on: Option<&str>, token_saver: Option<&str>) -> Value {
        let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        let claude = crate::programs::starts_claude(&argv);
        sent_params(|core| core.run(argv, None, json!({}), on, None, json!({}), token_saver, claude))
    }

    /// The `terminal.run` params that `start` sends.
    fn sent_params(start: impl FnOnce(&Core) -> Result<String>) -> Value {
        let (writer, frames) = mpsc::channel();
        let (_lost_tx, lost) = async_channel::bounded(1);
        let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let core = Core {
            hello: Value::Null, writer, routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1), child: Mutex::new(child), lost,
        };
        let routes = core.routes.clone();
        let peer = std::thread::spawn(move || {
            let frame = frames.recv().unwrap();
            let request: Value = serde_json::from_slice(&frame[HEADER..]).unwrap();
            assert_eq!(request["method"], "terminal.run");
            routes.lock().unwrap().replies.remove(&request["id"].as_u64().unwrap()).unwrap()
                .send(Ok(json!({"address": "t1"}))).unwrap();
            request["params"].clone()
        });
        assert_eq!(start(&core).unwrap(), "t1");
        peer.join().unwrap()
    }

    #[test]
    fn run_without_a_token_saver_value_sends_exactly_the_terminal_env() {
        let base = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "h0x"});
        for (argv, on) in [(&["claude"][..], None), (&["codex"], None), (&[], None), (&["claude"], Some("box"))] {
            let params = run_params(argv, on, None);
            assert_eq!(params["env"], base, "{argv:?} {on:?}");
            assert!(params["env"].get("H0X_TOKEN_SAVER").is_none());
            // No settings of the app's in argv either.
            assert_eq!(params["argv"], json!(argv), "{argv:?}");
        }
    }

    #[test]
    fn run_with_a_token_saver_value_adds_only_that_key_here_and_on_another_machine() {
        for v in ["1", "0"] {
            for on in [None, Some("box"), Some(r"C:\Users\Jane Doe\box")] {
                let params = run_params(&["claude", "go"], on, Some(v));
                let env = params["env"].as_object().unwrap();
                let mut keys = env.keys().map(String::as_str).collect::<Vec<_>>();
                keys.sort_unstable();
                assert_eq!(keys, ["COLORTERM", "H0X_TOKEN_SAVER", "TERM", "TERM_PROGRAM"], "{v} {on:?}");
                assert_eq!(params["env"]["H0X_TOKEN_SAVER"], v, "a string, never a number or bool: {on:?}");
                assert_eq!(params["env"]["TERM"], "xterm-256color");
                assert_eq!(params["on"], json!(on), "the env goes with the launch to the other machine");
                // The core keeps this env as the terminal's restart_env: off stays `0` after an auto-resume.
                assert_eq!(params["keep"], true);
                assert_eq!(params["argv"], json!(["claude", "go"]), "argv untouched: no --settings of the app's");
            }
        }
    }

    #[test]
    fn run_tells_the_core_of_sessions_beside_only_when_that_is_off_here_and_on_another_machine() {
        let cases = [(None, None), (Some("box"), None), (None, Some("1")), (Some("box"), Some("0"))];
        let launch = |beside| {
            crate::settings::set(crate::settings::Settings { sessions_beside: beside, ..Default::default() });
            cases.map(|(on, saver)| run_params(&["claude"], on, saver))
        };
        let (off, on) = (launch(false), launch(true));
        for ((machine, saver), (off, on)) in cases.into_iter().zip(off.into_iter().zip(on)) {
            let mut want = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "h0x"});
            if let Some(v) = saver { want["H0X_TOKEN_SAVER"] = v.into(); }
            assert_eq!(on["env"], want, "{machine:?} {saver:?}");
            want["H0X_SESSIONS_HINT"] = "0".into();
            assert_eq!(off["env"], want, "{machine:?} {saver:?}");
            assert_eq!(off["on"], json!(machine));
        }
    }

    #[test]
    fn token_saver_toggled_between_two_launches_changes_only_that_launchs_env() {
        let first = run_params(&["claude"], None, Some("1"));
        let second = run_params(&["claude"], None, Some("0"));
        let third = run_params(&["claude"], None, None);
        assert_eq!((first["env"]["H0X_TOKEN_SAVER"].as_str(), second["env"]["H0X_TOKEN_SAVER"].as_str()), (Some("1"), Some("0")));
        assert!(third["env"].get("H0X_TOKEN_SAVER").is_none(), "no value left over from an earlier launch");
        assert_eq!(first["argv"], second["argv"]);
    }

    /// Runs again in a child process whose app home (`H0X_ADE_HOME`) has Pavii Memory set up.
    #[test]
    fn pavii_memory_variables_go_only_to_local_claude_launches_while_it_is_on() {
        const CHILD: &str = "H0X_TEST_PAVII_MEMORY_HOME";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-ade pavii_memory launch {}", std::process::id()));
            std::fs::create_dir_all(home.join("pavii-memory")).unwrap();
            std::fs::write(home.join("pavii-memory").join("ready"), crate::memory::setup::ready_hash()).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "core_link::tests::pavii_memory_variables_go_only_to_local_claude_launches_while_it_is_on", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        // With Token Saver on and off, on another machine, and launches that are not Claude's.
        let cases = [("claude", None, Some("1")), ("claude", None, Some("0")), ("claude", Some("box"), Some("1")), ("codex", None, Some("1")), ("bash", None, None)];
        let launch = |pavii_memory| {
            crate::settings::set(crate::settings::Settings { pavii_memory, ..Default::default() });
            cases.map(|(program, on, saver)| run_params(&[program], on, saver)["env"].clone())
        };
        let (off, on) = (launch(false), launch(true));
        let memory = crate::memory::terminal_env(&crate::mods::app_dir()).unwrap();
        for ((program, machine, saver), (off, on)) in cases.into_iter().zip(off.into_iter().zip(on)) {
            let mut want = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "h0x"});
            if let Some(v) = saver { want["H0X_TOKEN_SAVER"] = v.into(); }
            assert_eq!(off, want, "{program} {machine:?} {saver:?}");
            if machine.is_none() && program == "claude" {
                for (key, value) in &memory { want[*key] = value.as_str().into(); }
            }
            assert_eq!(on, want, "{program} {machine:?} {saver:?}");
        }
    }

    /// Runs the test `name` again in a child process with `env` and its own app home, where Pavii Memory is
    /// set up. In the child: that home's `pavii-memory` folder; in the parent: None, once the child passed.
    fn in_pavii_memory_home(name: &str, env: &[(&str, &str)]) -> Option<std::path::PathBuf> {
        const CHILD: &str = "H0X_TEST_PAVII_MEMORY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            return Some(std::path::PathBuf::from(std::env::var_os("H0X_ADE_HOME").unwrap()).join("pavii-memory"));
        }
        let home = std::env::temp_dir().join(format!("h0x-ade {name} Jos\u{e9} \u{65e5}\u{672c} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("pavii-memory")).unwrap();
        std::fs::write(home.join("pavii-memory").join("ready"), crate::memory::setup::ready_hash()).unwrap();
        let test = format!("core_link::tests::{name}");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .envs(env.iter().copied())
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        None
    }

    fn set_pavii_memory(pavii_memory: bool) {
        crate::settings::set(crate::settings::Settings { pavii_memory, ..Default::default() });
    }

    /// The env of a launch with Token Saver `saver`, with Pavii Memory's four variables when it is in `memory`.
    fn pavii_memory_env(saver: Option<&str>, memory: Option<&std::path::Path>) -> Value {
        let mut env = json!({"TERM": "xterm-256color", "COLORTERM": "truecolor", "TERM_PROGRAM": "h0x"});
        if let Some(v) = saver { env["H0X_TOKEN_SAVER"] = v.into(); }
        if let Some(root) = memory {
            env["H0X_PAVII_MEMORY"] = "1".into();
            env["H0X_PAVII_MEMORY_DIR"] = root.join("app").to_str().unwrap().into();
            env["PAVII_MEMORY_HOME"] = root.join("data").to_str().unwrap().into();
            env["PAVII_MEMORY_API"] = "http://127.0.0.1:9177".into();
        }
        env
    }

    #[test]
    fn pavii_memory_switch_and_setup_are_read_at_each_launch_and_without_them_nothing_changes() {
        let Some(root) = in_pavii_memory_home("pavii_memory_switch_and_setup_are_read_at_each_launch_and_without_them_nothing_changes", &[]) else { return };
        let root = root.as_path();
        let ready = root.join("ready");
        // Every parameter of the launch, not only its env.
        let check = |memory: Option<&std::path::Path>, when: &str| {
            let want = json!({"argv": ["claude"], "cwd": null, "env": pavii_memory_env(Some("1"), memory), "labels": {}, "on": null, "keep": true, "display": {}});
            assert_eq!(run_params(&["claude"], None, Some("1")), want, "{when}");
        };
        check(None, "the default settings");
        for round in 0..2 {
            set_pavii_memory(true);
            check(Some(root), &format!("on, round {round}"));
            set_pavii_memory(false);
            check(None, &format!("off again, round {round}"));
        }
        set_pavii_memory(true);
        std::fs::remove_file(&ready).unwrap();
        check(None, "`ready` is gone");
        std::fs::create_dir(&ready).unwrap();
        check(None, "`ready` is a folder");
        std::fs::remove_dir_all(root).unwrap();
        check(None, "never set up");
        assert!(!root.exists(), "a launch creates no folder");
        std::fs::create_dir(root).unwrap();
        std::fs::write(&ready, crate::memory::setup::ready_hash()).unwrap();
        check(Some(root), "set up while the app runs");
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1, "only `ready`: no app or data folder");
    }

    #[test]
    fn pavii_memory_follows_claude_by_full_path_resumed_and_as_a_session_but_no_other_program() {
        let Some(root) = in_pavii_memory_home("pavii_memory_follows_claude_by_full_path_resumed_and_as_a_session_but_no_other_program", &[]) else { return };
        set_pavii_memory(true);
        // As the window works it out from the program asked for.
        let launch = |argv: &[&str], on: Option<&str>, more: &Value| {
            let argv: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
            let claude = crate::programs::starts_claude(&argv);
            sent_params(|core| core.run_with(more.clone(), argv, None, json!({}), on, None, json!({}), Some("1"), claude))
        };
        let session = json!({"parent": "t7", "name": "Fix Jos\u{e9}'s \"build\""});
        let id = "0b9f0c1e-5a57-4c0e-9d0f-0123456789ab";
        let claude: [&[&str]; 7] = [
            &["claude"],
            &["claude", "--resume", id],
            &["claude", "--continue"],
            &["CLAUDE.EXE", "--session-id", id],
            &["/usr/local/bin/claude", "-r", id],
            &[r"C:\Program Files\claude\claude.exe"],
            &[r"\\server\share\claude.exe", "go"],
        ];
        for argv in claude {
            for more in [&json!({}), &session] {
                let here = launch(argv, None, more);
                assert_eq!(here["env"], pavii_memory_env(Some("1"), Some(root.as_path())), "{argv:?} {more}");
                assert_eq!((&here["argv"], &here["parent"], &here["name"]), (&json!(argv), &more["parent"], &more["name"]));
                let there = launch(argv, Some("box"), more);
                assert_eq!(there["env"], pavii_memory_env(Some("1"), None), "on another machine: {argv:?} {more}");
            }
        }
        // `claude.cmd` by its full path is no Claude launch.
        let others: [&[&str]; 8] = [&[], &[""], &["codex"], &["claude-code"], &["npx", "claude"], &["zsh", "-c", "claude"], &["pwsh.exe", "-c", "claude"], &[r"C:\Users\Jane Doe\AppData\Roaming\npm\claude.cmd"]];
        for argv in others {
            for more in [&json!({}), &session] {
                assert_eq!(launch(argv, None, more)["env"], pavii_memory_env(Some("1"), None), "{argv:?} {more}");
            }
        }
    }

    #[test]
    fn pavii_memory_passes_on_no_key_and_nothing_from_the_apps_own_environment() {
        let own = [
            "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "PAVII_MEMORY_API_KEY", "PAVII_MEMORY_SERVER_CMD", "HINDSIGHT_API_URL", "HINDSIGHT_API_LLM_API_KEY",
            // The names it does send, with other values: a standalone Pavii Memory's must not win.
            "H0X_PAVII_MEMORY", "H0X_PAVII_MEMORY_DIR", "PAVII_MEMORY_HOME", "PAVII_MEMORY_API",
        ];
        let Some(root) = in_pavii_memory_home("pavii_memory_passes_on_no_key_and_nothing_from_the_apps_own_environment", &own.map(|key| (key, "from-the-app"))) else { return };
        assert!(own.iter().all(|key| std::env::var(key).unwrap() == "from-the-app"));
        for on in [true, false] {
            set_pavii_memory(on);
            for saver in ["1", "0"] {
                let params = run_params(&["claude"], None, Some(saver));
                assert_eq!(params["env"], pavii_memory_env(Some(saver), on.then_some(root.as_path())), "{on} {saver}");
                assert!(!params.to_string().contains("from-the-app"), "{params}");
            }
        }
    }

    #[test]
    fn replies_are_tagged_only_on_capable_attach_channels() {
        let (writer, frames) = mpsc::channel();
        let (_lost_tx, lost) = async_channel::bounded(1);
        let child = std::process::Command::new(std::env::current_exe().unwrap()).arg("--help").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let core = Core {
            hello: Value::Null, writer, routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1), child: Mutex::new(child), lost,
        };
        core.routes.lock().unwrap().automatic_input.insert(7);
        core.automatic_input(7, b"\x1b");
        core.automatic_input(7, b"[48;24;80t");
        core.input(7, b"x");
        core.automatic_input(8, b"old core reply");
        core.automatic_input(7, b"");
        let sent: Vec<_> = frames.try_iter().map(|frame| (frame[4], frame[HEADER..].to_vec())).collect();
        assert_eq!(sent, vec![
            (AUTOMATIC_INPUT, b"\x1b".to_vec()),
            (AUTOMATIC_INPUT, b"[48;24;80t".to_vec()),
            (DATA, b"x".to_vec()),
            (DATA, b"old core reply".to_vec()),
        ]);
    }

    #[test]
    #[ignore = "requires an isolated H0X_CORE_SESSION=test-* and a running h0x-core on PATH"]
    fn two_app_viewers_answer_queries_without_idle_size_theft() {
        assert!(std::env::var("H0X_CORE_SESSION").unwrap().starts_with("test-"));
        let root = std::path::PathBuf::from(std::env::var_os("XDG_STATE_HOME").unwrap());
        std::fs::create_dir_all(&root).unwrap();
        let core = Core::connect().unwrap();
        let program = format!(
            "stty raw -echo; cat </dev/tty > {0}/received & printf ready; for n in 0 1 2; do \
             while [ ! -e {0}/query$n ]; do sleep 0.02; done; \
             printf '\\033[?2048l\\033[?2048h\\033_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\\033\\\\'; done; wait",
            root.display()
        );
        let result = core.call("terminal.run", json!({"argv": ["sh", "-c", program]})).unwrap();
        let t = result["address"].as_str().unwrap();
        let idle = core.attach(t, 80, 24, json!({})).unwrap();
        let leader = core.attach(t, 100, 30, json!({})).unwrap();
        let capable = core.routes.lock().unwrap().automatic_input.contains(&idle.channel);
        let mut idle_vt = crate::vt::Vt::new(80, 24);
        let mut leader_vt = crate::vt::Vt::new(100, 30);
        idle_vt.resize(80, 24, 10, 20);
        leader_vt.resize(100, 30, 10, 20);
        for round in 0..3 {
            std::fs::write(root.join(format!("query{round}")), "").unwrap();
            for (name, viewer, vt, expected) in [
                ("idle", &idle, &mut idle_vt, if capable { 100 } else { 80 }),
                ("leader", &leader, &mut leader_vt, 100),
            ] {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut replies = Vec::new();
                while !replies.windows(3).any(|w| w == b";OK") {
                    assert!(std::time::Instant::now() < deadline, "query never reached {name}");
                    match viewer.stream.try_recv() {
                        Ok(Stream::Data(bytes)) => {
                            vt.write(&bytes);
                            core.credit(viewer.channel, bytes.len());
                            replies.extend(vt.take_replies());
                        }
                        Ok(_) => panic!("viewer disconnected"),
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
                core.automatic_input(viewer.channel, &replies);
                let size = core.call("terminal.get", json!({"terminal": t})).unwrap();
                eprintln!("round {round} {name}: {}x{}, replies {:?}", size["cols"], size["rows"], String::from_utf8_lossy(&replies));
                assert_eq!(size["cols"], expected);
            }
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let received = std::fs::read(root.join("received")).unwrap_or_default();
            if received.windows(3).filter(|w| *w == b";OK").count() == 6 {
                eprintln!("program received six kitty replies (two per query): {:?}", String::from_utf8_lossy(&received));
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        core.call("terminal.kill", json!({"terminal": t})).unwrap();
    }

    fn hello(generation: u64, version: &str, methods: &[&str]) -> Value {
        json!({ "generation": generation, "version": version, "methods": methods })
    }

    #[test]
    fn a_core_serves_the_app_by_generation_version_and_methods() {
        assert_eq!(check(&hello(1, "9.9.9", USES)), Ok(()));
        assert_eq!(check(&hello(1, "0.0.1", USES)), Err(Mismatch::TooOld { have: "0.0.1".into(), need: core_min().into() }));
        assert_eq!(check(&hello(2, "9.9.9", USES)), Err(Mismatch::Newer { generation: 2 }));
        assert_eq!(check(&hello(1, "9.9.9", &["terminal.run"])), Err(Mismatch::Missing(USES[1..].iter().map(|m| m.to_string()).collect())));
        // 0.10 is newer than 0.9 (numbers, not text).
        assert!(semver("0.10.0") > semver("0.9.3"));
    }

    #[test]
    fn a_message_over_the_limit_ends_the_link_before_its_text_is_read() {
        let header = |len: u32| {
            let mut frame = encode(7, DATA, b"");
            frame[5..9].copy_from_slice(&len.to_le_bytes());
            frame
        };
        for len in [MAX_FRAME as u32 + 1, u32::MAX] {
            let frame = [header(len), b"next".to_vec()].concat();
            let mut left = frame.as_slice();
            assert!(read_frame(&mut left).is_none(), "{len}");
            assert_eq!(left, b"next", "{len}: refused by its length alone");
        }
        // The largest one allowed, whole and cut off.
        let mut whole = header(MAX_FRAME as u32);
        whole.resize(HEADER + MAX_FRAME, b'x');
        assert!(read_frame(&mut &whole[..whole.len() - 1]).is_none());
        assert_eq!(read_frame(&mut whole.as_slice()).unwrap().2.len(), MAX_FRAME);
        // None in it, and none at all.
        let mut two: &[u8] = &[encode(1, CLOSE, b""), encode(2, DATA, b"hi")].concat();
        assert_eq!(read_frame(&mut two), Some((1, CLOSE, vec![])));
        assert_eq!(read_frame(&mut two), Some((2, DATA, b"hi".to_vec())));
        assert_eq!(read_frame(&mut two), None);
        assert_eq!(read_frame(&mut &header(0)[..HEADER - 1]), None);
    }

    #[test]
    fn only_a_silent_core_on_an_open_link_does_not_answer() {
        let short = Duration::from_millis(200);
        assert!(!answering(|_, _| None).answers(short));
        assert!(offline().answers(short), "a closed link connects again by itself");
        assert!(answering(|_, _| Some(Ok(json!({"pid": 1})))).answers(Duration::from_secs(5)));
        assert!(answering(|_, _| Some(Err(json!({"message": "busy"})))).answers(Duration::from_secs(5)), "an error is an answer");
    }

    #[test]
    fn a_core_whose_process_is_not_known_is_not_ended() {
        assert_eq!(offline().end().unwrap_err(), "h0x-core is not connected; Hyper-0x ADE connects again by itself");
        let unknown = "Couldn't restart h0x-core: it has not answered yet, so its process is not known";
        let silent = answering(|_, _| None);
        assert!(!silent.answers(Duration::from_millis(50)));
        assert_eq!(silent.end().unwrap_err(), unknown);
        for status in [Value::Null, json!({}), json!({"pid": null}), json!({"pid": "12"}), json!({"pid": -1}), json!({"pid": 4294967296u64})] {
            let core = answering({
                let status = status.clone();
                move |_, _| Some(Ok(status.clone()))
            });
            assert!(core.answers(Duration::from_secs(5)));
            assert_eq!(core.end().unwrap_err(), unknown, "{status}");
        }
    }

    #[test]
    fn a_core_that_answered_once_is_ended_by_its_process() {
        // A program of the test's own stands in for the core's process.
        let mut child = if cfg!(windows) { crate::spawn::command("ping") } else { crate::spawn::command("sleep") };
        let mut child = child.args(if cfg!(windows) { ["-n", "20", "127.0.0.1"].as_slice() } else { ["20"].as_slice() }).stdout(Stdio::null()).spawn().unwrap();
        let pid = child.id();
        let core = answering(move |method, _| (method == "server.status").then(|| Ok(json!({ "pid": pid }))));
        assert!(core.answers(Duration::from_secs(5)));
        let ended = core.end();
        let left = child.try_wait().unwrap().is_none();
        std::thread::sleep(Duration::from_millis(500));
        let gone = child.try_wait().unwrap().is_some();
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(ended, Ok(()));
        assert!(gone, "still running half a second later (at once: {left})");
        core.routes.lock().unwrap().closed = true;
        assert!(core.end().is_err(), "after the link closed the number may be another program's");
    }

    // Its listing has the time of a clock that may be hours off; everything here compares with this one.
    #[test]
    fn a_wait_on_another_computer_counts_from_when_it_was_first_seen_here() {
        const HOUR: u64 = 3_600_000;
        let machines = json!({"machines": [{"name": "m"}]});
        for (what, off) in [("behind", -2), ("ahead", 2), ("right", 0)] {
            let start = crate::model::now_ms();
            let listed = start.checked_add_signed(off * HOUR as i64).unwrap();
            let rec = |a: &str, word: &str| json!({"address": a, "state": "live", "status": {"state": word}, "status_ms": listed});
            let times = |lines: &EventLines| {
                let live = lines.live_for(&json!({}), &machines);
                [0usize, 1].map(|i| live["terminals"][i]["status_ms"].as_u64())
            };
            let mut lines = EventLines::new(&json!({"seq": 1, "terminals": [rec("m/t1", "blocked"), rec("t1", "blocked")]}));
            let [far, here] = times(&lines);
            assert_eq!(here, Some(listed), "{what}: this computer's own");
            let far = far.unwrap();
            assert!((start..=crate::model::now_ms()).contains(&far), "{what}: {} ms from the first look", far as i64 - start as i64);
            std::thread::sleep(Duration::from_millis(5));
            assert_eq!(times(&lines)[0], Some(far), "{what}: the next look");
            // A new listing with the same word goes on counting.
            let missed = json!({"method": "missed", "params": {"seq": 9, "terminals": [rec("m/t1", "blocked"), rec("t1", "blocked")]}});
            lines.push(format!("{missed}\n").as_bytes());
            assert_eq!(times(&lines), [Some(far), Some(listed)], "{what}: listed again");
        }
        // Nobody knows when it began: no time is made up for one without a word.
        let lines = EventLines::new(&json!({"terminals": [{"address": "m/t1", "state": "live", "status": null, "status_ms": null}]}));
        assert!(lines.live_for(&json!({}), &machines)["terminals"][0]["status_ms"].is_null());
    }
}
