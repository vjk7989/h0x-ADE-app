//! h0x-voice: turns speech into text for HyperOx.
//! `--wav <file>` plays a file in place of the microphone.

mod engine;
mod mic;
mod phrases;
mod protocol;

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use engine::{Engine, Session};
use mic::Audio;
use protocol::{Command, Event};

/// The helper exits after this long without a recording, giving its memory back.
const IDLE: Duration = Duration::from_secs(5 * 60);
const RATE: u32 = 16000;

struct Recording {
    session: Session,
    /// Gone once stopped; dropping it tells the source to close.
    open: Option<Sender<()>>,
    /// Gone once the source has sent all it had.
    audio: Option<Receiver<Audio>>,
    /// Whether any audio has arrived.
    any: bool,
    /// Audio since the last level event.
    heard: Vec<f32>,
    level_at: Instant,
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let wav = match args.next() {
        Some(a) if a == "--wav" => args.next().map(PathBuf::from),
        _ => None,
    };

    let (lines_tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut line = Vec::new();
        while stdin.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
            if lines_tx.send(std::mem::take(&mut line)).is_err() {
                break;
            }
        }
    });

    let mut engine = Engine::default();
    let mut recording: Option<Recording> = None;
    // Commands taken in and not handled yet, oldest first.
    let mut waiting = VecDeque::new();
    let mut idle_since = Instant::now();
    loop {
        let wait = match &recording {
            Some(r) if r.session.busy() => Duration::ZERO,
            Some(_) => Duration::from_millis(20),
            // A start that was held until the final can go now.
            None if !waiting.is_empty() => Duration::ZERO,
            None => IDLE.saturating_sub(idle_since.elapsed()),
        };
        match lines.recv_timeout(wait) {
            Ok(line) => waiting.push_back(line),
            Err(RecvTimeoutError::Timeout) => {}
            // stdin closed: only a stopped recording is still finished.
            Err(RecvTimeoutError::Disconnected) => {
                if waiting.is_empty() && !stopping(&recording) {
                    break;
                }
                std::thread::sleep(wait);
            }
        }
        waiting.extend(lines.try_iter());
        let was_recording = recording.is_some();
        // All waiting commands come before the next engine run.
        commands(&mut waiting, &mut recording, &mut engine, wav.as_deref());
        listen(&mut recording);
        step(&mut recording, &mut engine);
        if recording.is_some() || was_recording {
            idle_since = Instant::now();
        } else if idle_since.elapsed() >= IDLE {
            break;
        }
    }
}

/// Handles the waiting commands, oldest first.
fn commands(
    waiting: &mut VecDeque<Vec<u8>>,
    recording: &mut Option<Recording>,
    engine: &mut Engine,
    wav: Option<&Path>,
) {
    while let Some(line) = waiting.front() {
        // Only a start listens first, to see whether the recording ended by itself.
        // A stop takes in the rest later: a failure then gives no empty text.
        if matches!(protocol::parse(line), Ok(Command::Start { .. })) {
            listen(recording);
            // A new start waits: the stopped recording still owes its text.
            if stopping(recording) {
                break;
            }
        }
        command(line, recording, engine, wav);
        waiting.pop_front();
    }
}

fn stopping(recording: &Option<Recording>) -> bool {
    recording.as_ref().is_some_and(|r| r.open.is_none())
}

fn command(
    line: &[u8],
    recording: &mut Option<Recording>,
    engine: &mut Engine,
    wav: Option<&Path>,
) {
    match protocol::parse(line) {
        Err(reason) => send(&Event::Error {
            reason,
            ended: false,
        }),
        Ok(Command::Start { model }) => {
            if recording.is_some() {
                let reason = "already listening".into();
                return send(&Event::Error {
                    reason,
                    ended: false,
                });
            }
            match start(&model, engine, wav) {
                Ok(r) => *recording = Some(r),
                Err(reason) => send(&Event::Error {
                    reason,
                    ended: true,
                }),
            }
        }
        Ok(Command::Stop) => match recording {
            None => send(&Event::Final {
                text: String::new(),
            }),
            // The text follows once the source has handed over the rest.
            Some(r) => r.open = None,
        },
    }
}

fn start(model: &str, engine: &mut Engine, wav: Option<&Path>) -> Result<Recording, String> {
    if !processor_is_new_enough() {
        return Err("this computer's processor is too old for voice typing".into());
    }
    // The source opens first, so words said while the model loads are kept.
    let (open, audio) = source(wav)?;
    engine.load(model)?;
    Ok(Recording {
        session: Session::new(),
        open: Some(open),
        audio: Some(audio),
        any: false,
        heard: Vec::new(),
        level_at: Instant::now(),
    })
}

/// Takes in the audio that has arrived and reports how loud it was.
fn listen(recording: &mut Option<Recording>) {
    let Some(r) = recording else { return };
    while let Some(audio) = &r.audio {
        match audio.try_recv() {
            Ok(Ok(chunk)) => {
                r.any = true;
                r.session.push(&chunk);
                r.heard.extend(chunk);
            }
            Ok(Err(reason)) => {
                send(&Event::Error {
                    reason,
                    ended: !r.any,
                });
                // With nothing heard there is no text to give.
                if !r.any {
                    *recording = None;
                    return;
                }
            }
            // The source is done, asked to or not: what was heard gets its text.
            Err(TryRecvError::Disconnected) => {
                r.open = None;
                r.audio = None;
                r.session.stop();
            }
            Err(TryRecvError::Empty) => break,
        }
    }
    if !r.heard.is_empty() && r.level_at.elapsed() >= Duration::from_millis(100) {
        // Speech sits well below full scale, hence the gain.
        let level = (phrases::rms(&r.heard) * 5.0).min(1.0);
        send(&Event::Level { level });
        r.heard.clear();
        r.level_at = Instant::now();
    }
}

/// One engine run.
fn step(recording: &mut Option<Recording>, engine: &mut Engine) {
    let Some(r) = recording else { return };
    let event = match r.session.step(|samples| engine.transcribe(samples)) {
        Ok(Some(event)) => event,
        Ok(None) => return,
        Err(reason) => Event::Error {
            reason,
            ended: false,
        },
    };
    send(&event);
    if matches!(event, Event::Final { .. }) {
        *recording = None;
    }
}

fn send(event: &Event) {
    let mut out = std::io::stdout().lock();
    let written = serde_json::to_writer(&mut out, event)
        .map_err(std::io::Error::from)
        .and_then(|()| writeln!(out))
        .and_then(|()| out.flush());
    // Nobody is reading: the app is gone.
    if written.is_err() {
        std::process::exit(0);
    }
}

fn processor_is_new_enough() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::is_x86_feature_detected as has;
        has!("avx2") && has!("fma") && has!("f16c") && has!("bmi2")
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// Sends 16 kHz mono samples into a channel, as fast as they are spoken, until
/// the returned sender is dropped. The channel ends after the last of them.
fn source(wav: Option<&Path>) -> Result<(Sender<()>, Receiver<Audio>), String> {
    let samples = wav.map(read_wav).transpose()?;
    let (tx, rx) = mpsc::channel();
    let (open, closed) = mpsc::channel();
    // On its own thread: a microphone can be slow to open, or wait for the user.
    std::thread::spawn(move || match samples {
        Some(samples) => play(&samples, &tx, &closed),
        None => mic::record(mic::open, tx, closed),
    });
    Ok((open, rx))
}

fn play(samples: &[f32], audio: &Sender<Audio>, closed: &Receiver<()>) {
    let start = Instant::now();
    for (i, part) in samples.chunks(RATE as usize / 10).enumerate() {
        let due = Duration::from_millis(100) * (i as u32 + 1);
        let wait = due.saturating_sub(start.elapsed());
        if closed.recv_timeout(wait) != Err(RecvTimeoutError::Timeout)
            || audio.send(Ok(part.to_vec())).is_err()
        {
            return;
        }
    }
    // Like a quiet microphone, the recording goes on until it is stopped.
    let _ = closed.recv();
}

fn read_wav(path: &Path) -> Result<Vec<f32>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read the WAV file: {e}"))?;
    wav_samples(&bytes).ok_or_else(|| "the WAV file is not 16 kHz mono 16-bit".into())
}

fn wav_samples(bytes: &[u8]) -> Option<Vec<f32>> {
    let mut rest = bytes
        .strip_prefix(b"RIFF")?
        .get(4..)?
        .strip_prefix(b"WAVE")?;
    let mut right_format = false;
    loop {
        let (head, body) = rest.split_at_checked(8)?;
        let size = u32::from_le_bytes(head[4..].try_into().ok()?) as usize;
        let data = &body[..size.min(body.len())];
        match &head[..4] {
            b"fmt " => {
                // PCM, 1 channel, the rate, then 16 bits at offset 14.
                right_format = data.get(..4) == Some(&[1, 0, 1, 0])
                    && data.get(4..8) == Some(&RATE.to_le_bytes())
                    && data.get(14..16) == Some(&[16, 0]);
            }
            b"data" => {
                let samples = data.chunks_exact(2);
                let samples =
                    samples.map(|b| f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0);
                return right_format.then(|| samples.collect());
            }
            _ => {}
        }
        // Chunks are padded to an even length.
        rest = body.get(size + size % 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use std::thread::JoinHandle;

    use handy_recorder::RecorderConfig;
    use handy_recorder::testing::{FakeError, FakeMic};

    use super::*;

    fn recording(sent: Vec<Audio>) -> Option<Recording> {
        let (tx, rx) = mpsc::channel();
        sent.into_iter().for_each(|a| tx.send(a).unwrap());
        Some(Recording {
            session: Session::new(),
            open: Some(mpsc::channel().0),
            audio: Some(rx),
            any: false,
            heard: Vec::new(),
            level_at: Instant::now(),
        })
    }

    #[test]
    fn a_failure_before_any_audio_ends_the_recording_without_text() {
        let mut r = recording(vec![Err("gone".into())]);
        listen(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn a_failure_after_audio_still_gives_the_text() {
        let mut r = recording(vec![Ok(vec![0.1; 16000]), Err("gone".into())]);
        listen(&mut r);
        assert!(stopping(&r));
        let end = r.unwrap().session.step(|_| Ok("words".into()));
        let text = "words".into();
        assert_eq!(end, Ok(Some(Event::Final { text })));
    }

    /// A recording from a fake microphone, and the thread that holds it.
    fn on(mic: &FakeMic) -> (Option<Recording>, JoinHandle<()>) {
        let (tx, rx) = mpsc::channel();
        let (open, closed) = mpsc::channel();
        let mic = mic.clone();
        let thread = std::thread::spawn(move || {
            let wait = Duration::from_secs(10);
            let open = |failed| mic.open(RecorderConfig::speech(), Some(failed), wait);
            mic::record(open, tx, closed);
        });
        let mut r = recording(vec![]).unwrap();
        (r.open, r.audio) = (Some(open), Some(rx));
        (Some(r), thread)
    }

    /// Plays blocks until the first one has arrived.
    fn play(mic: &FakeMic, r: &mut Option<Recording>) {
        for _ in 0..1000 {
            mic.push(&[0.5; 480]);
            std::thread::sleep(Duration::from_millis(5));
            listen(r);
            if r.as_ref().unwrap().any {
                return;
            }
        }
        panic!("no audio");
    }

    fn tell(line: &str, r: &mut Option<Recording>) {
        let line = format!("{{\"type\":{line}}}\n");
        command(line.as_bytes(), r, &mut Engine::default(), None);
    }

    /// Runs `step` with no speech model.
    fn step_alone(r: &mut Option<Recording>) {
        step(r, &mut Engine::default());
    }

    #[test]
    fn a_failure_before_any_audio_gives_no_text_when_already_stopped() {
        let mut r = recording(vec![Err("gone".into())]);
        tell("\"stop\"", &mut r);
        assert!(stopping(&r));
        listen(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn stops_around_a_failure_still_give_one_text() {
        // Too short for a word: the text is empty, but it comes.
        let mut r = recording(vec![Ok(vec![0.1; 1600]), Err("gone".into())]);
        tell("\"stop\"", &mut r);
        listen(&mut r);
        tell("\"stop\"", &mut r);
        listen(&mut r);
        assert!(r.is_some());
        // The final ends the recording, so there is no second one.
        step_alone(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn commands_go_on_while_the_microphone_opens() {
        let mic = FakeMic::new(16000, 1);
        let held = mic.hang_next_start();
        let (mut r, thread) = on(&mic);
        listen(&mut r);
        step_alone(&mut r);
        // Refused: this one goes on.
        tell("\"start\",\"model\":\"x\"", &mut r);
        assert!(r.is_some() && !stopping(&r));
        tell("\"stop\"", &mut r);
        listen(&mut r);
        step_alone(&mut r);
        // No text yet: the microphone may still hand over some sound.
        assert!(stopping(&r));
        assert!(!mic.is_streaming());
        held.release();
        thread.join().unwrap();
        assert!(!mic.is_streaming());
        listen(&mut r);
        step_alone(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn a_dropped_recording_closes_the_microphone() {
        let mic = FakeMic::new(16000, 1);
        // While opening.
        let held = mic.hang_next_start();
        let (r, thread) = on(&mic);
        drop(r);
        held.release();
        thread.join().unwrap();
        assert!(!mic.is_streaming());
        // While listening, and after stop.
        for stopped in [false, true] {
            let (mut r, thread) = on(&mic);
            play(&mic, &mut r);
            if stopped {
                tell("\"stop\"", &mut r);
            }
            drop(r);
            thread.join().unwrap();
            assert!(!mic.is_streaming());
        }
        let (mut r, thread) = on(&mic);
        play(&mic, &mut r);
        drop(r);
        thread.join().unwrap();
        assert!(!mic.is_streaming());
    }

    #[test]
    fn audio_from_during_an_engine_run_reaches_the_final_run_once() {
        let mic = FakeMic::new(16000, 1);
        let (mut r, thread) = on(&mic);
        play(&mic, &mut r);
        assert!(mic.push(&[0.25; 16000]));
        let mut ran = false;
        for _ in 0..1000 {
            listen(&mut r);
            let live = r.as_mut().unwrap().session.step(|_| {
                ran = true;
                assert!(mic.push(&[0.75; 5000]));
                Ok("live".into())
            });
            assert!(!matches!(live, Ok(Some(Event::Final { .. })) | Err(_)));
            if ran {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ran, "no live run");
        // Stopped before any of it was taken in.
        tell("\"stop\"", &mut r);
        while !thread.is_finished() {
            mic.push(&[-0.5; 1]);
            std::thread::sleep(Duration::from_millis(5));
        }
        listen(&mut r);
        let mut runs = Vec::new();
        let end = r.unwrap().session.step(|samples| {
            runs.push(samples.to_vec());
            Ok("all".into())
        });
        let text = "all".into();
        assert_eq!(end, Ok(Some(Event::Final { text })));
        assert_eq!(runs.len(), 1);
        let count = |level| runs[0].iter().filter(|&&s| s == level).count();
        assert_eq!((count(0.25), count(0.75)), (16000, 5000));
    }

    /// Handles one line as the main loop does.
    fn queue(line: &str, r: &mut Option<Recording>) {
        let mut waiting = VecDeque::from([format!("{{\"type\":{line}}}").into_bytes()]);
        commands(&mut waiting, r, &mut Engine::default(), None);
        assert!(waiting.is_empty());
    }

    #[test]
    fn a_waiting_stop_leaves_the_failure_to_be_taken_in_after_it() {
        let mut r = recording(vec![Err("gone".into())]);
        queue("\"stop\"", &mut r);
        // Not listened to yet, so the stop found a recording and gave no empty text.
        assert!(stopping(&r));
        listen(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn an_engine_error_does_not_end_the_recording() {
        let mut r = recording(vec![Ok(vec![0.1; 16000])]);
        listen(&mut r);
        // There is no speech model, so the last run fails.
        step_alone(&mut r);
        assert!(r.is_some());
        step_alone(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn a_microphone_that_fails_before_any_sound_ends_the_recording() {
        let mic = FakeMic::new(16000, 1);
        mic.fail_next_open(FakeError::DeviceNotAvailable);
        let (mut r, thread) = on(&mic);
        thread.join().unwrap();
        listen(&mut r);
        assert!(r.is_none());
    }

    #[test]
    fn a_microphone_that_fails_after_sound_leaves_the_text_to_come() {
        let mic = FakeMic::new(16000, 1);
        let (mut r, thread) = on(&mic);
        play(&mic, &mut r);
        assert!(mic.report_error(FakeError::DeviceNotAvailable));
        thread.join().unwrap();
        listen(&mut r);
        assert!(stopping(&r));
        while r.is_some() {
            step_alone(&mut r);
        }
    }

    /// The errors (as `ended`) and finals (as None) that one of the tests above
    /// says. It runs in a process of its own: `send` writes past the test harness.
    fn said(test: &str) -> Vec<Option<bool>> {
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("tests::{test}"), "--nocapture"])
            .output()
            .unwrap();
        let out = String::from_utf8(run.stdout).unwrap();
        assert!(out.contains("1 passed"), "{test}: {out}");
        // The first event is on the line with the test's name.
        out.lines()
            .filter_map(|line| line.find("{\"type\"").map(|at| &line[at..]))
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["type"] != "level")
            .map(|event| (event["type"] != "final").then(|| event["ended"].as_bool().unwrap()))
            .collect()
    }

    #[test]
    fn each_error_says_whether_the_text_still_comes() {
        let cases: [(&str, &[Option<bool>]); 6] = [
            (
                "a_failure_before_any_audio_ends_the_recording_without_text",
                &[Some(true)],
            ),
            (
                "a_failure_before_any_audio_gives_no_text_when_already_stopped",
                &[Some(true)],
            ),
            (
                "a_microphone_that_fails_before_any_sound_ends_the_recording",
                &[Some(true)],
            ),
            (
                "stops_around_a_failure_still_give_one_text",
                &[Some(false), None],
            ),
            (
                "an_engine_error_does_not_end_the_recording",
                &[Some(false), None],
            ),
            // A start while listening is refused.
            (
                "commands_go_on_while_the_microphone_opens",
                &[Some(false), None],
            ),
        ];
        for (test, expected) in cases {
            assert_eq!(said(test), expected, "{test}");
        }
        // How much sound there was, so how many engine runs failed too, is chance.
        let mut told = said("a_microphone_that_fails_after_sound_leaves_the_text_to_come");
        told.dedup();
        assert_eq!(told, [Some(false), None]);
    }
}
