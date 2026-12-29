//! Runs the real helper program. The tests that need a speech model run only when
//! H0X_VOICE_TEST_MODEL and H0X_VOICE_TEST_WAV (jfk.wav, 11 s) are set.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use flate2::{Compression, read::GzEncoder};
use serde_json::{Value, json};

struct Helper {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Vec<u8>>,
}

impl Helper {
    fn new(wav: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_h0x-voice"));
        if let Some(wav) = wav {
            command.arg("--wav").arg(wav);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in stdout.split(b'\n') {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        Helper {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn start(&mut self, model: &Path) {
        self.send(start_line(model).as_bytes());
    }

    /// The next event; None once the helper is gone. Every line must be a JSON event.
    fn event(&self) -> Option<Value> {
        let line = match self.lines.recv_timeout(Duration::from_secs(60)) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => panic!("the helper hangs"),
        };
        Some(checked(&line))
    }

    /// Events up to and with the first of `kind`, without the level and ready events
    /// in between.
    fn until(&self, kind: &str) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let event = self.event();
            let event = event.unwrap_or_else(|| panic!("gone before {kind}, after {seen:?}"));
            let found = event["type"] == kind;
            if found || !matches!(event["type"].as_str(), Some("level" | "ready")) {
                seen.push(event);
            }
            if found {
                return seen;
            }
        }
    }

    /// Closes stdin: the exit code and what was still said.
    fn end(mut self) -> (Option<i32>, Vec<Value>) {
        self.stdin = None;
        let rest = std::iter::from_fn(|| self.event());
        let rest = rest.filter(|e| e["type"] != "level" && e["type"] != "ready");
        let rest = rest.collect();
        (self.child.wait().unwrap().code(), rest)
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn checked(line: &[u8]) -> Value {
    let shown = String::from_utf8_lossy(line);
    let event: Value = serde_json::from_slice(line).unwrap_or_else(|e| panic!("{e}: {shown}"));
    match event["type"].as_str() {
        Some("level") => {
            let level = event["level"].as_f64().unwrap();
            assert!((0.0..=1.0).contains(&level), "{shown}");
        }
        Some("ready" | "partial" | "final" | "error") => {}
        _ => panic!("not an event: {shown}"),
    }
    event
}

fn start_line(model: &Path) -> String {
    json!({"type": "start", "model": model.to_str().unwrap()}).to_string() + "\n"
}

fn final_text(text: &str) -> Value {
    json!({"type": "final", "text": text})
}

/// A fresh folder in the target dir, removed at the end of the test.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("voice {} {name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wav(channels: u16, rate: u32, bits: u16, samples: usize) -> Vec<u8> {
    let mut out = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    let frame = channels * bits / 8;
    out.extend((rate * u32::from(frame)).to_le_bytes());
    out.extend(frame.to_le_bytes());
    out.extend(bits.to_le_bytes());
    out.extend(b"data");
    out.extend((samples as u32 * 2).to_le_bytes());
    out.resize(out.len() + samples * 2, 0);
    out
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut packed = Vec::new();
    let mut packer = GzEncoder::new(bytes, Compression::fast());
    packer.read_to_end(&mut packed).unwrap();
    packed
}

/// The real model and jfk.wav, or None with a note.
fn real() -> Option<(PathBuf, PathBuf)> {
    let get = |name| std::env::var_os(name).map(PathBuf::from);
    let both = get("H0X_VOICE_TEST_MODEL").zip(get("H0X_VOICE_TEST_WAV"));
    if both.is_none() {
        eprintln!("skipped: H0X_VOICE_TEST_MODEL and H0X_VOICE_TEST_WAV are not set");
    }
    both
}

#[test]
fn bad_lines_give_an_error_each_and_the_helper_goes_on() {
    let mut h = Helper::new(None);
    let long = [vec![b'x'; 3_000_000], vec![b'\n']].concat();
    let bad: [&[u8]; 9] = [
        b"\n",
        b"\r\n",
        b"not json\n",
        b"{\"type\":\"dance\"}\n",
        b"{\"type\":\"cancel\"}\n",
        b"{\"type\":\"start\"}\n",
        b"{\"type\":\"start\",\"model\":[]}\n",
        b"\xff\xfe\0\n",
        &long,
    ];
    for line in bad {
        h.send(line);
        let shown = String::from_utf8_lossy(&line[..line.len().min(40)]);
        let event = h.event().unwrap();
        assert_eq!(event["type"], "error", "{shown}");
        assert!(!event["reason"].as_str().unwrap().is_empty(), "{shown}");
        assert_eq!(event["ended"], false, "{shown}");
    }
    // Stop without start gives an empty final, even without a line end.
    h.send(b"{\"type\":\"stop\"}");
    assert_eq!(h.end(), (Some(0), vec![final_text("")]));
}

#[test]
fn closing_stdin_ends_an_idle_helper() {
    assert_eq!(Helper::new(None).end(), (Some(0), vec![]));
}

#[test]
fn an_unusable_model_is_an_error_and_the_helper_goes_on() {
    let dir = Folder::new("models");
    let sound = dir.file("ok.wav", &wav(1, 16000, 16, 1600));
    let mut header = b"GGUF\x03\0\0\0".to_vec();
    header.extend([0xff; 64]);
    let models = [
        PathBuf::new(),
        dir.0.join("missing.gguf"),
        dir.0.clone(),
        dir.file("empty.gguf", b""),
        dir.file("text.gguf", &b"<html>not found</html>".repeat(500)),
        dir.file("header.gguf", &header),
    ];
    let mut h = Helper::new(Some(&sound));
    for model in &models {
        h.start(model);
        // The sound may be heard before the model turns out to be unusable.
        let events = h.until("error");
        assert_eq!(events.len(), 1, "{model:?}: {events:?}");
        let event = &events[0];
        assert_eq!(event["ended"], true, "{model:?}");
        let reason = event["reason"].as_str().unwrap();
        assert!(reason.contains("model"), "{model:?}: {reason}");
    }
    h.send(b"{\"type\":\"stop\"}\n");
    assert_eq!(h.end(), (Some(0), vec![final_text("")]));
}

#[test]
fn a_damaged_tinyasr_model_is_an_error_and_the_helper_goes_on() {
    let dir = Folder::new("Zoë 语音 tiny");
    let sound = dir.file("ok.wav", &wav(1, 16000, 16, 1600));
    let packed = gzip(&b"<html>not found</html>".repeat(500));
    let mut bad_sum = packed.clone();
    let sum = bad_sum.len() - 8;
    bad_sum[sum] ^= 1;
    let damaged = [
        dir.file("empty.tzf.gz", b""),
        dir.file("text.tzf.gz", &b"<html>not found</html>".repeat(500)),
        dir.file("magic.tzf.gz", &packed[..2]),
        dir.file("head.tzf.gz", &packed[..10]),
        dir.file("cut.tzf.gz", &packed[..packed.len() / 2]),
        dir.file("no-sum.tzf.gz", &packed[..sum]),
        dir.file("bad-sum.tzf.gz", &bad_sum),
        dir.file("garbage.tzf.gz", &packed),
        dir.file("nothing.tzf.gz", &gzip(b"")),
        dir.file("name-only.tzf.gz", &gzip(b"TZF7")),
        dir.file(
            "no-tensors.tzf.gz",
            &gzip(b"TZF7\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        ),
        dir.file("huge.tzf.gz", &gzip(&[&b"TZF7"[..], &[0xff; 64]].concat())),
        dir.file("not-packed.tzf.gz", b"TZF7\0\0\0\0"),
    ];
    let missing = [dir.0.join("missing.tzf.gz"), dir.0.join("folder.tzf.gz")];
    std::fs::create_dir(&missing[1]).unwrap();
    // The end of the name chooses the engine, not what is in the file.
    let other = dir.file("tiny.tzf.gz.gguf", &gzip(b"TZF7"));

    let mut h = Helper::new(Some(&sound));
    let mut reason = |model: &Path| {
        h.start(model);
        // The sound may be heard before the model turns out to be unusable.
        let events = h.until("error");
        assert_eq!(events.len(), 1, "{model:?}: {events:?}");
        assert_eq!(events[0]["ended"], true, "{model:?}");
        events[0]["reason"].as_str().unwrap().to_owned()
    };
    let failed = "the speech model could not be loaded: ";
    for model in &damaged {
        let reason = reason(model);
        let why = reason.strip_prefix(failed);
        assert!(why.is_some_and(|w| !w.is_empty()), "{model:?}: {reason}");
    }
    for model in &missing {
        let path = model.to_str().unwrap();
        let expected = format!("the speech model file is missing: {path}");
        assert_eq!(reason(model), expected);
    }
    let (tiny, other) = (reason(&damaged[9]), reason(&other));
    assert_eq!(tiny, format!("{failed}model file: truncated"));
    assert!(other.starts_with(failed) && other != tiny, "{other}");
    h.send(b"{\"type\":\"stop\"}\n");
    assert_eq!(h.end(), (Some(0), vec![final_text("")]));
}

#[test]
#[ignore = "needs H0X_VOICE_TEST_TINY (en-es-it-pt.tzf.gz) and H0X_VOICE_TEST_WAV (jfk.wav)"]
fn a_whole_tinyasr_model_works_after_cut_ones() {
    let get = |name| PathBuf::from(std::env::var_os(name).expect(name));
    let (model, wav) = (get("H0X_VOICE_TEST_TINY"), get("H0X_VOICE_TEST_WAV"));
    let dir = Folder::new("Zoë Łódź 日本 tiny");
    let linked = dir.0.join("my model.tzf.gz");
    std::fs::hard_link(&model, &linked).unwrap();
    let packed = std::fs::read(&model).unwrap();
    let mut whole = Vec::new();
    let mut unpacker = flate2::read::GzDecoder::new(&packed[..]);
    unpacker.read_to_end(&mut whole).unwrap();

    let mut h = Helper::new(Some(&wav));
    let mut refused = |bytes: &[u8], what: &str| {
        h.start(&dir.file("cut.tzf.gz", bytes));
        let events = h.until("error");
        assert_eq!(events.len(), 1, "{what}: {events:?}");
        assert_eq!(events[0]["ended"], true, "{what}");
        let reason = events[0]["reason"].as_str().unwrap();
        let failed = "the speech model could not be loaded: ";
        assert!(reason.starts_with(failed), "{what}: {reason}");
    };
    refused(&packed[..4_000_000], "a download that broke off");
    refused(&packed[..packed.len() - 1], "its last byte is gone");
    let len = whole.len();
    for cut in [5, 100, 5_000, len / 4, len / 2, len - 1000, len - 1] {
        refused(&gzip(&whole[..cut]), &format!("{cut} of {len} bytes"));
    }

    h.start(&linked);
    let events = h.until("partial");
    assert_eq!(events.len(), 1, "{events:?}");
    h.send(b"{\"type\":\"stop\"}\n");
    let (code, events) = h.end();
    assert_eq!(code, Some(0));
    let text = events.last().unwrap()["text"].as_str().unwrap();
    assert!(!text.is_empty(), "{events:?}");
}

#[test]
fn an_unusable_sound_source_is_an_error_and_the_helper_goes_on() {
    let dir = Folder::new("wavs");
    let good = wav(1, 16000, 16, 1600);
    let mut no_format = good.clone();
    no_format[12..16].copy_from_slice(b"junk");
    // Never without --wav: that would open this computer's microphone.
    let sources = [
        Some(dir.0.join("missing.wav")),
        Some(dir.0.clone()),
        Some(dir.file("empty.wav", b"")),
        Some(dir.file("cut.wav", &good[..30])),
        Some(dir.file("no-data.wav", &good[..36])),
        Some(dir.file("no-format.wav", &no_format)),
        Some(dir.file("stereo.wav", &wav(2, 16000, 16, 1600))),
        Some(dir.file("rate.wav", &wav(1, 44100, 16, 1600))),
        Some(dir.file("bits.wav", &wav(1, 16000, 8, 1600))),
    ];
    for source in &sources {
        let mut h = Helper::new(source.as_deref());
        h.start(&dir.0.join("missing.gguf"));
        let event = h.event().unwrap();
        assert_eq!(event["type"], "error", "{source:?}");
        let reason = event["reason"].as_str().unwrap();
        assert_eq!(event["ended"], true, "{source:?}");
        assert!(reason.contains("WAV"), "{reason}");
        h.send(b"{\"type\":\"stop\"}\n");
        assert_eq!(h.end(), (Some(0), vec![final_text("")]), "{source:?}");
    }
}

#[test]
fn live_words_come_first_and_the_final_has_them_all() {
    let Some((model, wav)) = real() else { return };
    let mut h = Helper::new(Some(&wav));
    h.start(&model);
    // The model is loaded while the sound comes in; either may be told first.
    let (mut level, mut ready) = (false, false);
    while !(level && ready) {
        let event = h.event().unwrap();
        match event["type"].as_str() {
            Some("level") => level = true,
            Some("ready") if !ready => ready = true,
            _ => panic!("{event} before the sound and the model"),
        }
    }
    // The file plays in real time and started before the first level event.
    std::thread::sleep(Duration::from_millis(11_200));
    h.send(b"{\"type\":\"stop\"}\n");
    let events = h.until("final");
    let (end, partials) = events.split_last().unwrap();
    let live = |e: &Value| e["committed"] != "" || e["tentative"] != "";
    assert!(partials.iter().any(live), "no live words: {events:?}");
    let mut committed = "";
    for event in partials {
        assert_eq!(event["type"], "partial", "{events:?}");
        let now = event["committed"].as_str().unwrap();
        assert!(now.starts_with(committed), "{committed:?} became {now:?}");
        committed = now;
    }
    let text = end["text"].as_str().unwrap();
    assert!(text.starts_with(committed), "{committed:?} became {text:?}");

    let plain = text
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), " ");
    let words: Vec<_> = plain.split_whitespace().collect();
    let plain = words.join(" ");
    for part in [
        "my fellow americans",
        "ask not what your country can do for you",
        "ask what you can do for your country",
    ] {
        assert!(plain.contains(part), "{part:?} is not in {text:?}");
    }
    assert!(!words.contains(&"bye"), "{text}");
    assert_eq!(h.end(), (Some(0), vec![]));
}

#[test]
fn recordings_follow_each_other_without_mixing() {
    let Some((model, wav)) = real() else { return };
    let mut h = Helper::new(Some(&wav));
    let start = start_line(&model);
    let stop = "{\"type\":\"stop\"}\n";
    // Stopped at once, then after 0.1 s: too short for any word.
    h.send(format!("{start}{stop}").as_bytes());
    assert_eq!(h.until("final"), [final_text("")]);
    h.start(&model);
    h.until("level");
    h.send(stop.as_bytes());
    assert_eq!(h.until("final"), [final_text("")]);

    // A second start is refused and the first goes on.
    h.send(format!("{start}{stop}{start}{start}").as_bytes());
    let events = h.until("error");
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0], final_text(""));
    // It is about the refused start, not the recording.
    assert_eq!(events[1]["ended"], false);
    h.until("partial");

    // Stopped twice, and started again before the text is ready.
    h.send(format!("{stop}{stop}{start}").as_bytes());
    let events = h.until("final");
    assert_ne!(events.last(), Some(&final_text("")), "the words are gone");
    let events = h.until("partial");
    assert_eq!(events.len(), 1, "one final for two stops: {events:?}");

    assert_eq!(h.end(), (Some(0), vec![]), "closed while listening");
}

#[test]
fn a_stopped_recording_is_finished_after_stdin_closes() {
    let Some((model, wav)) = real() else { return };
    // Also the paths: spaces and letters outside the Windows code page.
    let dir = Folder::new("Zoë Łódź 日本");
    let (linked, sound) = (dir.0.join("my model.gguf"), dir.0.join("klang ü.wav"));
    std::fs::hard_link(&model, &linked).unwrap();
    std::fs::hard_link(&wav, &sound).unwrap();
    // A download that broke off.
    let mut head = Vec::new();
    let file = std::fs::File::open(&model).unwrap();
    file.take(4_000_000).read_to_end(&mut head).unwrap();
    let cut = dir.file("cut.gguf", &head);

    let mut h = Helper::new(Some(&sound));
    h.start(&cut);
    // The sound may be heard before the model turns out to be unusable.
    let events = h.until("error");
    assert_eq!(events.len(), 1, "died on a cut model: {events:?}");
    assert_eq!(events[0]["ended"], true);
    h.start(&linked);
    let events = h.until("partial");
    assert_eq!(events.len(), 1, "{events:?}");
    h.send(b"{\"type\":\"stop\"}\n");
    let (code, events) = h.end();
    assert_eq!(code, Some(0));
    let text = events.last().unwrap()["text"].as_str().unwrap();
    assert!(!text.is_empty(), "{events:?}");
}

#[test]
fn each_recording_is_told_once_that_the_model_is_ready_before_its_words() {
    let Some((model, wav)) = real() else { return };
    let mut h = Helper::new(Some(&wav));
    // The model is loaded for the first, and still there for the second.
    for recording in 1..=2 {
        h.start(&model);
        let mut told: Vec<String> = Vec::new();
        while told.last().is_none_or(|kind| kind != "final") {
            let event = h.event().unwrap();
            let kind = event["type"].as_str().unwrap();
            if kind == "partial" && !told.iter().any(|kind| kind == "partial") {
                h.send(b"{\"type\":\"stop\"}\n");
            }
            if kind != "level" {
                told.push(kind.to_owned());
            }
        }
        assert_eq!(told[0], "ready", "{recording}: {told:?}");
        let ready = told.iter().filter(|kind| *kind == "ready").count();
        assert_eq!(ready, 1, "{recording}: {told:?}");
        assert!(told.len() > 2, "{recording}: no words: {told:?}");
    }
    assert_eq!(h.end(), (Some(0), vec![]));
}
