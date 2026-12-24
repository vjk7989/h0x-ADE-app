//! The speech engine, and one recording's way from audio to text.

use std::collections::VecDeque;
use std::path::Path;
use std::time::{Duration, Instant};

use transcribe_cpp::{Backend, Error, Model, ModelOptions, RunOptions, SessionOptions};

use crate::phrases::Phrases;
use crate::protocol::Event;

/// A run slower than this ends the live words for the rest of the recording.
const SLOW: Duration = Duration::from_secs(1);
/// New audio needed before the open phrase is run again (1 s).
const STEP: usize = 16000;

/// The model stays loaded from one recording to the next.
#[derive(Default)]
pub struct Engine {
    loaded: Option<(String, transcribe_cpp::Session)>,
}

impl Engine {
    pub fn load(&mut self, path: &str) -> Result<(), String> {
        if self.loaded.as_ref().is_some_and(|(p, _)| p == path) {
            return Ok(());
        }
        // Free the old model first: two at once would double the memory.
        self.loaded = None;
        if !Path::new(path).is_file() {
            return Err(format!("the speech model file is missing: {path}"));
        }
        let failed = |e: Error| format!("the speech model could not be loaded: {e}");
        // Its messages must never reach stdout.
        transcribe_cpp::disable_logging();
        transcribe_cpp::init_backends_default().map_err(failed)?;
        let options = ModelOptions {
            backend: Backend::Cpu,
            ..Default::default()
        };
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        let options_session = SessionOptions {
            n_threads: cores.min(4) as i32,
            ..Default::default()
        };
        let model = Model::load_with(path, &options).map_err(failed)?;
        let session = model.session_with(&options_session).map_err(failed)?;
        self.loaded = Some((path.to_owned(), session));
        Ok(())
    }

    pub fn transcribe(&mut self, samples: &[f32]) -> Result<String, String> {
        let (_, session) = self.loaded.as_mut().ok_or("no speech model is loaded")?;
        match session.run(samples, &RunOptions::default()) {
            Ok(result) => Ok(result.text),
            Err(Error::OutputTruncated { partial, .. })
            | Err(Error::OutputRepetition { partial, .. }) => {
                Ok(partial.map(|p| p.text).unwrap_or_default())
            }
            Err(e) => Err(format!("speech could not be turned into text: {e}")),
        }
    }
}

pub struct Session {
    phrases: Phrases,
    /// Finished phrases waiting for their last run.
    pending: VecDeque<Vec<f32>>,
    committed: String,
    /// Length of the open phrase at its last run.
    ran: usize,
    rest_until: Instant,
    /// Set by a slow run: words then show a phrase at a time.
    slow: bool,
    stopping: bool,
}

impl Session {
    pub fn new() -> Self {
        Session {
            phrases: Phrases::default(),
            pending: VecDeque::new(),
            committed: String::new(),
            ran: 0,
            rest_until: Instant::now(),
            slow: false,
            stopping: false,
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        let done = self.phrases.push(samples);
        if !done.is_empty() {
            self.ran = 0;
            self.pending.extend(done);
        }
    }

    /// No more audio: what is left gets its last run.
    pub fn stop(&mut self) {
        self.stopping = true;
        self.pending
            .extend(std::mem::take(&mut self.phrases).finish());
    }

    pub fn stopping(&self) -> bool {
        self.stopping
    }

    /// Whether `step` has work that must not wait for more audio.
    pub fn busy(&self) -> bool {
        self.stopping || !self.pending.is_empty()
    }

    /// At most one engine run. A `Final` event ends the recording.
    pub fn step(
        &mut self,
        mut transcribe: impl FnMut(&[f32]) -> Result<String, String>,
    ) -> Result<Option<Event>, String> {
        if let Some(phrase) = self.pending.pop_front() {
            let text = self.run(&phrase, &mut transcribe)?;
            let text = text.trim();
            if !text.is_empty() {
                if !self.committed.is_empty() {
                    self.committed.push(' ');
                }
                self.committed.push_str(text);
            }
            if !self.stopping {
                return Ok(Some(self.partial(String::new())));
            }
        }
        if self.stopping {
            return Ok(self.pending.is_empty().then(|| Event::Final {
                text: self.committed.clone(),
            }));
        }
        let Some(open) = self.phrases.open() else {
            return Ok(None);
        };
        if self.slow || open.len() < self.ran + STEP || Instant::now() < self.rest_until {
            return Ok(None);
        }
        let open = open.to_vec();
        self.ran = open.len();
        let text = self.run(&open, &mut transcribe)?;
        Ok(Some(self.partial(text.trim().to_owned())))
    }

    /// Runs the engine.
    fn run(
        &mut self,
        samples: &[f32],
        transcribe: impl FnOnce(&[f32]) -> Result<String, String>,
    ) -> Result<String, String> {
        let start = Instant::now();
        let text = transcribe(samples);
        self.took(start.elapsed());
        text
    }

    /// The engine rests as long as its run took.
    fn took(&mut self, run: Duration) {
        self.rest_until = Instant::now() + run;
        self.slow |= run > SLOW;
    }

    fn partial(&self, tentative: String) -> Event {
        Event::Partial {
            committed: self.committed.clone(),
            tentative,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_show_live_then_commit() {
        let mut s = Session::new();
        s.push(&vec![0.1; 48000]);
        let live = s.step(|_| Ok(" one".into())).unwrap();
        assert_eq!(
            live,
            Some(Event::Partial {
                committed: String::new(),
                tentative: "one".into()
            })
        );
        s.push(&vec![0.0; 9600]);
        s.step(|_| Ok("One.".into())).unwrap();
        s.push(&vec![0.1; 4800]);
        s.stop();
        let end = s.step(|_| Ok("Two.".into())).unwrap();
        assert_eq!(
            end,
            Some(Event::Final {
                text: "One. Two.".into()
            })
        );
    }

    #[test]
    fn silence_never_reaches_the_engine() {
        let mut s = Session::new();
        s.push(&vec![0.0; 160000]);
        s.stop();
        let end = s.step(|_| panic!("ran on silence")).unwrap();
        assert_eq!(
            end,
            Some(Event::Final {
                text: String::new()
            })
        );
    }

    #[test]
    fn a_slow_run_ends_live_words() {
        let mut s = Session::new();
        s.took(SLOW + Duration::from_millis(1));
        s.rest_until = Instant::now();
        s.push(&vec![0.1; 48000]);
        assert_eq!(s.step(|_| panic!("live run")).unwrap(), None);
        s.push(&vec![0.0; 9600]);
        let cut = s.step(|_| Ok("One.".into())).unwrap();
        assert_eq!(
            cut,
            Some(Event::Partial {
                committed: "One.".into(),
                tentative: String::new()
            })
        );
    }

    fn partial(committed: &str, tentative: &str) -> Option<Event> {
        Some(Event::Partial {
            committed: committed.into(),
            tentative: tentative.into(),
        })
    }

    /// Three phrases of 3 s and more, each ended by a pause.
    fn three_phrases() -> Session {
        let mut s = Session::new();
        for _ in 0..3 {
            s.push(&vec![0.1; 48000]);
            s.push(&vec![0.0; 9600]);
        }
        assert_eq!(s.pending.len(), 3);
        s
    }

    #[test]
    fn a_live_run_needs_a_second_of_new_audio_and_a_rest() {
        let mut s = Session::new();
        s.push(&vec![0.1; STEP - 1]);
        assert_eq!(s.step(|_| panic!("too early")), Ok(None));
        s.push(&[0.1]);
        s.rest_until = Instant::now() + Duration::from_secs(3600);
        assert_eq!(s.step(|_| panic!("ran while resting")), Ok(None));
        s.rest_until = Instant::now();
        assert_eq!(s.step(|_| Ok("a".into())), Ok(partial("", "a")));

        s.rest_until = Instant::now();
        s.push(&vec![0.1; STEP - 1]);
        assert_eq!(s.step(|_| panic!("too early again")), Ok(None));
        s.push(&[0.1]);
        let live = s.step(|audio| Ok(audio.len().to_string()));
        assert_eq!(live, Ok(partial("", "32000")), "the whole open phrase");
    }

    #[test]
    fn the_rest_is_as_long_as_the_run_and_one_second_is_not_slow() {
        let mut s = Session::new();
        let before = Instant::now();
        s.took(SLOW);
        assert!(s.rest_until >= before + SLOW);
        assert!(s.rest_until <= Instant::now() + SLOW);
        assert!(!s.slow);
        s.took(SLOW + Duration::from_nanos(1));
        s.took(Duration::ZERO);
        assert!(s.slow, "a fast run must not bring live words back");
    }

    #[test]
    fn stop_with_phrases_waiting_gives_one_final_with_all_of_them() {
        let mut s = three_phrases();
        s.push(&vec![0.1; 16000]);
        s.stop();
        let mut texts = [" One.\n", "  ", "", "Four."].into_iter();
        for _ in 0..3 {
            assert!(s.busy());
            assert_eq!(s.step(|_| Ok(texts.next().unwrap().into())), Ok(None));
        }
        let end = s.step(|_| Ok(texts.next().unwrap().into()));
        let text = "One. Four.".into();
        assert_eq!(end, Ok(Some(Event::Final { text })));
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
        s.rest_until = Instant::now();
        s.push(&vec![0.1; STEP]);
        assert_eq!(s.step(|_| Err("live".into())), Err("live".into()));
        s.rest_until = Instant::now();
        assert_eq!(s.step(|_| panic!("ran again")), Ok(None));
        s.stop();
        assert_eq!(s.step(|_| Err("last".into())), Err("last".into()));
        let text = "One. Three.".into();
        let end = s.step(|_| panic!("nothing left to run"));
        assert_eq!(end, Ok(Some(Event::Final { text })));
    }
}
