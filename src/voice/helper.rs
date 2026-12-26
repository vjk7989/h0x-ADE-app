//! The `h0x-voice` process: commands to its stdin, events from its stdout, both
//! as JSON lines. Nothing said or heard is ever logged.

use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::mpsc;

use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// The system is asking whether the microphone may be used.
    Asking,
    /// It may; the recording ended without hearing anything.
    Allowed,
    /// The model is loaded; once a recording.
    Ready,
    Level { level: f32 },
    Partial { committed: String, tentative: String },
    Final { text: String },
    /// `ended`: nothing more comes of the recording.
    Error {
        reason: String,
        ended: bool,
        #[serde(flatten)]
        why: Why,
    },
}

/// What a failure of the microphone carries besides its reason (VADR-33): the
/// helper is still good for the next start. Without `kind`, it was something else.
#[derive(Debug, Default, PartialEq, Deserialize)]
pub struct Why {
    pub kind: Option<Value>,
    pub code: Option<Value>,
    pub tries: Option<Value>,
}

/// A running helper. Dropping it ends the process and closes `events`.
pub struct Helper {
    child: Child,
    /// Written by a thread of its own: a helper that is busy never holds up the UI.
    lines: mpsc::Sender<String>,
    /// Closed when the helper's output ends.
    pub events: async_channel::Receiver<Event>,
}

/// The helper beside the running program (beside the real one, not a link to it).
/// Empty, which cannot be started, if the program cannot be found.
pub fn program() -> PathBuf {
    let name = format!("h0x-voice{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe().and_then(std::fs::canonicalize).map(|exe| exe.with_file_name(name)).unwrap_or_default()
}

impl Helper {
    #[cfg(test)]
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Starts `program`, or says why it cannot be.
    pub fn spawn(program: &Path, args: &[&str]) -> Result<Helper, String> {
        let mut child = crate::spawn::command(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => "Voice typing's program, h0x-voice, is missing: reinstall Hyper-0x ADE.".to_owned(),
                _ => format!("Voice typing could not start: {e}"),
            })?;
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (lines, queued) = mpsc::channel::<String>();
        let (heard, events) = async_channel::unbounded();
        // Held from here on, so an error below still ends the process.
        let helper = Helper { child, lines, events };
        let failed = |e: std::io::Error| format!("Voice typing could not start: {e}");
        std::thread::Builder::new()
            .name("voice-writer".into())
            .spawn(move || {
                while let Ok(line) = queued.recv() {
                    if stdin.write_all(line.as_bytes()).is_err() {
                        break;
                    }
                }
            })
            .map_err(failed)?;
        std::thread::Builder::new()
            .name("voice-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = Vec::new();
                while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                    if let Ok(event) = serde_json::from_slice(&line)
                        && heard.try_send(event).is_err()
                    {
                        break;
                    }
                    line.clear();
                }
            })
            .map_err(failed)?;
        Ok(helper)
    }

    pub fn start(&self, model: &Path) {
        self.send(json!({ "type": "start", "model": model.to_string_lossy() }));
    }

    pub fn stop(&self) {
        self.send(json!({ "type": "stop" }));
    }

    fn send(&self, command: serde_json::Value) {
        // A helper that is gone shows as `events` closing.
        let _ = self.lines.send(format!("{command}\n"));
    }

    /// Whether one kept from an earlier recording can take the next. What it
    /// still had to say belongs to the earlier one and is thrown away.
    pub fn reusable(&mut self) -> bool {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return false;
        }
        while self.events.try_recv().is_ok() {}
        !self.events.is_closed()
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.events.close();
        while self.events.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Why, program};

    fn event(line: &str) -> Option<Event> {
        serde_json::from_str(line).ok()
    }

    #[test]
    fn an_event_needs_all_its_fields_and_may_have_more() {
        let lost = |ended| Some(Event::Error { reason: "lost".into(), ended, why: Why::default() });
        assert_eq!(event(r#"{"type":"error","reason":"lost","ended":true}"#), lost(true));
        assert_eq!(event(r#"{"ended":false,"reason":"lost","type":"error","new":7}"#), lost(false));
        let why = Why { kind: Some("backend".into()), code: Some("7".into()), tries: Some(10.into()) };
        assert_eq!(event(r#"{"type":"error","reason":"lost","ended":true,"kind":"backend","code":"7","tries":10}"#), Some(Event::Error { reason: "lost".into(), ended: true, why }));
        assert_eq!(event("{\"type\":\"level\",\"level\":1}\r\n"), Some(Event::Level { level: 1.0 }));
        assert_eq!(event(r#"{"type":"asking"}"#), Some(Event::Asking));
        assert_eq!(event(r#"{"type":"ready"}"#), Some(Event::Ready));
        assert_eq!(event(r#"{"type":"allowed","new":1}"#), Some(Event::Allowed));
        for bad in [
            "",
            "{}",
            r#"{"type":"error","reason":"lost"}"#,
            r#"{"type":"error","reason":"lost","ended":null}"#,
            r#"{"type":"error","ended":true}"#,
            r#"{"type":"partial","committed":"one"}"#,
            r#"{"type":"final","text":null}"#,
            r#"{"type":"Final","text":"one"}"#,
            r#"{"type":"final","text":"one"}{"type":"final","text":"two"}"#,
        ] {
            assert_eq!(event(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_program_is_beside_the_running_one() {
        let program = program();
        assert_eq!(program.file_stem().unwrap(), "h0x-voice");
        assert_eq!(program.extension().is_some(), cfg!(windows));
        assert_eq!(program.parent().unwrap(), std::env::current_exe().unwrap().canonicalize().unwrap().parent().unwrap());
    }
}
