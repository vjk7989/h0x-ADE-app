//! h0x-voice: turns speech into text for HyperOx.
//! `--wav <file>` plays a file in place of the microphone.

mod engine;
mod phrases;
mod protocol;

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use engine::{Engine, Session};
use protocol::{Command, Event};

/// The helper exits after this long without a recording, giving its memory back.
const IDLE: Duration = Duration::from_secs(5 * 60);
const RATE: u32 = 16000;

struct Recording {
    session: Session,
    /// Gone once stopped; dropping it ends the source thread.
    audio: Option<Receiver<Vec<f32>>>,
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
            _ if !waiting.is_empty() => Duration::ZERO,
            Some(r) if r.session.busy() => Duration::ZERO,
            Some(_) => Duration::from_millis(20),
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
            }
        }
        waiting.extend(lines.try_iter());
        let was_recording = recording.is_some();
        // All waiting commands come before the next engine run.
        while let Some(line) = waiting.front() {
            // A new start waits: the stopped recording still owes its text.
            if stopping(&recording) && matches!(protocol::parse(line), Ok(Command::Start { .. })) {
                break;
            }
            listen(&mut recording);
            command(line, &mut recording, &mut engine, wav.as_deref());
            waiting.pop_front();
        }
        listen(&mut recording);
        step(&mut recording, &mut engine, &lines, &mut waiting);
        if recording.is_some() || was_recording {
            idle_since = Instant::now();
        } else if idle_since.elapsed() >= IDLE {
            break;
        }
    }
}

fn stopping(recording: &Option<Recording>) -> bool {
    recording.as_ref().is_some_and(|r| r.session.stopping())
}

/// Whether a waiting cancel is meant for this recording: one after a new start is not.
fn cancelled(waiting: &VecDeque<Vec<u8>>, mut stopped: bool) -> bool {
    for line in waiting {
        match protocol::parse(line) {
            Ok(Command::Cancel) => return true,
            Ok(Command::Stop) => stopped = true,
            Ok(Command::Start { .. }) if stopped => return false,
            _ => {}
        }
    }
    false
}

fn command(
    line: &[u8],
    recording: &mut Option<Recording>,
    engine: &mut Engine,
    wav: Option<&Path>,
) {
    match protocol::parse(line) {
        Err(reason) => send(&Event::Error { reason }),
        Ok(Command::Start { model }) => {
            if recording.is_some() {
                let reason = "already listening".into();
                return send(&Event::Error { reason });
            }
            match start(&model, engine, wav) {
                Ok(r) => *recording = Some(r),
                Err(reason) => send(&Event::Error { reason }),
            }
        }
        Ok(Command::Stop) => match recording {
            None => send(&Event::Final {
                text: String::new(),
            }),
            Some(r) if !r.session.stopping() => {
                r.audio = None;
                r.session.stop();
            }
            Some(_) => {}
        },
        Ok(Command::Cancel) => *recording = None,
    }
}

fn start(model: &str, engine: &mut Engine, wav: Option<&Path>) -> Result<Recording, String> {
    if !processor_is_new_enough() {
        return Err("this computer's processor is too old for voice typing".into());
    }
    // The source opens first, so words said while the model loads are kept.
    let audio = source(wav)?;
    engine.load(model)?;
    Ok(Recording {
        session: Session::new(),
        audio: Some(audio),
        heard: Vec::new(),
        level_at: Instant::now(),
    })
}

/// Takes in the audio that has arrived and reports how loud it was.
fn listen(recording: &mut Option<Recording>) {
    let Some(r) = recording else { return };
    let Some(audio) = &r.audio else { return };
    for chunk in audio.try_iter() {
        r.session.push(&chunk);
        r.heard.extend(chunk);
    }
    if !r.heard.is_empty() && r.level_at.elapsed() >= Duration::from_millis(100) {
        // Speech sits well below full scale, hence the gain.
        let level = (phrases::rms(&r.heard) * 5.0).min(1.0);
        send(&Event::Level { level });
        r.heard.clear();
        r.level_at = Instant::now();
    }
}

/// One engine run. Its result is not sent if the recording was cancelled meanwhile.
fn step(
    recording: &mut Option<Recording>,
    engine: &mut Engine,
    lines: &Receiver<Vec<u8>>,
    waiting: &mut VecDeque<Vec<u8>>,
) {
    let Some(r) = recording else { return };
    let event = match r.session.step(|samples| engine.transcribe(samples)) {
        Ok(Some(event)) => event,
        Ok(None) => return,
        Err(reason) => Event::Error { reason },
    };
    waiting.extend(lines.try_iter());
    if cancelled(waiting, r.session.stopping()) {
        // The cancel, handled in its turn, drops the recording.
        return;
    }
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

/// Sends 16 kHz mono samples into a channel, as fast as they are spoken.
fn source(wav: Option<&Path>) -> Result<Receiver<Vec<f32>>, String> {
    let path = wav.ok_or("no microphone support yet")?;
    let samples = read_wav(path)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let start = Instant::now();
        let chunk = RATE as usize / 10;
        for (i, part) in samples.chunks(chunk).enumerate() {
            let due = Duration::from_millis(100) * (i as u32 + 1);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
            if tx.send(part.to_vec()).is_err() {
                break;
            }
        }
    });
    Ok(rx)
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
