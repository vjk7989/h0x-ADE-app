//! Voice typing, the app's side: its shortcut, the speech models and their downloads.

pub mod download;
pub mod helper;
mod log;
pub mod models;
pub mod shortcut;

use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gpui::{App, Keystroke};
use serde_json::{Value, json};

use download::State;
use helper::{Event, Helper, Why};
use models::{MODELS, Model};

/// VADR-5.
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_SHORTCUT: &str = "ctrl-shift-m";
#[cfg(target_os = "macos")]
pub const DEFAULT_SHORTCUT: &str = "cmd-shift-m";

pub fn model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// `keys` as the one keystroke voice can be bound to, or why it can't.
/// Whether something else already uses it is `keys::shortcut_problem`'s part.
pub fn shortcut(keys: &str) -> Result<Keystroke, String> {
    let mut strokes = keys.split_whitespace();
    let Some(first) = strokes.next() else { return Err("Press a key combination.".into()) };
    if strokes.next().is_some() {
        return Err("Use one key combination, not a sequence of them.".into());
    }
    // Only the start of a very long one is said back.
    let unknown = || format!("{:?} is not a key combination.", first.chars().take(40).collect::<String>());
    let stroke = Keystroke::parse(first).map_err(|_| unknown())?;
    let key = stroke.key.as_str();
    if matches!(key, "shift" | "control" | "alt" | "platform" | "function") {
        return Err("Add a key: Ctrl, Alt, Shift and the like do nothing on their own.".into());
    }
    // GPUI reads `m-` as the key `-`, dropping the `m`.
    if key == "-" && first != "-" && !first.ends_with("--") {
        return Err(unknown());
    }
    let function_key = key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok_and(|number| (1..=35).contains(&number) && number.to_string() == n));
    let named = matches!(key, "space" | "enter" | "tab" | "escape" | "backspace" | "delete" | "insert" | "home" | "end" | "pageup" | "pagedown" | "up" | "down" | "left" | "right");
    let character = key.chars().count() == 1;
    if !(function_key || named || character) {
        return Err(unknown());
    }
    let held = stroke.modifiers;
    if !(held.control || held.alt || held.platform || function_key) {
        let with = if cfg!(target_os = "macos") { "Control, Option or Command" } else { "Ctrl or Alt" };
        return Err(format!("{} would get in the way of typing: hold {with} with it, or use a function key.", label(&stroke)));
    }
    if cfg!(not(target_os = "macos")) && held.control && held.alt && character {
        return Err(format!("{} is AltGr on many keyboards, which types characters.", label(&stroke)));
    }
    if held.control && !(held.shift || held.alt || held.platform) && (character || key == "space") {
        return Err(format!("{} is used by programs in the terminal: add Shift.", label(&stroke)));
    }
    Ok(stroke)
}

/// A keystroke as the app shows one: `Ctrl+Shift+M`, on macOS the symbols.
pub fn label(stroke: &Keystroke) -> String {
    let held = stroke.modifiers;
    let mac = cfg!(target_os = "macos");
    let mut parts: Vec<String> = [(held.control, "Ctrl", "⌃"), (held.alt, "Alt", "⌥"), (held.shift, "Shift", "⇧"), (held.platform, "Super", "⌘")]
        .into_iter()
        .filter(|(on, ..)| *on)
        .map(|(_, word, symbol)| if mac { symbol } else { word }.to_owned())
        .collect();
    let mut key = stroke.key.chars();
    parts.push(key.next().map(|c| c.to_uppercase().chain(key).collect()).unwrap_or_default());
    parts.join(if mac { "" } else { "+" })
}

/// Every model's state, in the order they are listed.
pub fn states() -> Vec<State> {
    MODELS.iter().map(download::state).collect()
}

/// What `voice()` gives mods.
pub fn listing(keys: &str, problem: Option<String>) -> Value {
    let models: Vec<Value> = MODELS
        .iter()
        .zip(states())
        .map(|(m, state)| {
            let mut out = json!({ "id": m.id, "name": m.name, "size": m.size, "languages": m.languages, "licence": m.licence, "attribution": m.attribution, "recommended": m.recommended });
            match state {
                State::NotDownloaded => out["state"] = "none".into(),
                State::Downloading { done, total } => {
                    out["state"] = "downloading".into();
                    out["done"] = done.into();
                    out["total"] = total.into();
                }
                State::Ready => out["state"] = "ready".into(),
                State::Failed(reason) => {
                    out["state"] = "failed".into();
                    out["reason"] = reason.into();
                }
            }
            out
        })
        .collect();
    let shown = shortcut(keys).map_or_else(|_| keys.to_owned(), |s| label(&s));
    json!({ "models": models, "shortcut": shown, "problem": problem })
}

/// The download threads started here.
static DOWNLOADS: Mutex<Vec<(&'static Model, JoinHandle<()>)>> = Mutex::new(Vec::new());

/// The first model downloaded since the window last looked.
static DOWNLOADED: Mutex<Option<&'static Model>> = Mutex::new(None);

struct StopsOnQuit;
impl gpui::Global for StopsOnQuit {}

/// Downloads `model` in the background; `download::state` says how it goes.
pub fn start_download(model: &'static Model, cx: &mut App) {
    if !cx.has_global::<StopsOnQuit>() {
        cx.set_global(StopsOnQuit);
        // Else curl outlives the app and writes on into the `.part`.
        cx.on_app_quit(|_| {
            stop_downloads();
            async {}
        })
        .detach();
    }
    let thread = std::thread::spawn(move || {
        // A failure is kept in the model's state.
        if download::download(model).is_ok() {
            DOWNLOADED.lock().unwrap().get_or_insert(model);
        }
    });
    let mut downloads = DOWNLOADS.lock().unwrap();
    downloads.retain(|(_, thread)| !thread.is_finished());
    downloads.push((model, thread));
}

pub fn take_downloaded() -> Option<&'static Model> {
    DOWNLOADED.lock().unwrap().take()
}

/// Cancels every download and gives each a moment to end its curl; never waits over a second.
fn stop_downloads() {
    let downloads = std::mem::take(&mut *DOWNLOADS.lock().unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    while downloads.iter().any(|(_, thread)| !thread.is_finished()) && Instant::now() < deadline {
        // Again each time: a thread just started has nothing to cancel yet.
        for (model, _) in &downloads {
            download::cancel(model);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

const STOPPED: &str = "It stopped unexpectedly. Start it again to go on.";
/// A helper that owes its text (stopped, or after an error) and is silent this
/// long counts as crashed.
const SILENCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Idle,
    Listening,
    Finishing,
}

/// What `poll` tells about the recording. `Text`, `Failed` and `Allowed` end it.
#[derive(Debug, PartialEq)]
pub enum Update {
    /// The system is asking whether the microphone may be used; nothing is heard yet.
    Asking,
    /// It may: a new recording will hear.
    Allowed,
    /// The model is loaded: words follow as they are said.
    Ready,
    Level(f32),
    Partial { committed: String, tentative: String },
    /// All that was said; may be empty.
    Text(String),
    /// `text` is what was heard before it went wrong; may be empty.
    Failed { reason: String, text: String },
}

/// One recording at a time, and the helper kept from one to the next.
struct Recorder {
    program: PathBuf,
    args: &'static [&'static str],
    helper: Option<Helper>,
    /// A helper being started on a thread of its own: it can take most of a second.
    starting: Option<mpsc::Receiver<Result<Helper, String>>>,
    job: Option<Job>,
    /// Where failures are noted (VADR-33).
    log: PathBuf,
}

struct Job {
    model: PathBuf,
    finishing: bool,
    /// An earlier recording's helper that has said nothing yet: it may have
    /// left for being idle just as it was asked, so a new one is started.
    unheard_reuse: bool,
    committed: String,
    error: Option<(String, Why)>,
    /// The last event, or the stop.
    since: Instant,
}

impl Recorder {
    fn new(program: PathBuf, args: &'static [&'static str]) -> Self {
        Recorder { program, args, helper: None, starting: None, job: None, log: PathBuf::new() }
    }

    fn phase(&self) -> Phase {
        match &self.job {
            None => Phase::Idle,
            Some(job) if job.finishing => Phase::Finishing,
            Some(_) => Phase::Listening,
        }
    }

    fn launch(&mut self, model: PathBuf) -> Result<(), String> {
        let (started, starting) = mpsc::channel();
        let (program, args) = (self.program.clone(), self.args);
        std::thread::Builder::new()
            .name("voice-start".into())
            .spawn(move || {
                // Nobody waits for one that was cancelled: it ends as it is dropped here.
                let _ = started.send(Helper::spawn(&program, args).inspect(|helper| helper.start(&model)));
            })
            .map_err(|e| format!("Voice typing could not start: {e}"))?;
        (self.helper, self.starting) = (None, Some(starting));
        Ok(())
    }

    /// Takes the helper that was being started; true while it is still to come.
    fn adopt(&mut self) -> Result<bool, String> {
        let Some(starting) = &self.starting else { return Ok(false) };
        let helper = match starting.try_recv() {
            Ok(helper) => helper?,
            Err(mpsc::TryRecvError::Empty) => return Ok(true),
            Err(mpsc::TryRecvError::Disconnected) => return Err(STOPPED.into()),
        };
        self.starting = None;
        if self.job.as_ref().is_some_and(|job| job.finishing) {
            helper.stop();
        }
        self.helper = Some(helper);
        Ok(false)
    }

    fn start(&mut self, model: PathBuf) -> Result<(), String> {
        if self.job.is_some() {
            return Err("Voice typing is already listening.".into());
        }
        let kept = self.helper.take().and_then(|mut helper| helper.reusable().then_some(helper));
        let unheard_reuse = kept.is_some();
        match kept {
            Some(helper) => {
                helper.start(&model);
                self.helper = Some(helper);
            }
            None => self.launch(model.clone())?,
        }
        self.job = Some(Job { model, finishing: false, unheard_reuse, committed: String::new(), error: None, since: Instant::now() });
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(job) = &mut self.job
            && !job.finishing
        {
            job.finishing = true;
            job.since = Instant::now();
            // One still being started is told as it arrives.
            if let Some(helper) = &self.helper {
                helper.stop();
            }
        }
    }

    /// VADR-15: ends the helper, and any recording with it, without a word.
    fn cancel(&mut self) {
        self.job = None;
        self.starting = None;
        self.helper = None;
    }

    /// Ends the recording as failed, and the helper, whose state is not known.
    fn fail(&mut self, reason: String) -> Option<Update> {
        let job = self.job.take()?;
        (self.helper, self.starting) = (None, None);
        Some(self.failed(job.error, reason, job.committed))
    }

    /// Notes the failure, the helper's own if it told of one, and gives what to show of it.
    fn failed(&self, error: Option<(String, Why)>, reason: String, text: String) -> Update {
        let (reason, stage, why) = match error {
            Some((reason, why)) => (reason, if why.kind.is_some() { "microphone" } else { "model" }, why),
            None => (reason, "helper", Why::default()),
        };
        log::failure(&self.log, stage, &why);
        Update::Failed { reason, text }
    }

    /// The next thing to show, if there is one.
    fn poll(&mut self) -> Option<Update> {
        loop {
            self.job.as_ref()?;
            match self.adopt() {
                Ok(true) => return None,
                Ok(false) => {}
                Err(reason) => return self.fail(reason),
            }
            let job = self.job.as_mut()?;
            let event = match self.helper.as_ref()?.events.try_recv() {
                Ok(event) => event,
                Err(async_channel::TryRecvError::Closed) if job.unheard_reuse => {
                    job.unheard_reuse = false;
                    let model = job.model.clone();
                    match self.launch(model) {
                        Ok(()) => continue,
                        Err(reason) => return self.fail(reason),
                    }
                }
                Err(async_channel::TryRecvError::Closed) => return self.fail(STOPPED.into()),
                Err(async_channel::TryRecvError::Empty) => {
                    let owes = job.finishing || job.error.is_some();
                    return if owes && job.since.elapsed() >= SILENCE { self.fail(STOPPED.into()) } else { None };
                }
            };
            job.unheard_reuse = false;
            job.since = Instant::now();
            match event {
                Event::Asking => return Some(Update::Asking),
                Event::Allowed => {
                    self.job = None;
                    return Some(Update::Allowed);
                }
                Event::Ready => return Some(Update::Ready),
                Event::Level { level } => return Some(Update::Level(level)),
                Event::Partial { committed, tentative } => {
                    job.committed.clone_from(&committed);
                    return Some(Update::Partial { committed, tentative });
                }
                // Neither stopped nor failed, so it is not this recording's (VADR-12).
                Event::Final { .. } if !job.finishing && job.error.is_none() => {}
                Event::Final { text } => {
                    let Some(error) = self.job.take()?.error else { return Some(Update::Text(text)) };
                    // After a failure of the microphone the helper is as good as before.
                    if error.1.kind.is_none() {
                        self.helper = None;
                    }
                    return Some(self.failed(Some(error), String::new(), text));
                }
                Event::Error { reason, ended: true, why } => {
                    let committed = self.job.take()?.committed;
                    if why.kind.is_none() {
                        self.helper = None;
                    }
                    return Some(self.failed(Some((reason, why)), String::new(), committed));
                }
                Event::Error { reason, ended: false, why } => {
                    job.error.get_or_insert((reason, why));
                }
            }
        }
    }
}

static RECORDER: LazyLock<Mutex<Recorder>> = LazyLock::new(|| Mutex::new(Recorder { log: crate::mods::app_dir().join("logs").join("voice.log"), ..Recorder::new(helper::program(), &[]) }));

fn recorder() -> std::sync::MutexGuard<'static, Recorder> {
    RECORDER.lock().unwrap()
}

/// Starts listening with the chosen model (`settings.voice.model`), or says why not.
pub fn start(chosen: Option<&str>) -> Result<(), String> {
    let Some(model) = chosen.and_then(model) else { return Err("Choose a speech model in Settings > Voice first.".into()) };
    if download::state(model) != State::Ready {
        return Err(format!("{} is not downloaded yet: see Settings > Voice.", model.name));
    }
    recorder().start(download::dir().join(model.file()))
}

/// Ends the listening; the text follows from `poll`.
pub fn stop() {
    recorder().stop();
}

/// Drops the recording without a word and ends the helper.
pub fn cancel() {
    recorder().cancel();
}

pub fn phase() -> Phase {
    recorder().phase()
}

/// Call often while not idle, until it gives `None`: the time limits run here.
pub fn poll() -> Option<Update> {
    recorder().poll()
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, ErrorKind, Read, Write};
    use std::net::{TcpListener, TcpStream};

    use super::{Duration, Instant, MODELS, PathBuf, Phase, Recorder, SILENCE, State, Update, Value, json};

    /// The test binary again, as `a_stand_in_helper` playing `part`.
    macro_rules! stand_in {
        ($part:literal) => {
            Recorder::new(std::env::current_exe().unwrap(), &["--exact", "voice::tests::a_stand_in_helper", $part, "--nocapture", "--test-threads=1"])
        };
    }

    /// Not a test by itself: it does nothing unless a `stand-in:` argument asks.
    #[test]
    fn a_stand_in_helper() {
        let Some(part) = std::env::args().find(|a| a.starts_with("stand-in:")) else { return };
        let mut out = std::io::stdout();
        // The harness has written the test's name without ending the line.
        writeln!(out).unwrap();
        if part == "stand-in:script" {
            play_scripts(out);
        }
        for line in std::io::stdin().lock().lines() {
            if line.unwrap().contains(r#""type":"start""#) {
                writeln!(out, "not an event\n{}", r#"{"type":"level","level":0.5}"#).unwrap();
                writeln!(out, r#"{{"type":"partial","committed":"one","tentative":"two"}}"#).unwrap();
                if part == "stand-in:crash" {
                    std::process::exit(1);
                }
            } else {
                writeln!(out, r#"{{"type":"final","text":"one two"}}"#).unwrap();
            }
        }
        std::process::exit(0);
    }

    fn next(recorder: &mut Recorder) -> Update {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(update) = recorder.poll() {
                return update;
            }
            assert!(Instant::now() < deadline, "no update");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn partial() -> Update {
        Update::Partial { committed: "one".into(), tentative: "two".into() }
    }

    #[test]
    fn a_recording_gives_its_words_and_the_next_uses_the_same_helper() {
        let mut recorder = stand_in!("stand-in:normal");
        let mut first = None;
        for _ in 0..2 {
            recorder.start("model.gguf".into()).unwrap();
            assert!(recorder.start("model.gguf".into()).is_err());
            assert_eq!(next(&mut recorder), Update::Level(0.5));
            assert_eq!(next(&mut recorder), partial());
            assert_eq!(recorder.phase(), Phase::Listening);
            recorder.stop();
            assert_eq!(recorder.phase(), Phase::Finishing);
            assert_eq!(next(&mut recorder), Update::Text("one two".into()));
            assert_eq!(recorder.phase(), Phase::Idle);
            let helper = recorder.helper.as_ref().unwrap().id();
            assert_eq!(*first.get_or_insert(helper), helper);
        }
        recorder.cancel();
        assert!(recorder.helper.is_none());
        assert_eq!(recorder.poll(), None);
    }

    #[test]
    fn a_helper_that_crashes_leaves_the_words_and_the_next_start_works() {
        let mut recorder = stand_in!("stand-in:crash");
        for _ in 0..2 {
            recorder.start("model.gguf".into()).unwrap();
            assert_eq!(next(&mut recorder), Update::Level(0.5));
            assert_eq!(next(&mut recorder), partial());
            assert_eq!(next(&mut recorder), Update::Failed { reason: super::STOPPED.into(), text: "one".into() });
            assert_eq!(recorder.phase(), Phase::Idle);
        }
    }

    /// Plays each `start`'s model as a script, a line at a time, and
    /// answers a stop outside a script with an empty final, as the real helper does.
    fn play_scripts(mut out: impl Write) -> ! {
        let mut links = Vec::new();
        let mut first = true;
        let mut lines = std::io::stdin().lock().lines().map(Result::unwrap);
        while let Some(line) = lines.next() {
            let command: Value = serde_json::from_str(&line).unwrap();
            let Some(script) = command["model"].as_str() else {
                writeln!(out, "{}", said("")).unwrap();
                continue;
            };
            for step in script.split('\n') {
                let (word, rest) = step.split_once(' ').unwrap_or((step, ""));
                match word {
                    // Waits for a stop.
                    "wait" => assert!(lines.next().is_some_and(|line| line.contains(r#""stop""#))),
                    "exit" => std::process::exit(1),
                    // Goes on only in a process that has played nothing before.
                    "new" if first => {}
                    "new" => std::process::exit(0),
                    // Neither speaks nor reads; the test ends the process long before.
                    "sleep" => std::thread::sleep(Duration::from_secs(300)),
                    // A connection that breaks when this process ends.
                    "link" => links.push(TcpStream::connect(rest).unwrap()),
                    "mark" => std::fs::OpenOptions::new().create(true).append(true).open(rest).unwrap().write_all(b"x").unwrap(),
                    "echo" => writeln!(out, "{}", said(script)).unwrap(),
                    "part" => write!(out, "{rest}").unwrap(),
                    "bytes" => out.write_all(b"\xff\xfe\0\n{\"type\":\"final\",\"text\":\"\xff\"}\n").unwrap(),
                    "huge" => writeln!(out, "{}", "x".repeat(3_000_000)).unwrap(),
                    _ => writeln!(out, "{step}").unwrap(),
                }
                out.flush().unwrap();
            }
            first = false;
        }
        std::process::exit(0);
    }

    fn scripted() -> Recorder {
        stand_in!("stand-in:script")
    }

    fn words(committed: &str, tentative: &str) -> String {
        json!({ "type": "partial", "committed": committed, "tentative": tentative }).to_string()
    }

    fn said(text: &str) -> String {
        json!({ "type": "final", "text": text }).to_string()
    }

    /// The microphone's failure, as the helper tells it.
    fn mic(kind: &str, code: &str) -> String {
        json!({ "type": "error", "reason": "no microphone", "ended": true, "kind": kind, "code": code, "tries": 10 }).to_string()
    }

    fn noted(name: &str) -> (PathBuf, PathBuf) {
        let folder = std::env::temp_dir().join(format!("h0x-voice-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        (folder.join("logs").join("voice.log"), folder)
    }

    #[test]
    fn a_failure_of_the_microphone_keeps_the_helper_for_the_next_start() {
        let mut recorder = scripted();
        let mut first = None;
        let backend = mic("backend", "2003329396");
        for script in [vec!["wait", &said("one")], vec![backend.as_str()], vec!["wait", &said("three")]] {
            play(&mut recorder, &script);
            let failing = script.len() == 1;
            if !failing {
                recorder.stop();
            }
            let update = next(&mut recorder);
            assert_eq!(matches!(update, Update::Failed { .. }), failing, "{update:?}");
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            let helper = recorder.helper.as_ref().unwrap().id();
            assert_eq!(*first.get_or_insert(helper), helper);
        }
        // Failing every time: one message a press, in the same process.
        for _ in 0..3 {
            play(&mut recorder, &[&backend]);
            assert_eq!(next(&mut recorder), failed("no microphone", ""));
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            assert_eq!(recorder.helper.as_ref().map(|h| h.id()), first);
        }
        // Told before the final, the helper is kept too; without `kind` it is not.
        let early = json!({ "type": "error", "reason": "cut off", "ended": false, "kind": "stalled" }).to_string();
        play(&mut recorder, &[&early, "wait", &said("so far")]);
        recorder.stop();
        assert_eq!(next(&mut recorder), failed("cut off", "so far"));
        assert_eq!(recorder.helper.as_ref().map(|h| h.id()), first);
        play(&mut recorder, &[&error("broken", true)]);
        assert_eq!(next(&mut recorder), failed("broken", ""));
        assert!(recorder.helper.is_none());
    }

    #[test]
    fn each_failure_is_noted_without_a_word_a_path_or_a_name() {
        let (log, folder) = noted("lines");
        let mut recorder = scripted();
        recorder.log = log.clone();
        let secret = "secret words C:/Users/me/model.gguf Blue Yeti";
        let said_all = json!({ "type": "error", "reason": secret, "ended": true, "kind": secret, "code": "/etc/mic0", "tries": secret }).to_string();
        for script in [
            vec![mic("backend", "2003329396").as_str()],
            vec![said_all.as_str()],
            vec![&words(secret, secret), &error(secret, true)],
            vec![&words(secret, secret), "exit"],
        ] {
            play(&mut recorder, &script);
            assert!(matches!(next_failed(&mut recorder), Update::Failed { .. }));
        }
        let text = std::fs::read_to_string(&log).unwrap();
        let noted: Vec<&str> = text.lines().map(|line| {
            let (time, rest) = line.split_once(' ').unwrap();
            assert!(time.len() == 24 && time.ends_with('Z') && time.as_bytes()[10] == b'T', "{time}");
            rest
        }).collect();
        assert_eq!(noted, ["microphone kind=backend code=2003329396 tries=10", "microphone", "model", "helper"]);

        // Never past 64 KB, and the newest stays.
        for old in [1_000_000, 64 * 1024] {
            std::fs::write(&log, "old line\n".repeat(old / 9)).unwrap();
            play(&mut recorder, &[&mic("backend", "7")]);
            next(&mut recorder);
            let text = std::fs::read_to_string(&log).unwrap();
            assert!(text.len() < 64 * 1024 && text.starts_with("old line\n") && text.ends_with("kind=backend code=7 tries=10\n"), "{}", text.len());
        }

        // A log that cannot be written changes nothing.
        recorder.log = log.join("under-a-file");
        play(&mut recorder, &[&mic("backend", "7")]);
        assert_eq!(next(&mut recorder), failed("no microphone", ""));
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn twenty_recordings_in_a_row_use_one_helper_and_a_failure_among_them_changes_nothing() {
        let mut recorder = scripted();
        let mut first = None;
        let backend = mic("Backend", "2003329396");
        for round in 0..20 {
            let text = format!("words {round}");
            if round % 3 == 1 {
                play(&mut recorder, &[&backend]);
                assert_eq!(next(&mut recorder), failed("no microphone", ""), "{round}");
            } else {
                play(&mut recorder, &["wait", &said(&text)]);
                recorder.stop();
                // A press before the text starts nothing here.
                assert!(recorder.start("wait".into()).is_err());
                assert_eq!(next(&mut recorder), Update::Text(text), "{round}");
            }
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None), "{round}");
            let helper = recorder.helper.as_ref().map(|h| h.id());
            assert!(helper.is_some() && *first.get_or_insert(helper) == helper, "{round}: another process");
        }
    }

    #[test]
    fn a_stop_that_crosses_the_microphones_failure_costs_the_next_recording_nothing() {
        let (log, folder) = noted("crossed");
        let mut recorder = scripted();
        recorder.log = log.clone();
        play(&mut recorder, &[&mic("Backend", "2003329396")]);
        queued(&recorder, 1);
        // The helper answers it with an empty text of its own, for a recording that has failed.
        recorder.stop();
        assert_eq!(next(&mut recorder), failed("no microphone", ""));
        let helper = recorder.helper.as_ref().map(|h| h.id());
        // Asked for while finishing, so it starts at once.
        recorder.start(["mark-less", "wait", &said("the next words")].join("\n").into()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert_eq!(recorder.poll(), None);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(recorder.phase(), Phase::Listening);
        recorder.stop();
        assert_eq!(next(&mut recorder), Update::Text("the next words".into()));
        assert_eq!(recorder.helper.as_ref().map(|h| h.id()), helper);
        assert_eq!(std::fs::read_to_string(log).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn two_failures_at_once_are_told_once() {
        let (log, folder) = noted("two");
        let mut recorder = scripted();
        recorder.log = log.clone();
        let lost = |ended: bool| json!({ "type": "error", "reason": "device lost", "ended": ended, "kind": "DeviceLost", "tries": 1 }).to_string();
        // The microphone's and then the engine's: the helper is not to be trusted after that.
        play(&mut recorder, &[&words("so far", ""), &lost(false), &error("engine broken", true), &said("late")]);
        queued(&recorder, 4);
        assert!(matches!(next_failed(&mut recorder), Update::Failed { text, .. } if text == "so far"));
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
        assert!(recorder.helper.is_none(), "a broken engine ends the helper");
        // Twice the microphone's, with the text.
        play(&mut recorder, &[&lost(false), &lost(false), &said("the rest"), &lost(true)]);
        queued(&recorder, 4);
        assert_eq!(next(&mut recorder), failed("device lost", "the rest"));
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
        assert!(recorder.helper.is_some());
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(text.lines().count() == 2 && text.ends_with(" microphone kind=DeviceLost tries=1\n"), "{text}");
        ended(&mut recorder);
        let _ = std::fs::remove_dir_all(folder);
    }

    /// The failure, past the words before it.
    fn next_failed(recorder: &mut Recorder) -> Update {
        loop {
            match next(recorder) {
                Update::Partial { .. } => {}
                update => return update,
            }
        }
    }

    fn error(reason: &str, ended: bool) -> String {
        json!({ "type": "error", "reason": reason, "ended": ended }).to_string()
    }

    /// Waits until the helper being started is there.
    fn begun(recorder: &mut Recorder) {
        while recorder.adopt().expect("started") {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn play(recorder: &mut Recorder, script: &[&str]) {
        recorder.start(script.join("\n").into()).unwrap();
        begun(recorder);
    }

    fn failed(reason: &str, text: &str) -> Update {
        Update::Failed { reason: reason.into(), text: text.into() }
    }

    fn shown(committed: &str, tentative: &str) -> Update {
        Update::Partial { committed: committed.into(), tentative: tentative.into() }
    }

    /// Nothing more comes, and a new recording gives its own words only.
    fn ended(recorder: &mut Recorder) {
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
        play(recorder, &["wait", &said("afterwards")]);
        assert_eq!(recorder.phase(), Phase::Listening);
        recorder.stop();
        assert_eq!(next(recorder), Update::Text("afterwards".into()));
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
    }

    /// Waits until that many events have arrived, without taking them.
    fn queued(recorder: &Recorder, count: usize) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while recorder.helper.as_ref().unwrap().events.len() < count {
            assert!(Instant::now() < deadline, "no event");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Makes the silence so far longer.
    fn silent_for(recorder: &mut Recorder, silence: Duration) {
        recorder.job.as_mut().unwrap().since = Instant::now().checked_sub(silence).unwrap();
    }

    fn listener() -> (TcpListener, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let link = format!("link {}", listener.local_addr().unwrap());
        (listener, link)
    }

    /// The process at the other end has ended.
    fn gone(mut link: TcpStream) {
        link.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        match link.read(&mut [0]) {
            Ok(0) => {}
            Err(e) if matches!(e.kind(), ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted) => {}
            other => panic!("the helper is still there: {other:?}"),
        }
    }

    #[test]
    fn output_that_is_no_event_is_passed_over() {
        let mut recorder = scripted();
        let script = [
            "",
            "garbage",
            "null",
            "[]",
            r#"{"type":"dance"}"#,
            r#"{"type":"level","level":"loud"}"#,
            r#"{"type":"final"}"#,
            // From a helper that knows nothing of `ended`.
            r#"{"type":"error","reason":"old"}"#,
            "bytes",
            "huge",
            "{\"type\":\"level\",\"level\":0.25,\"new\":1}\r",
            "wait",
            &said("né 日本 \"x\" \\"),
        ];
        play(&mut recorder, &script);
        assert_eq!(next(&mut recorder), Update::Level(0.25));
        recorder.stop();
        assert_eq!(next(&mut recorder), Update::Text("né 日本 \"x\" \\".into()));
        ended(&mut recorder);
    }

    #[test]
    fn however_a_recording_goes_wrong_it_fails_once_with_what_was_heard() {
        let (one, two) = (&words("one", "tw"), &words("one two", "thr"));
        let (lost, later) = (&error("lost", false), &error("later", false));
        let half = r#"part {"type":"final","text":"one tw"#;
        let cases: [(&[&str], Update); 10] = [
            (&["exit"], failed(super::STOPPED, "")),
            (&[one, two, "exit"], failed(super::STOPPED, "one two")),
            (&[one, "wait", "exit"], failed(super::STOPPED, "one")),
            (&["wait", two, "exit"], failed(super::STOPPED, "one two")),
            (&[one, "wait", half, "exit"], failed(super::STOPPED, "one")),
            (&[one, lost, two, "exit"], failed("lost", "one two")),
            (&[lost, "exit"], failed("lost", "")),
            (&[lost, one, later, "wait", &said("one two three")], failed("lost", "one two three")),
            // It ended by itself; the final is not asked for but told of.
            (&[one, lost, &said("one two")], failed("lost", "one two")),
            (&["wait", &error("no microphone", true), &said("not mine")], failed("no microphone", "")),
        ];
        let mut recorder = scripted();
        for (script, end) in cases {
            play(&mut recorder, script);
            recorder.stop();
            let last = loop {
                let update = next(&mut recorder);
                if !matches!(update, Update::Partial { .. }) {
                    break update;
                }
            };
            assert_eq!(last, end, "{script:?}");
            ended(&mut recorder);
        }
    }

    #[test]
    fn the_systems_question_is_told_and_a_yes_ends_the_recording() {
        let mut recorder = scripted();
        play(&mut recorder, &[r#"{"type":"asking"}"#, r#"{"type":"allowed"}"#]);
        assert_eq!(next(&mut recorder), Update::Asking);
        assert_eq!(next(&mut recorder), Update::Allowed);
        ended(&mut recorder);
        // A no comes as the error it is.
        play(&mut recorder, &[r#"{"type":"asking"}"#, &error("denied", true)]);
        assert_eq!(next(&mut recorder), Update::Asking);
        assert_eq!(next(&mut recorder), failed("denied", ""));
        ended(&mut recorder);
    }

    #[test]
    fn a_helper_that_dies_while_asking_fails_once_and_is_not_replaced() {
        let mut recorder = scripted();
        // A new helper, and one kept from before.
        for kept in [false, true] {
            if kept {
                ended(&mut recorder);
            }
            play(&mut recorder, &[r#"{"type":"asking"}"#, "exit"]);
            assert_eq!(next(&mut recorder), Update::Asking, "{kept}");
            assert_eq!(next(&mut recorder), failed(super::STOPPED, ""), "{kept}");
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            assert!(recorder.helper.is_none());
        }
        ended(&mut recorder);
    }

    #[test]
    fn the_question_may_stay_open_for_long_and_cancel_ends_it_silently() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        for answered in [false, true] {
            // The answer may have come just before the cancel.
            let last = if answered { r#"{"type":"allowed"}"# } else { "" };
            play(&mut recorder, &[&link, r#"{"type":"asking"}"#, last, "sleep"]);
            assert_eq!(next(&mut recorder), Update::Asking);
            if answered {
                queued(&recorder, 1);
            } else {
                silent_for(&mut recorder, SILENCE * 2);
                assert_eq!((recorder.poll(), recorder.phase()), (None, Phase::Listening));
            }
            recorder.cancel();
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            gone(listener.accept().unwrap().0);
            ended(&mut recorder);
        }
    }

    #[test]
    fn a_stop_while_asking_ends_once_also_when_it_crosses_the_answer() {
        let mut recorder = scripted();
        let (asking, allowed) = (r#"{"type":"asking"}"#, r#"{"type":"allowed"}"#);
        for (script, end) in [
            (vec![asking, "wait", &said("")], Update::Text(String::new())),
            // The helper had answered before it read the stop, which gives an empty text too.
            (vec![asking, "wait", allowed, &said("")], Update::Allowed),
            (vec![asking, "wait", &error("denied", true), &said("")], failed("denied", "")),
        ] {
            play(&mut recorder, &script);
            assert_eq!(next(&mut recorder), Update::Asking);
            recorder.stop();
            assert_eq!(next(&mut recorder), end, "{script:?}");
            ended(&mut recorder);
        }
    }

    #[test]
    fn an_error_that_ends_the_recording_is_told_at_once_and_ends_the_helper() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        for stopped in [false, true] {
            // Said while the helper stays, so nothing but the error can end it.
            play(&mut recorder, &[&link, &words("", ""), if stopped { "wait" } else { "" }, &error("no microphone", true), "sleep"]);
            assert_eq!(next(&mut recorder), shown("", ""));
            if stopped {
                recorder.stop();
            }
            assert_eq!(next(&mut recorder), failed("no microphone", ""));
            gone(listener.accept().unwrap().0);
            ended(&mut recorder);
        }
    }

    #[test]
    fn after_an_error_the_words_keep_coming_and_a_slow_final_is_waited_for() {
        let mut recorder = scripted();
        play(&mut recorder, &[&words("one", ""), &error("lost", false), &words("one two", ""), "wait", &said("one two three")]);
        assert_eq!(next(&mut recorder), shown("one", ""));
        assert_eq!(next(&mut recorder), shown("one two", ""));
        assert_eq!(recorder.phase(), Phase::Listening);
        silent_for(&mut recorder, SILENCE - Duration::from_secs(15));
        assert_eq!(recorder.poll(), None);
        recorder.stop();
        silent_for(&mut recorder, SILENCE - Duration::from_secs(15));
        assert_eq!(next(&mut recorder), failed("lost", "one two three"));
        ended(&mut recorder);
    }

    #[test]
    fn a_helper_that_hangs_is_given_up_only_when_it_owes_the_text() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        for stopped in [true, false] {
            let lost = if stopped { String::new() } else { error("lost", false) };
            play(&mut recorder, &[&link, &words("one", ""), "", &lost, &words("one two", ""), "sleep"]);
            assert_eq!(next(&mut recorder), shown("one", ""));
            if stopped {
                // Nobody has to speak.
                queued(&recorder, 1);
                assert_eq!(next(&mut recorder), shown("one two", ""));
                silent_for(&mut recorder, SILENCE * 2);
                assert_eq!(recorder.poll(), None);
                recorder.stop();
            } else {
                assert_eq!(next(&mut recorder), shown("one two", ""));
            }
            assert_eq!(recorder.poll(), None);
            silent_for(&mut recorder, SILENCE);
            assert_eq!(recorder.poll(), Some(failed(if stopped { super::STOPPED } else { "lost" }, "one two")));
            gone(listener.accept().unwrap().0);
            ended(&mut recorder);
        }
    }

    #[test]
    fn what_has_arrived_counts_also_after_a_long_time_without_a_poll() {
        let mut recorder = scripted();
        play(&mut recorder, &["wait", &words("one", ""), &said("one two")]);
        recorder.stop();
        queued(&recorder, 2);
        silent_for(&mut recorder, SILENCE * 2);
        assert_eq!(recorder.poll(), Some(shown("one", "")));
        assert_eq!(recorder.poll(), Some(Update::Text("one two".into())));
        ended(&mut recorder);
    }

    #[test]
    fn a_kept_helper_that_leaves_as_it_is_asked_is_replaced_and_a_stop_is_kept() {
        for stopped in [false, true] {
            let mut recorder = scripted();
            ended(&mut recorder);
            let old = recorder.helper.as_ref().unwrap().id();
            play(&mut recorder, &["new", &words("one", ""), "wait", &said("one two")]);
            if stopped {
                recorder.stop();
            }
            assert_eq!(next(&mut recorder), shown("one", ""));
            assert_ne!(recorder.helper.as_ref().unwrap().id(), old);
            assert_eq!(recorder.phase(), if stopped { Phase::Finishing } else { Phase::Listening });
            recorder.stop();
            assert_eq!(next(&mut recorder), Update::Text("one two".into()));
            ended(&mut recorder);
        }
    }

    #[test]
    fn a_helper_that_always_leaves_is_replaced_once() {
        let path = std::env::temp_dir().join(format!("h0x voice starts {}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut recorder = scripted();
        ended(&mut recorder);
        play(&mut recorder, &[&format!("mark {}", path.display()), "exit"]);
        assert_eq!(next(&mut recorder), failed(super::STOPPED, ""));
        ended(&mut recorder);
        let starts = std::fs::read(&path).unwrap().len();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(starts, 2);
    }

    #[test]
    fn a_kept_helper_that_crashes_after_a_word_is_not_replaced() {
        let mut recorder = scripted();
        ended(&mut recorder);
        play(&mut recorder, &[&words("one", ""), "exit"]);
        assert_eq!(next(&mut recorder), shown("one", ""));
        assert_eq!(next(&mut recorder), failed(super::STOPPED, "one"));
        ended(&mut recorder);
    }

    #[test]
    fn events_while_idle_are_dropped() {
        let mut recorder = scripted();
        play(&mut recorder, &["wait", &said("one"), &words("two", ""), &error("gone", false), &error("gone", true), &said("")]);
        recorder.stop();
        assert_eq!(next(&mut recorder), Update::Text("one".into()));
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
        queued(&recorder, 4);
        ended(&mut recorder);
    }

    #[test]
    fn a_late_final_from_before_does_not_end_the_next_recording() {
        let mut recorder = scripted();
        ended(&mut recorder);
        // It arrives after the start, so it cannot be thrown away before it.
        play(&mut recorder, &[&said(""), &words("one", ""), "wait", &said("one two")]);
        assert_eq!(next(&mut recorder), shown("one", ""));
        assert_eq!(recorder.phase(), Phase::Listening);
        recorder.stop();
        assert_eq!(next(&mut recorder), Update::Text("one two".into()));
        ended(&mut recorder);
    }

    #[test]
    fn a_start_during_a_recording_is_refused_and_changes_nothing() {
        let mut recorder = scripted();
        play(&mut recorder, &["wait", &words("one", ""), &said("one two")]);
        let helper = recorder.helper.as_ref().unwrap().id();
        for phase in [Phase::Listening, Phase::Finishing] {
            assert_eq!(recorder.phase(), phase);
            let why = recorder.start("other.gguf".into()).unwrap_err();
            assert!(why.contains("already"), "{why}");
            assert_eq!(recorder.phase(), phase);
            assert_eq!(recorder.helper.as_ref().unwrap().id(), helper);
            recorder.stop();
        }
        assert_eq!(next(&mut recorder), shown("one", ""));
        assert_eq!(next(&mut recorder), Update::Text("one two".into()));
        ended(&mut recorder);
    }

    #[test]
    fn cancel_ends_the_helper_silently_in_every_phase() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        for phase in ["listening", "failing", "finishing", "text ready", "idle"] {
            let lost = if phase == "failing" { error("lost", false) } else { String::new() };
            let last = if phase == "finishing" { "sleep".into() } else { said("old") };
            play(&mut recorder, &[&link, &words("old", ""), &lost, "wait", &last, &words("old", "")]);
            assert_eq!(next(&mut recorder), shown("old", ""), "{phase}");
            if phase == "failing" {
                queued(&recorder, 1);
                assert_eq!(recorder.poll(), None);
            }
            let process = listener.accept().unwrap().0;
            match phase {
                "finishing" => recorder.stop(),
                "text ready" => {
                    recorder.stop();
                    queued(&recorder, 2);
                }
                "idle" => {
                    recorder.stop();
                    assert_eq!(next(&mut recorder), Update::Text("old".into()));
                }
                _ => {}
            }
            recorder.cancel();
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None), "{phase}");
            gone(process);
            ended(&mut recorder);
        }
        // Before the helper has done anything.
        recorder.cancel();
        play(&mut recorder, &["sleep"]);
        recorder.cancel();
        ended(&mut recorder);
    }

    #[test]
    fn stop_cancel_and_poll_while_idle_do_nothing() {
        let mut recorder = scripted();
        for _ in 0..2 {
            recorder.stop();
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            recorder.cancel();
            recorder.cancel();
            assert_eq!(recorder.poll(), None);
            recorder.stop();
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            assert!(recorder.helper.is_none());
            ended(&mut recorder);
            // Kept through a stop and a poll.
            let helper = recorder.helper.as_ref().unwrap().id();
            recorder.stop();
            assert_eq!(recorder.poll(), None);
            assert_eq!(recorder.helper.as_ref().unwrap().id(), helper);
            ended(&mut recorder);
        }
    }

    #[test]
    fn a_dropped_recorder_leaves_no_helper_behind() {
        let (listener, link) = listener();
        for kept in [false, true] {
            let mut recorder = scripted();
            play(&mut recorder, &[&link, &words("one", ""), "wait", &said("one")]);
            assert_eq!(next(&mut recorder), shown("one", ""));
            if kept {
                recorder.stop();
                assert_eq!(next(&mut recorder), Update::Text("one".into()));
            }
            drop(recorder);
            gone(listener.accept().unwrap().0);
        }
    }

    #[test]
    fn a_helper_that_does_not_read_holds_nobody_up() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        play(&mut recorder, &[&link, &words("one", ""), "sleep"]);
        assert_eq!(next(&mut recorder), shown("one", ""));
        // More than any pipe holds.
        begun(&mut recorder);
        recorder.helper.as_ref().unwrap().start(&PathBuf::from("x".repeat(4_000_000)));
        recorder.stop();
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Finishing, None));
        recorder.cancel();
        gone(listener.accept().unwrap().0);
        ended(&mut recorder);
    }

    #[test]
    fn a_model_path_reaches_the_helper_unchanged() {
        let mut recorder = scripted();
        for path in [r#"C:\Users\Zoë "Ł" O'Neil\new models\日本 🎤.gguf"#, r"\\server\share\%TEMP% & ^x\m.gguf", "/home/zoë/my \"models\"/a\tb.gguf"] {
            // The script is the path, with its first lines for the stand-in.
            let script = format!("wait\necho\n{path}");
            play(&mut recorder, &[&script]);
            recorder.stop();
            assert_eq!(next(&mut recorder), Update::Text(script));
        }
    }

    #[test]
    fn a_stop_before_the_helper_is_there_reaches_it_after_the_start_and_ready_is_passed_on() {
        let mut recorder = scripted();
        recorder.start([r#"{"type":"ready"}"#, "wait", &said("late")].join("\n").into()).unwrap();
        recorder.stop();
        assert_eq!(next(&mut recorder), Update::Ready);
        assert_eq!(next(&mut recorder), Update::Text("late".into()));
    }

    #[test]
    fn a_cancel_before_the_helper_is_there_leaves_none_behind_and_a_second_start_is_refused() {
        let (listener, link) = listener();
        let mut recorder = scripted();
        for running in [true, false] {
            recorder.start([&link, "sleep"].join("\n").into()).unwrap();
            assert!(recorder.start("other.gguf".into()).is_err());
            assert_eq!(recorder.phase(), Phase::Listening);
            // Its process runs, but has not been taken over; or it is only being started.
            let process = running.then(|| listener.accept().unwrap().0);
            assert!(recorder.helper.is_none());
            recorder.cancel();
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            if let Some(process) = process {
                gone(process);
            }
            ended(&mut recorder);
            // Not kept for the next round.
            recorder.cancel();
        }
        // The second may have come as far as its link.
        listener.set_nonblocking(true).unwrap();
        while let Ok((process, _)) = listener.accept() {
            process.set_nonblocking(false).unwrap();
            gone(process);
        }
    }

    #[test]
    fn a_failed_start_after_a_stop_is_told_once_and_after_a_cancel_not_at_all() {
        let mut recorder = scripted();
        let good = recorder.program.clone();
        let missing = std::env::temp_dir().join("h0x no such folder").join("h0x-voice.exe");
        for cancelled in [false, true] {
            recorder.program = missing.clone();
            recorder.start("model.gguf".into()).unwrap();
            if cancelled {
                recorder.cancel();
            } else {
                recorder.stop();
                assert_eq!(recorder.phase(), Phase::Finishing);
                let Update::Failed { reason, text } = next(&mut recorder) else { panic!("not failed") };
                assert!(reason.contains("is missing") && text.is_empty(), "{reason}: {text}");
            }
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            recorder.program = good.clone();
            // The kept one is gone: this starts another.
            ended(&mut recorder);
            recorder.cancel();
        }
    }

    #[test]
    fn a_program_that_cannot_be_started_is_told_and_no_recording_begins() {
        let missing = std::env::temp_dir().join("h0x no such folder").join("h0x-voice.exe");
        for (program, part) in [(missing, "is missing"), (std::env::temp_dir(), "could not start"), (PathBuf::new(), "Voice typing")] {
            let mut recorder = Recorder::new(program.clone(), &[]);
            for _ in 0..2 {
                // The recording begins at once; the failed start ends it.
                recorder.start("model.gguf".into()).unwrap();
                let Update::Failed { reason: why, text } = next(&mut recorder) else { panic!("started") };
                assert!(why.contains(part) && why.starts_with("Voice typing") && text.is_empty(), "{program:?}: {why}");
                recorder.stop();
                assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
                assert!(recorder.helper.is_none());
            }
        }
    }

    #[test]
    fn a_kept_helper_that_leaves_and_cannot_be_replaced_is_told() {
        let mut recorder = scripted();
        ended(&mut recorder);
        recorder.program = std::env::temp_dir().join("h0x no such folder").join("h0x-voice.exe");
        play(&mut recorder, &["exit"]);
        let Update::Failed { reason, text } = next(&mut recorder) else { panic!("not failed") };
        assert!(reason.contains("is missing") && text.is_empty(), "{reason}: {text}");
        assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
    }

    /// Never past the checks: the program beside the tests could be the real helper.
    #[test]
    fn a_start_without_a_usable_model_says_what_to_do() {
        for chosen in [None, Some(""), Some("no-such-model"), Some("WHISPER-BASE")] {
            let why = super::start(chosen).expect_err("started");
            assert!(why.contains("Settings > Voice"), "{chosen:?}: {why}");
        }
        for model in &MODELS {
            if super::download::state(model) == State::Ready {
                eprintln!("skipped: {} is downloaded here", model.name);
                continue;
            }
            let why = super::start(Some(model.id)).expect_err("started");
            assert!(why.contains(model.name) && why.contains("not downloaded"), "{why}");
        }
        assert_eq!((super::phase(), super::poll()), (Phase::Idle, None));
    }

    #[test]
    fn the_real_helper_turns_a_sound_file_into_text() {
        let get = |name| std::env::var(name).ok();
        let Some((model, wav)) = get("H0X_VOICE_TEST_MODEL").zip(get("H0X_VOICE_TEST_WAV")) else {
            eprintln!("skipped: H0X_VOICE_TEST_MODEL and H0X_VOICE_TEST_WAV are not set");
            return;
        };
        // Tests run from the `deps` folder below the one with the programs.
        let folder = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_owned();
        let program = folder.join(super::helper::program().file_name().unwrap());
        if !program.is_file() {
            eprintln!("skipped: {} is not built", program.display());
            return;
        }
        // Never without --wav: that would open this computer's microphone.
        let args: [&'static str; 2] = ["--wav", wav.leak()];
        let mut recorder = Recorder::new(program, Box::leak(Box::new(args)));
        let mut first = None;
        for _ in 0..2 {
            recorder.start(model.clone().into()).unwrap();
            let mut levels = 0;
            let committed = loop {
                match next(&mut recorder) {
                    Update::Level(level) => levels += i32::from(level > 0.0),
                    Update::Partial { committed, tentative } if format!("{committed} {tentative}").to_lowercase().contains("americans") => break committed,
                    Update::Ready | Update::Partial { .. } => {}
                    end => panic!("ended before it was stopped: {end:?}"),
                }
            };
            assert!(levels > 0, "no level above zero");
            recorder.stop();
            let text = loop {
                match next(&mut recorder) {
                    Update::Level(_) | Update::Partial { .. } => {}
                    Update::Text(text) => break text,
                    failed => panic!("{failed:?}"),
                }
            };
            assert!(text.starts_with(&committed) && text.to_lowercase().contains("my fellow"), "{text}");
            assert_eq!((recorder.phase(), recorder.poll()), (Phase::Idle, None));
            let helper = recorder.helper.as_ref().unwrap().id();
            assert_eq!(*first.get_or_insert(helper), helper, "not the same helper");
        }
        // A model it cannot load: told at once, and the helper is gone.
        recorder.start("no such model.gguf".into()).unwrap();
        let (reason, text) = loop {
            match next(&mut recorder) {
                // The sound goes on while a model loads.
                Update::Level(_) => {}
                Update::Failed { reason, text } => break (reason, text),
                other => panic!("not failed: {other:?}"),
            }
        };
        assert!(reason.contains("no such model.gguf") && text.is_empty(), "{reason}: {text}");
        assert!(recorder.helper.is_none());
    }

    /// Refused with one or more plain sentences.
    fn refusal(keys: &str) -> String {
        let why = super::shortcut(keys).expect_err(keys);
        assert!(why.ends_with('.') && why.split(' ').count() > 3, "{keys:?}: {why}");
        why
    }

    #[test]
    fn a_shortcut_reads_its_modifiers_in_any_order_and_case() {
        let mac = cfg!(target_os = "macos");
        for (keys, words, symbols) in [
            ("ctrl-shift-m", "Ctrl+Shift+M", "⌃⇧M"),
            ("Shift-CTRL-m", "Ctrl+Shift+M", "⌃⇧M"),
            ("  shift-ctrl-m \t", "Ctrl+Shift+M", "⌃⇧M"),
            // An upper-case letter is the letter with Shift.
            ("ctrl-M", "Ctrl+Shift+M", "⌃⇧M"),
            ("cmd-shift-m", "Shift+Super+M", "⇧⌘M"),
            ("SHIFT-Super-m", "Shift+Super+M", "⇧⌘M"),
            ("win-m", "Super+M", "⌘M"),
            ("alt-m", "Alt+M", "⌥M"),
            ("ctrl-shift-é", "Ctrl+Shift+É", "⌃⇧É"),
            ("ctrl-shift--", "Ctrl+Shift+-", "⌃⇧-"),
            ("ctrl-shift-+", "Ctrl+Shift++", "⌃⇧+"),
            ("ctrl-shift-\\", "Ctrl+Shift+\\", "⌃⇧\\"),
            ("ctrl-shift-Space", "Ctrl+Shift+Space", "⌃⇧Space"),
            ("ctrl-alt-pageup", "Ctrl+Alt+Pageup", "⌃⌥Pageup"),
            ("F1", "F1", "F1"),
            ("shift-f24", "Shift+F24", "⇧F24"),
            ("f35", "F35", "F35"),
        ] {
            let stroke = super::shortcut(keys).unwrap_or_else(|e| panic!("{keys:?}: {e}"));
            assert_eq!(super::label(&stroke), if mac { symbols } else { words }, "{keys:?}");
        }
    }

    #[test]
    fn what_is_not_one_key_combination_is_refused_in_a_sentence() {
        for keys in [
            "", " ", "-", "--", "ctrl-", "ctrl--m", "ctrl--shift-m", "-ctrl-m", "ctrl+shift+m", "ctrl shift m",
            "ctrl-shift-m ctrl-shift-m", "ctrl-shift-mm", "ctrl-shift-éé", "f0", "f36", "f256", "shift-f0", "fn-m",
            "cmd", "Ctrl-Alt-Shift", "tab", "shift-enter", "é",
        ] {
            refusal(keys);
        }
        refusal(&format!("ctrl-shift-{}", "m".repeat(100_000)));
        refusal(&"ctrl-".repeat(20_000));
    }

    #[test]
    fn ctrl_alone_and_altgr_are_refused_with_a_character_only() {
        for keys in ["ctrl-c", "ctrl-d", "CTRL-z", "ctrl-[", "ctrl-1", "ctrl-é", "ctrl--", "ctrl-+", "ctrl-space"] {
            assert!(refusal(keys).contains("add Shift"), "{keys}");
        }
        for keys in ["ctrl-shift-c", "ctrl-shift-space", "ctrl-f5", "ctrl-enter", "ctrl-cmd-c"] {
            assert!(super::shortcut(keys).is_ok(), "{keys}");
        }
        for keys in ["ctrl-alt-v", "alt-ctrl-q", "ctrl-alt-shift-v", "ctrl-alt-é", "ctrl-alt-+", "ctrl-alt-cmd-v"] {
            if cfg!(target_os = "macos") {
                assert!(super::shortcut(keys).is_ok(), "{keys}");
            } else {
                assert!(refusal(keys).contains("AltGr"), "{keys}");
            }
        }
        // No character, so not AltGr's.
        for keys in ["ctrl-alt-f8", "ctrl-alt-enter", "ctrl-alt-left"] {
            assert!(super::shortcut(keys).is_ok(), "{keys}");
        }
    }

    // No keyboard has these keys: the shortcut would be shown as fine and never fire.
    #[test]
    fn a_function_key_is_written_with_its_plain_number() {
        for keys in ["f01", "f+8", "ctrl-f008"] {
            refusal(keys);
        }
    }

    // GPUI reads `m-` as the key `-`: voice would be bound to another key than the one written.
    #[test]
    fn a_dash_after_the_key_is_refused_and_not_read_as_the_key() {
        for keys in ["ctrl-shift-m-", "cmd-shift-m-", "f8-"] {
            refusal(keys);
        }
    }

    #[test]
    fn a_shortcut_needs_a_modifier_and_is_shown_as_the_app_shows_keys() {
        let stroke = super::shortcut(super::DEFAULT_SHORTCUT).unwrap();
        assert_eq!(super::label(&stroke), if cfg!(target_os = "macos") { "⇧⌘M" } else { "Ctrl+Shift+M" });
        assert!(super::shortcut("f8").is_ok());
        for bad in ["", "m", "shift-m", "escape", "space", "ctrl", "ctrl-shift", "ctrl-c", "ctrl-k ctrl-m", "ctrl-nonsense"] {
            assert!(super::shortcut(bad).is_err(), "{bad:?}");
        }
    }
}
