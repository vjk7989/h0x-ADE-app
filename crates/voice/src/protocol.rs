//! JSON lines: commands on stdin, events on stdout.

use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Command {
    Start { model: String },
    Stop,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// The system is asking the person whether the microphone may be used.
    Asking,
    /// The answer was yes. It ends the recording, which heard nothing.
    Allowed,
    /// The model is loaded: once a recording, before any words.
    Ready,
    Level {
        level: f32,
    },
    Partial {
        committed: String,
        tentative: String,
    },
    Final {
        text: String,
    },
    Error {
        reason: String,
        /// Nothing more comes of the recording this was about (VADR-16).
        ended: bool,
        /// Set when it is the microphone that failed.
        #[serde(flatten)]
        fault: Option<Fault>,
    },
}

/// What failed about the microphone, for the app's log: never the platform's
/// text or a device's name.
#[derive(Debug, PartialEq, Serialize)]
pub struct Fault {
    pub kind: String,
    /// The platform's number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<i64>,
    /// How often the microphone was asked to open.
    pub tries: u32,
}

pub fn parse(line: &[u8]) -> Result<Command, String> {
    let line = std::str::from_utf8(line).map_err(|_| "the command is not UTF-8 text")?;
    serde_json::from_str(line).map_err(|e| format!("unknown command: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands() {
        assert_eq!(
            parse(br#"{"type":"start","model":"m.gguf"}"#),
            Ok(Command::Start {
                model: "m.gguf".into()
            })
        );
        assert_eq!(parse(b"{\"type\":\"stop\"}\r\n"), Ok(Command::Stop));
        assert!(parse(br#"{"type":"dance"}"#).is_err());
        assert!(parse(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn writes_events() {
        for (event, line) in [
            (Event::Asking, r#"{"type":"asking"}"#),
            (Event::Allowed, r#"{"type":"allowed"}"#),
            (Event::Ready, r#"{"type":"ready"}"#),
        ] {
            assert_eq!(serde_json::to_string(&event).unwrap(), line);
        }
        let fault = |code| {
            Some(Fault {
                kind: "Backend".into(),
                code,
                tries: 11,
            })
        };
        for (fault, more) in [
            (None, ""),
            (fault(None), r#","kind":"Backend","tries":11"#),
            (
                fault(Some(-50)),
                r#","kind":"Backend","code":-50,"tries":11"#,
            ),
        ] {
            let event = Event::Error {
                reason: "no".into(),
                ended: true,
                fault,
            };
            assert_eq!(
                serde_json::to_string(&event).unwrap(),
                format!(r#"{{"type":"error","reason":"no","ended":true{more}}}"#)
            );
        }
        let event = Event::Final { text: "hi".into() };
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"final","text":"hi"}"#
        );
    }

    #[test]
    fn rejects_malformed_commands() {
        let bad: [&[u8]; 17] = [
            b"",
            b"\n",
            b"\r\n",
            b"{",
            b"null",
            b"5",
            b"\"stop\"",
            b"{}",
            br#"{"type":null}"#,
            br#"{"type":7}"#,
            br#"{"type":"Stop"}"#,
            br#"{"model":"m.gguf"}"#,
            br#"{"type":"start"}"#,
            br#"{"type":"start","model":null}"#,
            br#"{"type":"start","model":5}"#,
            br#"{"type":"stop"}{"type":"stop"}"#,
            b"{\"type\":\"start\",\"model\":\"\xff\"}",
        ];
        for line in bad {
            let shown = String::from_utf8_lossy(line);
            let parsed = parse(line);
            assert!(parsed.is_err_and(|r| !r.is_empty()), "{shown:?}");
        }
        assert!(parse("[".repeat(200_000).as_bytes()).is_err());
    }

    #[test]
    fn reads_a_windows_path_with_other_letters() {
        assert_eq!(
            parse(r#"{"type":"start","model":"C:\\Users\\Zoë Ł\\m.gguf"}"#.as_bytes()),
            Ok(Command::Start {
                model: r"C:\Users\Zoë Ł\m.gguf".into()
            })
        );
    }

    #[test]
    fn any_text_stays_on_one_line_and_survives() {
        let text = "say \"né\" \\ 日本 🎤\r\n\t\0 end";
        let events = [
            Event::Final { text: text.into() },
            Event::Error {
                reason: text.into(),
                ended: false,
                fault: None,
            },
            Event::Partial {
                committed: text.into(),
                tentative: text.into(),
            },
        ];
        for (event, field) in events.iter().zip(["text", "reason", "tentative"]) {
            let line = serde_json::to_string(event).unwrap();
            assert!(!line.contains(['\n', '\r']), "{line}");
            let back: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(back[field], text);
        }
    }
}
