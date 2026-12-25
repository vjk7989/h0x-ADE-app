//! The default microphone as a sound source. Nothing here is written or logged.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use handy_recorder::{
    AudioChunk, EndReason, Error, ErrorKind, Permission, Recorder, RecorderConfig, Sink,
    permission_status,
};

use crate::phrases::Phrases;

/// After a stop the microphone stays open this long at most, so that the last
/// word is not cut off.
const TAIL: Duration = Duration::from_millis(350);

/// What a sound source sends: samples, or why it stopped working.
pub type Audio = Result<Vec<f32>, String>;

pub struct Chunks {
    audio: Sender<Audio>,
    heard: bool,
    phrases: Phrases,
    /// False while the last of what was heard is not quiet.
    quiet: Arc<AtomicBool>,
}

impl Sink for Chunks {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        self.heard = true;
        // Mono. The last chunk is padded.
        let samples = &chunk.samples[..chunk.valid_frames];
        // Only the quiet level is wanted here, not the phrases.
        self.phrases.push(samples);
        self.quiet
            .store(self.phrases.ends_quiet(), Ordering::Relaxed);
        let _ = self.audio.send(Ok(samples.to_vec()));
    }
}

pub type Failed = Box<dyn FnOnce(Error) + Send>;

pub fn open(failed: Failed) -> Result<Recorder<Chunks>, Error> {
    Recorder::open_with_failure_handler(RecorderConfig::speech(), failed)
}

/// Records until `closed` ends (stop, or a dropped recording) or the microphone fails.
/// The microphone is open only inside this call, which may take seconds to open it.
pub fn record(
    open: impl FnOnce(Failed) -> Result<Recorder<Chunks>, Error>,
    audio: Sender<Audio>,
    closed: Receiver<()>,
) {
    if let Err(kind) = capture(open, &audio, &closed) {
        let _ = audio.send(Err(reason(kind).into()));
    }
}

fn capture(
    open: impl FnOnce(Failed) -> Result<Recorder<Chunks>, Error>,
    audio: &Sender<Audio>,
    closed: &Receiver<()>,
) -> Result<(), ErrorKind> {
    let (broke, failed) = mpsc::channel();
    let recorder = open(Box::new(move |_| {
        let _ = broke.send(());
    }))
    .map_err(|e| e.kind())?;
    // Nothing heard yet, so nothing to wait for.
    let quiet = Arc::new(AtomicBool::new(true));
    let sink = Chunks {
        audio: audio.clone(),
        heard: false,
        phrases: Phrases::default(),
        quiet: quiet.clone(),
    };
    recorder.start(sink).map_err(|e| e.error.kind())?;
    let mut broken = false;
    while !broken
        && closed.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Timeout)
    {
        broken = failed.try_recv().is_ok();
    }
    // Stopped: go on until the person has finished the word.
    let until = Instant::now() + TAIL;
    while !broken && !quiet.load(Ordering::Relaxed) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        broken = failed.try_recv().is_ok();
    }
    // The last of the audio reaches the sink before this returns.
    let stopped = recorder.stop().map_err(|e| e.kind())?;
    match stopped.end_reason {
        // Stopped before a slow device gave its first sound: just an empty recording.
        EndReason::RecorderFailed(e) if e.kind() == ErrorKind::Stalled && !stopped.sink.heard => {
            Ok(())
        }
        EndReason::RecorderFailed(e) => Err(e.kind()),
        // macOS: after "no" to its question, the open microphone gives only silence.
        _ if cfg!(target_os = "macos") && permission_status() == Permission::Denied => {
            Err(ErrorKind::PermissionDenied)
        }
        _ => Ok(()),
    }
}

/// Opens the microphone only so that the system asks whether it may be used, and
/// holds it until `closed` ends. No sound is taken; only a failure to open is sent.
pub fn ask(
    open: impl FnOnce(Failed) -> Result<Recorder<Chunks>, Error>,
    audio: Sender<Audio>,
    closed: Receiver<()>,
) {
    // What goes wrong once it is open does not matter: nothing is being heard.
    match open(Box::new(|_| {})) {
        // A time-out may be the question itself holding up the opening.
        Err(e) if e.kind() != ErrorKind::OpenTimedOut => {
            let _ = audio.send(Err(reason(e.kind()).into()));
        }
        _recorder => {
            let _ = closed.recv();
        }
    }
}

/// What the user is told.
pub fn reason(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::DeviceUnavailable => "no microphone was found",
        ErrorKind::PermissionDenied if cfg!(target_os = "windows") => {
            "microphone access is denied: allow it in Windows Settings > Privacy & security > Microphone"
        }
        ErrorKind::PermissionDenied if cfg!(target_os = "macos") => {
            "microphone access is denied: allow it in System Settings > Privacy & Security > Microphone"
        }
        ErrorKind::PermissionDenied => "microphone access is denied",
        ErrorKind::DeviceBusy => "the microphone is in use by another program",
        ErrorKind::DeviceLost | ErrorKind::StreamInvalidated | ErrorKind::Stalled => {
            "the microphone was unplugged or stopped working"
        }
        ErrorKind::NoAudio => "the microphone gives no sound",
        ErrorKind::OpenTimedOut => "the microphone took too long to open",
        _ => "the microphone failed",
    }
}

#[cfg(test)]
mod tests {
    use handy_recorder::testing::{FakeError, FakeMic};

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    /// `record` on a fake 16 kHz mono microphone, on its own thread.
    fn run(mic: &FakeMic) -> (Sender<()>, Receiver<Audio>) {
        let (audio, heard) = mpsc::channel();
        let (close, closed) = mpsc::channel();
        let mic = mic.clone();
        std::thread::spawn(move || {
            let open = |failed| mic.open(RecorderConfig::speech(), Some(failed), WAIT);
            record(open, audio, closed);
        });
        (close, heard)
    }

    /// Plays blocks until the first one arrives: the recording is then running.
    fn play(mic: &FakeMic, heard: &Receiver<Audio>) {
        for _ in 0..1000 {
            mic.push(&[0.5; 480]);
            if let Ok(chunk) = heard.recv_timeout(Duration::from_millis(10)) {
                assert!(chunk.is_ok_and(|c| !c.is_empty()));
                return;
            }
        }
        panic!("no audio");
    }

    #[test]
    fn stop_hands_over_the_tail_and_closes_the_microphone() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        while heard.try_recv().is_ok() {}
        // Less than a chunk: only the stop can deliver it.
        assert!(mic.push(&[0.25; 100]));
        drop(close);
        // The stop needs the device to go on calling.
        let mut tail = Vec::new();
        loop {
            mic.push(&[0.0; 1]);
            match heard.recv_timeout(Duration::from_millis(10)) {
                Ok(chunk) => tail.extend(chunk.unwrap()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        assert_eq!(tail.iter().filter(|&&s| s == 0.25).count(), 100);
        assert!(!mic.is_streaming());
    }

    #[test]
    fn a_failure_midway_is_told_after_the_audio() {
        let mic = FakeMic::new(16000, 1);
        let (_close, heard) = run(&mic);
        play(&mic, &heard);
        assert!(mic.report_error(FakeError::DeviceNotAvailable));
        let rest: Vec<_> = std::iter::from_fn(|| heard.recv_timeout(WAIT).ok()).collect();
        assert_eq!(
            rest.last(),
            Some(&Err(reason(ErrorKind::DeviceLost).into()))
        );
        assert!(!mic.is_streaming());
    }

    #[test]
    fn a_failure_to_open_gives_only_the_reason() {
        let mic = FakeMic::new(16000, 1);
        mic.fail_next_open(FakeError::DeviceBusy);
        let (_close, heard) = run(&mic);
        let all: Vec<_> = std::iter::from_fn(|| heard.recv_timeout(WAIT).ok()).collect();
        assert_eq!(all, [Err(reason(ErrorKind::DeviceBusy).into())]);
    }

    #[test]
    fn asking_holds_the_microphone_open_and_hears_nothing() {
        let mic = FakeMic::new(16000, 1);
        let (audio, heard) = mpsc::channel();
        let (close, closed) = mpsc::channel();
        let device = mic.clone();
        let thread = std::thread::spawn(move || {
            let open = |failed| device.open(RecorderConfig::speech(), Some(failed), WAIT);
            ask(open, audio, closed);
        });
        while !mic.is_streaming() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(mic.push(&[0.5; 960]));
        assert!(heard.recv_timeout(Duration::from_millis(100)).is_err());
        drop(close);
        thread.join().unwrap();
        assert!(!mic.is_streaming());
        assert_eq!(heard.iter().count(), 0);
    }

    #[test]
    fn asking_tells_why_the_microphone_cannot_open_but_waits_out_a_slow_opening() {
        let mic = FakeMic::new(16000, 1);
        mic.fail_next_open(FakeError::DeviceNotAvailable);
        let (audio, heard) = mpsc::channel();
        let (_close, closed) = mpsc::channel();
        let open = |failed| mic.open(RecorderConfig::speech(), Some(failed), WAIT);
        ask(open, audio, closed);
        let all: Vec<_> = heard.iter().collect();
        assert_eq!(all, [Err(reason(ErrorKind::DeviceUnavailable).into())]);

        let held = mic.hang_next_start();
        let (audio, heard) = mpsc::channel();
        let (close, closed) = mpsc::channel::<()>();
        let thread = std::thread::spawn(move || {
            let short = Duration::from_millis(20);
            let open = |failed| mic.open(RecorderConfig::speech(), Some(failed), short);
            ask(open, audio, closed);
        });
        let waiting = heard.recv_timeout(Duration::from_millis(200));
        assert_eq!(waiting, Err(RecvTimeoutError::Timeout));
        drop(close);
        thread.join().unwrap();
        held.release();
    }

    /// Stops, plays `block` until the microphone is closed: how long that took,
    /// and what was heard from the stop on.
    fn stop_and_play(
        mic: &FakeMic,
        close: Sender<()>,
        heard: &Receiver<Audio>,
        block: &[f32],
    ) -> (Duration, Vec<f32>) {
        let stopped = Instant::now();
        drop(close);
        let all = samples(rest(mic, heard, block));
        (stopped.elapsed(), all)
    }

    #[test]
    fn a_stop_in_the_middle_of_sound_listens_on_for_the_tail_only() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        while heard.try_recv().is_ok() {}
        assert!(mic.push(&[0.25; 4800]));
        let (took, all) = stop_and_play(&mic, close, &heard, &[0.5; 160]);
        assert!(took >= TAIL && took < Duration::from_secs(1), "{took:?}");
        assert_eq!(all.iter().filter(|&&s| s == 0.25).count(), 4800);
        // What was said after the stop is part of the recording.
        assert!(all.contains(&0.5));
        assert!(!mic.is_streaming());
    }

    #[test]
    fn a_stop_after_a_pause_closes_at_once() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        assert!(mic.push(&[0.0; 4800]));
        std::thread::sleep(Duration::from_millis(100));
        let (took, _) = stop_and_play(&mic, close, &heard, &[0.0; 160]);
        assert!(took < TAIL, "{took:?}");
    }

    #[test]
    fn a_word_that_ends_after_the_stop_closes_once_it_is_quiet() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        while heard.try_recv().is_ok() {}
        let stopped = Instant::now();
        drop(close);
        assert!(mic.push(&[0.25; 1600]));
        assert!(mic.push(&[0.0; 4800]));
        let all = samples(rest(&mic, &heard, &[0.0; 160]));
        assert!(stopped.elapsed() < TAIL, "{:?}", stopped.elapsed());
        assert_eq!(all.iter().filter(|&&s| s == 0.25).count(), 1600);
    }

    #[test]
    fn a_microphone_lost_in_the_tail_is_told_once_after_what_was_heard() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        drop(close);
        assert!(mic.push(&[0.25; 700]));
        assert!(mic.report_error(FakeError::DeviceNotAvailable));
        let mut all = rest(&mic, &heard, &[]);
        assert_eq!(all.pop(), Some(Err(reason(ErrorKind::DeviceLost).into())));
        let tail = samples(all);
        assert_eq!(tail.iter().filter(|&&s| s == 0.25).count(), 700);
        assert!(!mic.is_streaming());
    }

    #[test]
    fn a_tail_over_the_longest_phrase_is_heard_whole_and_in_order() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        // Loud, and no two samples are equal.
        let said: Vec<f32> = (0..320_000).map(|n| 0.1 + n as f32 * 1e-6).collect();
        // Just under the ten seconds at which a phrase is cut.
        let before = 158_000;
        let mut all = Vec::new();
        for (i, block) in said[..before].chunks(1600).enumerate() {
            assert!(mic.push(block));
            // Never more than the recorder can hold.
            while all.len() < i * 1600 {
                all.extend(heard.recv_timeout(WAIT).unwrap().unwrap());
            }
        }
        drop(close);
        for block in said[before..].chunks(2001) {
            mic.push(block);
            std::thread::sleep(Duration::from_millis(10));
            all.extend(heard.try_iter().flat_map(Result::unwrap));
        }
        all.extend(samples(rest(&mic, &heard, &[0.5])));
        assert!(!mic.is_streaming());
        let mut phrases = Phrases::default();
        let mut cut = phrases.push(&all);
        assert!(!cut.is_empty(), "the tail did not reach the limit");
        cut.extend(phrases.finish());
        assert!(cut.concat() == all, "audio was lost or doubled");
        all.retain(|&s| s != 0.5);
        assert!(all.len() > before, "no tail");
        assert!(said.starts_with(&all), "a sample is missing or doubled");
    }

    #[test]
    fn each_kind_of_error_has_its_reason() {
        use ErrorKind::*;
        let told = [
            DeviceUnavailable,
            PermissionDenied,
            DeviceBusy,
            DeviceLost,
            NoAudio,
            OpenTimedOut,
            Backend,
        ]
        .map(reason);
        for (i, text) in told.iter().enumerate() {
            assert!(!text.is_empty() && !told[..i].contains(text), "{text}");
        }
        assert_eq!(reason(StreamInvalidated), reason(DeviceLost));
        assert_eq!(reason(Stalled), reason(DeviceLost));
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            assert!(reason(PermissionDenied).contains("> Microphone"));
        }
    }

    /// Plays `block` on until the recording is over: all that was still heard.
    fn rest(mic: &FakeMic, heard: &Receiver<Audio>, block: &[f32]) -> Vec<Audio> {
        let mut all = Vec::new();
        for _ in 0..1000 {
            mic.push(block);
            match heard.recv_timeout(Duration::from_millis(10)) {
                Err(RecvTimeoutError::Disconnected) => return all,
                Err(RecvTimeoutError::Timeout) => {}
                Ok(audio) => {
                    all.push(audio);
                    all.extend(heard.try_iter());
                }
            }
        }
        panic!("the recording does not end");
    }

    fn samples(all: Vec<Audio>) -> Vec<f32> {
        all.into_iter().flat_map(|audio| audio.unwrap()).collect()
    }

    #[test]
    fn every_sample_is_heard_once_and_in_order() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        let blocks = [1, 479, 480, 481, 1, 7, 1023, 4800, 100];
        let said: Vec<f32> = (1..=blocks.iter().sum::<u16>()).map(f32::from).collect();
        let mut left = &said[..];
        for block in blocks {
            let (now, later) = left.split_at(block.into());
            assert!(mic.push(now));
            left = later;
        }
        drop(close);
        let mut all = samples(rest(&mic, &heard, &[-1.0]));
        assert!(
            !all.contains(&0.0),
            "the padding of the last chunk is heard"
        );
        all.retain(|&s| s >= 1.0);
        assert!(
            all == said,
            "{} samples said, {} heard",
            said.len(),
            all.len()
        );
    }

    #[test]
    fn each_failure_to_open_is_told_once() {
        for (error, kind) in [
            (FakeError::DeviceNotAvailable, ErrorKind::DeviceUnavailable),
            (FakeError::PermissionDenied, ErrorKind::PermissionDenied),
            (FakeError::Other, ErrorKind::Backend),
        ] {
            let mic = FakeMic::new(16000, 1);
            mic.fail_next_open(error);
            let (_close, heard) = run(&mic);
            let all = rest(&mic, &heard, &[0.5; 480]);
            assert_eq!(all, [Err(reason(kind).into())], "{error:?}");
            assert!(!mic.is_streaming(), "opened again after {error:?}");
        }
    }

    #[test]
    fn each_failure_midway_is_told_once_after_the_last_scrap_of_audio() {
        for (error, kind) in [
            (FakeError::DeviceNotAvailable, ErrorKind::DeviceLost),
            (FakeError::PermissionDenied, ErrorKind::PermissionDenied),
            (FakeError::Other, ErrorKind::Backend),
        ] {
            let mic = FakeMic::new(16000, 1);
            let (_close, heard) = run(&mic);
            play(&mic, &heard);
            // Less than a chunk.
            assert!(mic.push(&[0.25; 100]));
            assert!(mic.report_error(error));
            let mut all: Vec<_> = std::iter::from_fn(|| heard.recv_timeout(WAIT).ok()).collect();
            assert_eq!(all.pop(), Some(Err(reason(kind).into())), "{error:?}");
            let tail = samples(all);
            assert_eq!(tail.iter().filter(|&&s| s == 0.25).count(), 100);
            assert!(!mic.is_streaming());
        }
    }

    #[test]
    fn a_failure_before_any_sound_gives_only_the_reason_also_after_stop() {
        for stopped in [false, true] {
            let mic = FakeMic::new(16000, 1);
            let (audio, heard) = mpsc::channel();
            let (close, closed) = mpsc::channel();
            let mut close = Some(close);
            let open = |failed| {
                let recorder = mic.open(RecorderConfig::speech(), Some(failed), WAIT);
                if stopped {
                    close = None;
                }
                assert!(mic.report_error(FakeError::DeviceNotAvailable));
                recorder
            };
            record(open, audio, closed);
            let all: Vec<_> = heard.iter().collect();
            assert_eq!(all, [Err(reason(ErrorKind::DeviceLost).into())]);
            assert!(!mic.is_streaming());
        }
    }

    #[test]
    fn a_microphone_that_never_opens_is_told_also_after_stop() {
        let mic = FakeMic::new(16000, 1);
        let held = mic.hang_next_start();
        let (audio, heard) = mpsc::channel();
        let (_, closed) = mpsc::channel();
        let short = Duration::from_millis(20);
        let open = |failed| mic.open(RecorderConfig::speech(), Some(failed), short);
        record(open, audio, closed);
        held.release();
        let all: Vec<_> = heard.iter().collect();
        assert_eq!(all, [Err(reason(ErrorKind::OpenTimedOut).into())]);
    }

    #[test]
    fn stop_while_opening_gives_an_empty_recording_and_closes_the_microphone() {
        // The device opens, but gives no sound before the stop is through.
        let mic = FakeMic::new(16000, 1);
        let (audio, heard) = mpsc::channel();
        let (close, closed) = mpsc::channel();
        let open = |failed| {
            let recorder = mic.open(RecorderConfig::speech(), Some(failed), WAIT);
            drop(close);
            recorder
        };
        record(open, audio, closed);
        assert_eq!(heard.iter().count(), 0);
        assert!(!mic.is_streaming());
    }

    #[test]
    fn cancel_while_opening_closes_the_microphone_also_when_it_then_fails() {
        for fails in [false, true] {
            let mic = FakeMic::new(16000, 1);
            let (audio, heard) = mpsc::channel();
            let (close, closed) = mpsc::channel();
            let open = |failed| {
                let recorder = mic.open(RecorderConfig::speech(), Some(failed), WAIT);
                drop((close, heard));
                if fails {
                    assert!(mic.report_error(FakeError::DeviceNotAvailable));
                }
                recorder
            };
            record(open, audio, closed);
            assert!(!mic.is_streaming());
        }
    }

    #[test]
    fn a_second_recording_can_follow_at_once_and_has_only_its_own_audio() {
        let mic = FakeMic::new(16000, 1);
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        assert!(mic.push(&[0.25; 700]));
        drop(close);
        let first = samples(rest(&mic, &heard, &[0.25]));
        assert!(first.iter().filter(|&&s| s == 0.25).count() >= 700);

        // The end of the audio says that the microphone is closed: the fake one is
        // busy otherwise.
        let (close, heard) = run(&mic);
        play(&mic, &heard);
        assert!(mic.push(&[0.75; 700]));
        drop(close);
        let second = samples(rest(&mic, &heard, &[0.0]));
        assert!(!second.contains(&0.25), "audio of the first recording");
        assert_eq!(second.iter().filter(|&&s| s == 0.75).count(), 700);
    }

    #[test]
    fn every_device_format_arrives_as_16_khz_mono() {
        for (rate, channels) in [
            (8000, 1),
            (16000, 2),
            (44100, 1),
            (44100, 2),
            (48000, 1),
            (48000, 2),
        ] {
            let mic = FakeMic::new(rate, channels);
            let (close, heard) = run(&mic);
            play(&mic, &heard);
            // One second at -0.5, for stereo as the middle of two levels.
            let frame: &[f32] = if channels == 1 {
                &[-0.5]
            } else {
                &[-0.8, -0.2]
            };
            for _ in 0..10 {
                assert!(mic.push(&frame.repeat(rate as usize / 10)));
            }
            drop(close);
            let mut all = samples(rest(&mic, &heard, &[0.0; 2]));
            all.retain(|&s| s < -0.25);
            let wrong = all.len().abs_diff(16000);
            assert!(wrong <= 480, "{rate} Hz, {channels}: {}", all.len());
            let level = all.iter().sum::<f32>() / all.len() as f32;
            assert!((level + 0.5).abs() < 0.01, "{rate} Hz, {channels}: {level}");
        }
    }
}
