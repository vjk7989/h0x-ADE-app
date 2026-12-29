//! The speech engine on its own thread, and one recording's way from audio to
//! text (VADR-25). The main loop never waits for the engine.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;

use transcribe_cpp::{
    Backend, CancelToken, Error, Model, ModelOptions, RunOptions, SessionOptions,
};

use crate::phrases::Phrases;
use crate::protocol::Event;
use crate::tiny::{self, Tiny};

/// Sound in a phrase before the first look at it (1 s).
const FIRST: usize = 16000;
/// New audio since the last run began before another look (0.5 s).
const NEXT: usize = 8000;

pub enum Job {
    Load(String),
    Run(Vec<f32>),
}

pub struct Done {
    pub id: u64,
    /// The words of a run; empty for a load.
    pub result: Result<String, String>,
}

/// The thread that does the engine's jobs, one at a time.
pub struct Engine {
    /// Gone once dropped, which ends the thread.
    jobs: Option<Sender<(u64, Job, CancelToken)>>,
    done: Receiver<Done>,
    thread: Option<JoinHandle<()>>,
    /// The job under way: its number, and what cancels its run.
    running: Option<(u64, CancelToken)>,
    last: u64,
}

impl Default for Engine {
    fn default() -> Self {
        let (jobs, todo) = mpsc::channel::<(u64, Job, CancelToken)>();
        let (tx, done) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            #[cfg(target_os = "macos")]
            qos::raise();
            let mut speech = Speech::default();
            for (id, job, cancel) in todo {
                let result = match job {
                    Job::Load(path) => speech.load(&path).map(|()| String::new()),
                    Job::Run(samples) => speech.transcribe(&samples, &cancel),
                };
                if tx.send(Done { id, result }).is_err() {
                    break;
                }
            }
        });
        Engine {
            jobs: Some(jobs),
            done,
            thread: Some(thread),
            running: None,
            last: 0,
        }
    }
}

impl Engine {
    /// The number of the job under way.
    pub fn running(&self) -> Option<u64> {
        self.running.as_ref().map(|(id, _)| *id)
    }

    /// Hands over the next job; only while none is under way.
    pub fn start(&mut self, job: Job) -> u64 {
        self.last += 1;
        let cancel = CancelToken::new();
        self.running = Some((self.last, cancel.clone()));
        if let Some(jobs) = &self.jobs {
            // A dead thread shows in `poll`.
            let _ = jobs.send((self.last, job, cancel));
        }
        self.last
    }

    /// Asks the run under way to give up. A load goes on.
    pub fn cancel(&self) {
        if let Some((_, cancel)) = &self.running {
            cancel.cancel();
        }
    }

    pub fn poll(&mut self) -> Option<Done> {
        match self.done.try_recv() {
            Ok(done) => {
                self.running = None;
                Some(done)
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => panic!("the speech engine stopped"),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let idle = self.running.is_none();
        self.cancel();
        self.jobs = None;
        // A job under way is not waited for: the process ends with it.
        if idle && let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The model stays loaded from one recording to the next.
#[derive(Default)]
struct Speech {
    loaded: Option<(String, Loaded)>,
}

enum Loaded {
    Cpp(transcribe_cpp::Session),
    Tiny(Box<Tiny>),
}

impl Speech {
    fn load(&mut self, path: &str) -> Result<(), String> {
        if self.loaded.as_ref().is_some_and(|(p, _)| p == path) {
            return Ok(());
        }
        // Free the old model first: two at once would double the memory.
        self.loaded = None;
        if !Path::new(path).is_file() {
            return Err(format!("the speech model file is missing: {path}"));
        }
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        // On a Mac the threads wait for each other: two, at high priority, stall
        // less than four (VADR-27).
        let threads = if cfg!(target_os = "macos") {
            2
        } else {
            cores.min(4)
        };
        if tiny::is_model(path) {
            let model = Tiny::load(path, threads)
                .map_err(|e| format!("the speech model could not be loaded: {e}"))?;
            self.loaded = Some((path.to_owned(), Loaded::Tiny(Box::new(model))));
            return Ok(());
        }
        let failed = |e: Error| format!("the speech model could not be loaded: {e}");
        // Its messages must never reach stdout.
        transcribe_cpp::disable_logging();
        transcribe_cpp::init_backends_default().map_err(failed)?;
        let options = ModelOptions {
            backend: Backend::Cpu,
            ..Default::default()
        };
        let options_session = SessionOptions {
            n_threads: threads as i32,
            ..Default::default()
        };
        let model = Model::load_with(path, &options).map_err(failed)?;
        let session = model.session_with(&options_session).map_err(failed)?;
        self.loaded = Some((path.to_owned(), Loaded::Cpp(session)));
        Ok(())
    }

    fn transcribe(&mut self, samples: &[f32], cancel: &CancelToken) -> Result<String, String> {
        let (_, loaded) = self.loaded.as_mut().ok_or("no speech model is loaded")?;
        let session = match loaded {
            Loaded::Cpp(session) => session,
            Loaded::Tiny(model) => return model.transcribe(samples, cancel),
        };
        session.set_cancel_token(cancel);
        match session.run(samples, &RunOptions::default()) {
            Ok(result) => Ok(result.text),
            Err(Error::OutputTruncated { partial, .. })
            | Err(Error::OutputRepetition { partial, .. }) => {
                Ok(partial.map(|p| p.text).unwrap_or_default())
            }
            // Nobody wants a cancelled run's words.
            Err(Error::Aborted { .. }) => Ok(String::new()),
            Err(e) => Err(format!("speech could not be turned into text: {e}")),
        }
    }
}

/// A busy Mac holds up threads of ordinary priority for seconds. The engine's
/// thread raises its own; ggml makes new ones for each run, which do not inherit
/// it and which it gives no say in.
#[cfg(target_os = "macos")]
mod qos {
    use std::ffi::{c_char, c_int, c_uint, c_void};

    const USER_INTERACTIVE: c_uint = 0x21;

    /// `pthread_attr_t`: 64 bytes.
    #[repr(C)]
    pub struct Attr([u64; 8]);

    type Start = extern "C" fn(*mut c_void) -> *mut c_void;
    type Create = unsafe extern "C" fn(*mut usize, *const Attr, Start, *mut c_void) -> c_int;

    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: c_uint, priority: c_int) -> c_int;
        fn pthread_attr_init(attr: *mut Attr) -> c_int;
        fn pthread_attr_set_qos_class_np(attr: *mut Attr, class: c_uint, priority: c_int) -> c_int;
        fn pthread_attr_destroy(attr: *mut Attr) -> c_int;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub fn raise() {
        // SAFETY: changes only the calling thread; a refusal leaves it as it was.
        unsafe { pthread_set_qos_class_self_np(USER_INTERACTIVE, 0) };
    }

    /// Takes the place of the system's for the code linked into this program, so
    /// for ggml's: a thread asked for without attributes gets the priority. Rust's
    /// own threads and the system's libraries are not touched.
    #[unsafe(no_mangle)]
    unsafe extern "C" fn pthread_create(
        thread: *mut usize,
        attr: *const Attr,
        start: Start,
        arg: *mut c_void,
    ) -> c_int {
        // SAFETY: the next `pthread_create` after this one is the system's, of
        // this type; the caller's arguments go on as they came, and `own` lives
        // until the thread is made.
        unsafe {
            let next = dlsym(-1_isize as *mut c_void, c"pthread_create".as_ptr());
            let next: Create = std::mem::transmute(next);
            if !attr.is_null() {
                return next(thread, attr, start, arg);
            }
            let mut own = Attr([0; 8]);
            pthread_attr_init(&mut own);
            pthread_attr_set_qos_class_np(&mut own, USER_INTERACTIVE, 0);
            let made = next(thread, &own, start, arg);
            pthread_attr_destroy(&mut own);
            made
        }
    }
}

/// A finished phrase whose text is not committed yet.
struct Phrase {
    audio: Vec<f32>,
    /// Set when the run ahead already gave its text.
    text: Option<String>,
}

/// What the job under way is for.
#[derive(Clone, Copy, PartialEq)]
enum Running {
    Load,
    /// The oldest finished phrase. Never cancelled.
    Final,
    Look,
    /// The open phrase, run at a short pause in case it ends there.
    Ahead,
    /// A look that is no longer wanted.
    Stale,
}

/// The run ahead made since the last sound.
struct Ahead {
    /// `Phrases::sounds` when it began.
    sounds: usize,
    /// The samples of the phrase up to the last sound then.
    end: usize,
    text: Option<String>,
}

/// What has been looked at and shown of the open phrase.
#[derive(Default)]
struct Open {
    /// The words of the last look; None before the first.
    looked: Option<Vec<String>>,
    /// Never shrinks; two looks that agree may correct a word.
    shown: Vec<String>,
    ahead: Option<Ahead>,
}

#[derive(Default)]
pub struct Session {
    phrases: Phrases,
    /// The model still to be asked for.
    model: Option<String>,
    pending: VecDeque<Phrase>,
    committed: String,
    open: Open,
    running: Option<Running>,
    /// Samples pushed, and that number when the last run began.
    heard: usize,
    ran_at: usize,
    /// Told to stop: the audio's tail may still come, but no more looks.
    closing: bool,
    stopping: bool,
    events: VecDeque<Event>,
}

/// Whether two words are the same but for case and punctuation.
fn same(a: &str, b: &str) -> bool {
    let plain = |word: &str| -> String {
        let letters = word.chars().filter(|c| c.is_alphanumeric());
        letters.flat_map(char::to_lowercase).collect()
    };
    plain(a) == plain(b)
}

/// How many words two texts agree on from the start.
fn agreed(a: &[String], b: &[String]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| same(a, b)).count()
}

impl Session {
    pub fn new() -> Self {
        Session::default()
    }

    /// The recording's text waits for this model.
    pub fn load(&mut self, path: String) {
        // The file's name, from a Windows or a Unix path.
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        self.phrases.faint = ["moonshine-", "cohere-transcribe-"]
            .iter()
            .any(|family| name.starts_with(family))
            // TinyASR hears it too, and has its own speech detector.
            || tiny::is_model(name);
        self.model = Some(path);
    }

    pub fn push(&mut self, samples: &[f32]) {
        self.heard += samples.len();
        for audio in self.phrases.push(samples) {
            let sounds = self.phrases.sounds();
            self.end(audio, sounds, true);
        }
        // A look begun before the pause cannot hold its end: the run ahead is due.
        if self.phrases.paused() {
            self.drop_overtaken();
        }
    }

    /// A stop was asked for: a look under way is for nothing now.
    pub fn close(&mut self) {
        self.closing = true;
        self.drop_overtaken();
    }

    /// Drops a look, also a run ahead which sound has made into one.
    fn drop_overtaken(&mut self) {
        let sounds = self.phrases.sounds();
        let overtaken = self.open.ahead.as_ref().is_some_and(|a| a.sounds != sounds);
        if self.running == Some(Running::Look)
            || (overtaken && self.running == Some(Running::Ahead))
        {
            self.running = Some(Running::Stale);
        }
    }

    /// No more audio: what is left gets its last run.
    pub fn stop(&mut self) {
        self.stopping = true;
        let (sounds, quiet) = (self.phrases.sounds(), self.phrases.ends_quiet());
        match std::mem::take(&mut self.phrases).finish() {
            Some(audio) => self.end(audio, sounds, quiet),
            None => self.drop_look(),
        }
    }

    /// The open phrase is finished. The run ahead gives its text if only quiet
    /// followed it; else it has to be run.
    fn end(&mut self, audio: Vec<f32>, sounds: usize, quiet: bool) {
        let ahead = std::mem::take(&mut self.open).ahead;
        let ahead = ahead.filter(|a| quiet && a.sounds == sounds && audio.len() >= a.end);
        let mut text = None;
        match ahead {
            Some(Ahead { text: Some(t), .. }) => text = Some(t),
            // Still under way: it is this phrase's last run now.
            Some(_) if self.running == Some(Running::Ahead) => self.running = Some(Running::Final),
            _ => {}
        }
        self.drop_look();
        self.pending.push_back(Phrase { audio, text });
    }

    fn drop_look(&mut self) {
        if matches!(self.running, Some(Running::Look | Running::Ahead)) {
            self.running = Some(Running::Stale);
        }
    }

    /// Whether the run under way is to be cancelled.
    pub fn cancels(&self) -> bool {
        self.running == Some(Running::Stale)
    }

    /// What the engine should do next, asked only while it is free.
    pub fn job(&mut self) -> Option<Job> {
        if let Some(path) = self.model.take() {
            self.running = Some(Running::Load);
            return Some(Job::Load(path));
        }
        self.advance();
        let (running, audio) = if let Some(phrase) = self.pending.front() {
            (Running::Final, phrase.audio.clone())
        } else if self.stopping {
            return None;
        } else {
            let open = self.phrases.open()?;
            let sounds = self.phrases.sounds();
            let made = self.open.ahead.as_ref().is_some_and(|a| a.sounds == sounds);
            if made {
                return None;
            }
            if self.phrases.paused() {
                let end = self.phrases.sound_end();
                self.open.ahead = Some(Ahead {
                    sounds,
                    end,
                    text: None,
                });
                (Running::Ahead, open.to_vec())
            } else if self.closing {
                return None;
            } else {
                let due = match self.open.looked {
                    None => self.phrases.sounding() >= FIRST,
                    Some(_) => self.heard - self.ran_at >= NEXT,
                };
                if !due {
                    return None;
                }
                (Running::Look, open.to_vec())
            }
        };
        self.running = Some(running);
        self.ran_at = self.heard;
        Some(Job::Run(audio))
    }

    /// The end of the job `job` gave. An error is a model that would not load.
    pub fn done(&mut self, result: Result<String, String>) -> Result<(), String> {
        let Some(running) = self.running.take() else {
            return Ok(());
        };
        match running {
            Running::Load => {
                result?;
                self.events.push_back(Event::Ready);
                return Ok(());
            }
            Running::Stale => return Ok(()),
            _ => {}
        }
        let text = match result {
            Ok(text) => text,
            Err(reason) => {
                // The run costs only its own phrase, or its own look.
                if running == Running::Final {
                    self.pending.pop_front();
                } else {
                    // Not at once again: the next look waits like any other.
                    self.open.looked.get_or_insert_default();
                }
                self.events.push_back(Event::Error {
                    reason,
                    ended: false,
                    fault: None,
                });
                return Ok(());
            }
        };
        if running == Running::Final {
            self.pending.pop_front();
            self.commit(&text);
            return Ok(());
        }
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        let sounds = self.phrases.sounds();
        let ahead = self.open.ahead.as_mut().filter(|a| a.sounds == sounds);
        // How many of the words can be trusted.
        let sure = match ahead {
            // Only quiet since: all of them.
            Some(ahead) if running == Running::Ahead => {
                ahead.text = Some(text);
                words.len()
            }
            _ => match &self.open.looked {
                // The newest word of a first look is often wrong.
                None => words.len().saturating_sub(1),
                Some(before) => agreed(before, &words),
            },
        };
        // As many sure words as shown, or more: newer spellings and corrections.
        if sure >= self.open.shown.len() {
            self.open.shown = words[..sure].to_vec();
        }
        self.open.looked = Some(words);
        let tentative = self.open.shown.join(" ");
        self.events.push_back(self.partial(tentative));
        Ok(())
    }

    fn commit(&mut self, text: &str) {
        let text = text.trim();
        if !text.is_empty() {
            if !self.committed.is_empty() {
                self.committed.push(' ');
            }
            self.committed.push_str(text);
        }
        // While stopping, the final text says it all.
        if !self.stopping {
            self.events.push_back(self.partial(String::new()));
        }
    }

    /// Takes in what needs no run: texts already there, and the end.
    pub fn advance(&mut self) {
        while self.running != Some(Running::Final)
            && let Some(Phrase { text: Some(_), .. }) = self.pending.front()
        {
            let text = self.pending.pop_front().and_then(|p| p.text);
            self.commit(&text.unwrap_or_default());
        }
        let loading = self.model.is_some() || self.running == Some(Running::Load);
        if self.stopping && self.pending.is_empty() && !loading {
            let text = self.committed.clone();
            self.events.push_back(Event::Final { text });
        }
    }

    /// The next thing to say. A `Final` ends the recording.
    pub fn event(&mut self) -> Option<Event> {
        self.events.pop_front()
    }

    fn partial(&self, tentative: String) -> Event {
        Event::Partial {
            committed: self.committed.clone(),
            tentative,
        }
    }

    /// At most one run, done here and now.
    #[cfg(test)]
    pub fn step(
        &mut self,
        mut transcribe: impl FnMut(&[f32]) -> Result<String, String>,
    ) -> Result<Option<Event>, String> {
        if self.events.is_empty()
            && let Some(Job::Run(audio)) = self.job()
        {
            self.done(transcribe(&audio))?;
        }
        if self.events.is_empty() {
            self.advance();
        }
        match self.event() {
            Some(Event::Error { reason, .. }) => Err(reason),
            event => Ok(event),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::phrases::PAUSE;

    fn partial(committed: &str, tentative: &str) -> Option<Event> {
        Some(Event::Partial {
            committed: committed.into(),
            tentative: tentative.into(),
        })
    }

    fn final_text(text: &str) -> Option<Event> {
        Some(Event::Final { text: text.into() })
    }

    /// Frames of 0.1 s of sound, or of silence.
    fn tone(frames: usize) -> Vec<f32> {
        vec![0.1; frames * 1600]
    }

    fn silence(frames: usize) -> Vec<f32> {
        vec![0.0; frames * 1600]
    }

    /// The audio of the run the session asks for.
    fn run(s: &mut Session) -> Vec<f32> {
        match s.job() {
            Some(Job::Run(audio)) => audio,
            _ => panic!("no run"),
        }
    }

    /// The session asks for a run, which hears `text`: what it says then.
    fn hears(s: &mut Session, text: &str) -> Option<Event> {
        run(s);
        s.done(Ok(text.into())).unwrap();
        s.event()
    }

    fn idle(s: &mut Session) {
        assert!(s.job().is_none());
        assert_eq!(s.event(), None);
    }

    #[test]
    fn words_show_live_then_commit() {
        let mut s = Session::new();
        s.push(&tone(30));
        assert_eq!(hears(&mut s, " one two"), partial("", "one"));
        s.push(&silence(PAUSE));
        assert_eq!(hears(&mut s, "One two."), partial("One two.", ""));
        s.push(&tone(5));
        s.stop();
        assert_eq!(hears(&mut s, "Three."), None);
        s.advance();
        assert_eq!(s.event(), final_text("One two. Three."));
    }

    #[test]
    fn silence_never_reaches_the_engine() {
        let mut s = Session::new();
        s.push(&silence(100));
        idle(&mut s);
        s.stop();
        let end = s.step(|_| panic!("ran on silence"));
        assert_eq!(end, Ok(final_text("")));
    }

    #[test]
    fn the_first_look_waits_for_a_second_of_sound_and_drops_the_newest_word() {
        let mut s = Session::new();
        s.push(&silence(5));
        s.push(&tone(9));
        idle(&mut s);
        s.push(&tone(1));
        assert_eq!(hears(&mut s, "ask"), partial("", ""));
    }

    #[test]
    fn later_looks_come_each_half_second_and_add_what_agrees() {
        let mut s = Session::new();
        s.push(&tone(10));
        assert_eq!(hears(&mut s, "Ask not wat"), partial("", "Ask not"));
        s.push(&tone(4));
        idle(&mut s);
        s.push(&tone(1));
        // Case and punctuation do not count, and the newer spelling shows.
        assert_eq!(hears(&mut s, "ask, not what your"), partial("", "ask, not"));
        s.push(&tone(5));
        assert_eq!(
            hears(&mut s, "Ask not what your country"),
            partial("", "Ask not what your")
        );
    }

    #[test]
    fn the_half_second_counts_from_when_the_last_run_began() {
        let mut s = Session::new();
        s.push(&tone(10));
        run(&mut s);
        // It came in while the engine was busy: the next look is due at once.
        s.push(&tone(5));
        s.done(Ok("a b".into())).unwrap();
        s.event();
        assert_eq!(run(&mut s).len(), 15 * 1600, "the whole open phrase");
    }

    #[test]
    fn two_looks_that_agree_correct_a_shown_word_and_one_does_not() {
        let mut s = Session::new();
        let mut look = |text: &str| {
            s.push(&tone(10));
            hears(&mut s, text)
        };
        assert_eq!(look("the cat sat on"), partial("", "the cat sat"));
        assert_eq!(look("the bat sat on"), partial("", "the cat sat"), "one");
        assert_eq!(look("the bat sat on a"), partial("", "the bat sat on"));
        // Fewer words than are shown, however often, correct nothing.
        for text in ["a hat", "a hat", "a hat"] {
            assert_eq!(look(text), partial("", "the bat sat on"), "{text}");
        }
    }

    #[test]
    fn the_run_at_a_pause_corrects_unless_it_has_fewer_words() {
        for (ahead, shown) in [("one two", "one two"), ("won", "one too")] {
            let mut s = Session::new();
            s.push(&tone(10));
            assert_eq!(hears(&mut s, "one too three"), partial("", "one too"));
            s.push(&silence(3));
            assert_eq!(hears(&mut s, ahead), partial("", shown), "{ahead}");
            // Its text is the phrase's all the same.
            s.stop();
            s.advance();
            assert_eq!(s.event(), final_text(ahead));
        }
    }

    #[test]
    fn a_look_is_cancelled_for_a_finished_phrase_and_for_a_stop() {
        for stop in [false, true] {
            let mut s = Session::new();
            s.push(&tone(30));
            run(&mut s);
            assert!(!s.cancels());
            if stop {
                s.stop();
            } else {
                s.push(&silence(PAUSE));
            }
            assert!(s.cancels());
            // Thrown away, though it finished.
            s.done(Ok("late".into())).unwrap();
            assert_eq!(s.event(), None);
            run(&mut s);
            s.push(&tone(1));
            s.stop();
            assert!(!s.cancels(), "a last run is not cancelled");
        }

        // Already at the stop, while the audio's tail is still coming.
        let mut s = Session::new();
        s.push(&tone(30));
        run(&mut s);
        s.close();
        assert!(s.cancels());
        s.done(Ok("late".into())).unwrap();
        s.push(&tone(30));
        idle(&mut s);
    }

    #[test]
    fn the_run_at_a_short_pause_is_the_last_one_if_only_quiet_follows() {
        for stop in [false, true] {
            let mut s = Session::new();
            s.push(&tone(30));
            s.push(&silence(3));
            assert_eq!(hears(&mut s, "One two."), partial("", "One two."));
            s.push(&silence(2));
            idle(&mut s);
            if stop {
                s.stop();
                s.advance();
                assert_eq!(s.event(), final_text("One two."));
            } else {
                s.push(&silence(PAUSE - 5));
                s.advance();
                assert_eq!(s.event(), partial("One two.", ""));
            }
        }
    }

    #[test]
    fn a_run_ahead_under_way_is_waited_for_at_the_phrases_end() {
        for stop in [false, true] {
            let mut s = Session::new();
            s.push(&tone(30));
            s.push(&silence(3));
            run(&mut s);
            if stop {
                s.stop();
            } else {
                s.push(&silence(PAUSE - 3));
            }
            assert!(!s.cancels());
            s.advance();
            assert_eq!(s.event(), None);
            s.done(Ok("One.".into())).unwrap();
            if stop {
                s.advance();
                assert_eq!(s.event(), final_text("One."));
            } else {
                assert_eq!(s.event(), partial("One.", ""));
                idle(&mut s);
            }
        }
    }

    #[test]
    fn sound_after_a_run_ahead_makes_it_an_ordinary_look() {
        let mut s = Session::new();
        s.push(&tone(10));
        s.push(&silence(3));
        run(&mut s);
        s.push(&tone(2));
        s.done(Ok("one two".into())).unwrap();
        assert_eq!(s.event(), partial("", "one"));
        s.stop();
        assert_eq!(run(&mut s).len(), 15 * 1600, "it is run again");

        // And one that had finished is not the phrase's text either.
        let mut s = Session::new();
        s.push(&tone(10));
        s.push(&silence(3));
        hears(&mut s, "one two");
        s.push(&tone(2));
        s.stop();
        run(&mut s);
    }

    #[test]
    fn the_model_is_asked_for_first_and_the_text_waits_for_it() {
        let mut s = Session::new();
        s.load("model".into());
        s.push(&tone(30));
        assert!(matches!(s.job(), Some(Job::Load(path)) if path == "model"));
        s.stop();
        s.advance();
        assert!(!s.cancels());
        assert_eq!(s.event(), None);
        s.done(Ok(String::new())).unwrap();
        assert_eq!(s.event(), Some(Event::Ready));
        assert_eq!(hears(&mut s, "One."), None);
        s.advance();
        assert_eq!(s.event(), final_text("One."));

        let mut s = Session::new();
        s.load("model".into());
        s.job();
        assert_eq!(s.done(Err("broken".into())), Err("broken".into()));
    }

    #[test]
    fn the_models_file_name_decides_whether_very_quiet_speech_is_heard() {
        // The phrases of 1 s of very quiet speech in a silent room.
        let phrases = |path: Option<&str>| {
            let mut s = Session::new();
            if let Some(path) = path {
                s.load(path.into());
            }
            s.push(&[0.00003; 1600 * 10]);
            s.push(&[0.001; 1600 * 10]);
            s.stop();
            s.pending.len()
        };
        for path in [
            "moonshine-streaming-tiny-Q8_0.gguf",
            "/home/me/voice/models/moonshine-streaming-small-Q8_0.gguf",
            r"C:\Users\Zoë 语音\voice\models\cohere-transcribe-2.0-nano-Q8_0.gguf",
            r"C:\Users\me/voice/models\moonshine-streaming-medium-Q8_0.gguf",
            r"\\server\share\whisper-old/cohere-transcribe-2.0-nano-Q8_0.gguf",
            "en-es-it-pt.tzf.gz",
            "/home/me/voice/models/ta-te-kn-ml.tzf.gz",
            r"C:\Users\Zoë 语音\voice\models\hi-mr-ur.tzf.gz",
        ] {
            assert_eq!(phrases(Some(path)), 1, "{path}");
        }
        assert_eq!(phrases(None), 0, "no model");
        for path in [
            "/home/me/voice/models/whisper-base-Q8_0.gguf",
            r"C:\voice\models\parakeet-tdt-0.6b-v3-Q8_0.gguf",
            // The prefix only in a folder's name, or not at the start.
            "/models/moonshine-tiny/whisper-base-Q8_0.gguf",
            r"C:\cohere-transcribe-2\parakeet.gguf",
            r"C:\models\moonshine-tiny\",
            "/models/my-moonshine-tiny.gguf",
            // The ending only in a folder's name, or not at the end.
            r"C:\models\hi-mr-ur.tzf.gz\whisper-base-Q8_0.gguf",
            "/models/hi-mr-ur.tzf.gz/",
            "/models/hi-mr-ur.tzf.gz.part",
            "/models/hi-mr-ur.tzf",
            // Odd names.
            "",
            "/",
            r"\",
            "moonshine",
            "cohere-transcribe",
            "语音.gguf",
        ] {
            assert_eq!(phrases(Some(path)), 0, "{path:?}");
        }
    }

    /// Three phrases of 3 s and more, each ended by a pause.
    fn three_phrases() -> Session {
        let mut s = Session::new();
        for _ in 0..3 {
            s.push(&tone(30));
            s.push(&silence(PAUSE));
        }
        assert_eq!(s.pending.len(), 3);
        s
    }

    #[test]
    fn stop_with_phrases_waiting_gives_one_final_with_all_of_them() {
        let mut s = three_phrases();
        s.push(&tone(10));
        s.stop();
        for text in [" One.\n", "  ", ""] {
            assert_eq!(s.step(|_| Ok(text.into())), Ok(None));
        }
        let end = s.step(|_| Ok("Four.".into()));
        assert_eq!(end, Ok(final_text("One. Four.")));
    }

    #[test]
    fn an_engine_error_costs_only_its_own_phrase() {
        let mut s = three_phrases();
        assert_eq!(s.step(|_| Ok("One.".into())), Ok(partial("One.", "")));
        assert_eq!(s.step(|_| Err("broke".into())), Err("broke".into()));
        assert_eq!(
            s.step(|_| Ok("Three.".into())),
            Ok(partial("One. Three.", ""))
        );

        // A failed live run is not tried again at once, and its phrase still gets its last run.
        s.push(&tone(10));
        assert_eq!(s.step(|_| Err("live".into())), Err("live".into()));
        assert_eq!(s.step(|_| panic!("ran again")), Ok(None));
        s.stop();
        assert_eq!(s.step(|_| Err("last".into())), Err("last".into()));
        let end = s.step(|_| panic!("nothing left to run"));
        assert_eq!(end, Ok(final_text("One. Three.")));
    }

    #[test]
    fn a_run_ahead_is_not_the_text_of_a_phrase_cut_before_its_end() {
        let mut s = Session::new();
        s.push(&tone(60));
        s.push(&silence(2));
        s.push(&tone(33));
        s.push(&silence(3));
        hears(&mut s, "one two");
        // At 10 s the phrase is cut at its first quiet frame, before "two".
        s.push(&silence(2));
        s.stop();
        assert_eq!(run(&mut s).len(), 60 * 1600);
        s.done(Ok("one".into())).unwrap();
        assert_eq!(run(&mut s).len(), 40 * 1600);
        s.done(Ok("two".into())).unwrap();
        s.advance();
        assert_eq!(s.event(), final_text("one two"));
    }

    #[test]
    fn a_word_begun_just_before_the_stop_is_run_though_the_pause_before_it_was() {
        let mut s = Session::new();
        s.push(&tone(30));
        s.push(&silence(3));
        hears(&mut s, "one");
        // Less than a frame, so not counted as sound yet.
        s.push(&tone(1)[..800]);
        s.stop();
        assert_eq!(hears(&mut s, "one two"), None);
        s.advance();
        assert_eq!(s.event(), final_text("one two"));
    }

    #[test]
    fn a_run_ahead_overtaken_by_sound_is_cancelled_when_its_phrase_ends() {
        for stop in [false, true] {
            let mut s = Session::new();
            s.push(&tone(30));
            s.push(&silence(3));
            run(&mut s);
            s.push(&tone(2));
            assert!(!s.cancels(), "an ordinary look now");
            if stop {
                s.stop();
            } else {
                s.push(&silence(PAUSE));
            }
            assert!(s.cancels());
            s.done(Ok("late".into())).unwrap();
            assert_eq!(s.event(), None);
            run(&mut s);
        }
    }

    #[test]
    fn a_run_ahead_that_fails_leaves_the_phrase_its_last_run() {
        for ended in [false, true] {
            let mut s = Session::new();
            s.push(&tone(30));
            s.push(&silence(3));
            run(&mut s);
            // It fails before the phrase has ended, or as its last run.
            if ended {
                s.stop();
            }
            s.done(Err("broke".into())).unwrap();
            assert!(matches!(s.event(), Some(Event::Error { ended: false, .. })));
            if !ended {
                s.push(&silence(1));
                idle(&mut s);
                s.stop();
                assert_eq!(hears(&mut s, "one"), None);
            }
            s.advance();
            assert_eq!(s.event(), final_text(if ended { "" } else { "one" }));
        }
    }

    /// The words of made-up speech, in which each frame of sound is a word of its own.
    fn read(audio: &[f32]) -> String {
        let words = audio.chunks(1600).filter(|frame| frame[0] > 0.0);
        let words: Vec<_> = words
            .map(|frame| format!("w{}", frame[0] * 4096.0))
            .collect();
        words.join(" ")
    }

    #[test]
    fn a_pause_cancels_a_look_so_that_the_run_ahead_starts() {
        let mut s = Session::new();
        s.push(&tone(10));
        assert_eq!(hears(&mut s, "one two"), partial("", "one"));
        s.push(&tone(5));
        run(&mut s);
        s.push(&silence(1));
        assert!(!s.cancels(), "0.1 s is no pause");
        s.push(&silence(1));
        assert!(s.cancels());
        s.done(Ok("late words here".into())).unwrap();
        assert_eq!(s.event(), None);
        assert_eq!(s.open.looked.as_deref().map(<[String]>::len), Some(2));
        assert_eq!(s.open.shown, ["one"]);
        assert_eq!(run(&mut s).len(), 17 * 1600);
        // The run ahead itself goes on.
        s.push(&silence(1));
        assert!(!s.cancels());
        assert!(matches!(s.running, Some(Running::Ahead)));
    }

    #[test]
    fn an_overtaken_run_ahead_is_cancelled_at_the_next_pause_and_at_a_close() {
        for close in [false, true] {
            let mut s = Session::new();
            s.push(&tone(10));
            s.push(&silence(2));
            run(&mut s);
            if close {
                // Nothing came after it: it may still be the phrase's text.
                s.close();
                assert!(!s.cancels());
            }
            s.push(&tone(2));
            assert!(!s.cancels());
            if close {
                s.close();
            } else {
                s.push(&silence(2));
            }
            assert!(s.cancels());
        }
    }

    // As the main loop plays it, with an engine as slow as chance has it.
    #[test]
    fn whatever_the_timing_all_words_come_once_in_order_and_shown_ones_never_get_fewer() {
        for seed in 0..150_u64 {
            let mut state = seed;
            // SplitMix64.
            let mut chance = move |below: usize| {
                state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
                let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                ((z ^ (z >> 31)) % below as u64) as usize
            };
            let (mut sound, mut word) = (Vec::new(), 400);
            for _ in 0..2 + chance(7) {
                let longest = if chance(4) == 0 { 130 } else { 25 };
                for _ in 0..1 + chance(longest) {
                    word += 1;
                    sound.extend([word as f32 / 4096.0; 1600]);
                }
                sound.extend(silence(chance(9)));
            }
            sound.truncate(sound.len() - chance(1600));
            let mut phrases = Phrases::default();
            let mut all = phrases.push(&sound);
            all.extend(phrases.finish());
            let all = all.iter().map(|audio| read(audio)).collect::<Vec<_>>();
            let all = all.join(" ");

            let mut s = Session::new();
            s.load("model".into());
            let slowest = [1, 4, 15, 60][chance(4)];
            let (mut rest, mut told) = (&sound[..], false);
            // The job under way: how long it still takes, and what it gives.
            let mut busy: Option<(usize, String)> = None;
            let (mut ready, mut before, mut count) = (false, String::new(), 0);
            let end = 'recording: loop {
                let most = if chance(20) == 0 { 50_000 } else { 3_000 };
                let (now, later) = rest.split_at((1 + chance(most)).min(rest.len()));
                rest = later;
                s.push(now);
                if !told && rest.len() < 8000 {
                    // The last of the sound comes after the stop was asked for.
                    s.close();
                    told = true;
                } else if rest.is_empty() && !s.stopping {
                    s.stop();
                }
                if let Some((_, text)) = busy.take_if(|(left, _)| *left == 0) {
                    // Only what is no phrase's last run fails: that would cost words.
                    let fails = !matches!(s.running, Some(Running::Load | Running::Final));
                    let result = if fails && chance(8) == 0 {
                        Err("broke".into())
                    } else {
                        Ok(text)
                    };
                    s.done(result).unwrap();
                } else if let Some((left, text)) = &mut busy {
                    *left -= 1;
                    if s.cancels() {
                        (*left, *text) = (0, "late".into());
                    }
                    s.advance();
                } else if let Some(job) = s.job() {
                    let mut text = String::new();
                    if let Job::Run(audio) = job {
                        text = read(&audio);
                        // A look may get words wrong, or miss the last ones.
                        if s.running == Some(Running::Look) && chance(3) == 0 {
                            let words: Vec<_> = text.split(' ').collect();
                            text = words[..chance(words.len())].join(" ") + " wrong";
                        }
                    }
                    busy = Some((chance(slowest), text));
                }
                while let Some(event) = s.event() {
                    match event {
                        Event::Ready => assert!(!std::mem::replace(&mut ready, true), "{seed}"),
                        Event::Partial {
                            committed,
                            tentative,
                        } => {
                            assert!(ready && all.starts_with(&committed), "{seed}: {committed}");
                            let shown = tentative.split_whitespace().count();
                            if committed == before {
                                assert!(shown >= count, "{seed}: fewer words: {tentative}");
                            }
                            assert!(committed.starts_with(&before), "{seed}: {committed}");
                            (before, count) = (committed, shown);
                        }
                        Event::Final { text } => break 'recording text,
                        Event::Error { ended, .. } => assert!(!ended),
                        event => panic!("{event:?}"),
                    }
                }
            };
            assert!(ready && end == all, "{seed}: {end}; not {all}");
        }
    }
}
