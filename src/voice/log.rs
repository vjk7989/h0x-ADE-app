//! What went wrong with voice typing, for finding out why: `<app home>/logs/voice.log`
//! (VADR-33). Only a time and words checked here go in: never audio, what was said,
//! or the name of a file or a device.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::helper::Why;

/// The file stays under this: past it, the older half goes.
const MOST: usize = 64 * 1024;

/// Notes one failure at `stage`. A log that cannot be written is let be.
pub fn failure(path: &Path, stage: &str, why: &Why) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut line = format!("{} {stage}", crate::analytics::iso8601(now.as_millis() as u64));
    // A short word and short numbers: no path or name passes.
    let word = |v: &Value, ok: fn(u8) -> bool| v.as_str().map(str::to_owned).or_else(|| v.as_i64().map(|n| n.to_string())).filter(|s| (1..=24).contains(&s.len()) && s.bytes().all(ok));
    let digit = |b: u8| b.is_ascii_digit() || b == b'-';
    for (name, value) in [
        ("kind", why.kind.as_ref().and_then(|v| word(v, |b| b.is_ascii_alphabetic() || b == b'_' || b == b'-'))),
        ("code", why.code.as_ref().and_then(|v| word(v, digit))),
        ("tries", why.tries.as_ref().and_then(|v| word(v, digit))),
    ] {
        if let Some(value) = value {
            line.push_str(&format!(" {name}={value}"));
        }
    }
    line.push('\n');
    let _ = append(path, line.as_bytes());
}

fn append(path: &Path, line: &[u8]) -> std::io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut all = std::fs::read(path).unwrap_or_default();
    all.extend_from_slice(line);
    if all.len() > MOST {
        // Keeps the newest half of what fits, from the start of a line; old bytes without one all go.
        let (from, old) = (all.len() - MOST / 2, all.len() - line.len());
        let start = all[from..old].iter().position(|&b| b == b'\n').map_or(old, |at| from + at + 1);
        all.drain(..start);
    }
    std::fs::write(path, all)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::{MOST, Why, failure};

    fn fresh(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("h0x-voice-log-file-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder.join("voice.log")
    }

    fn why(kind: Value, code: Value) -> Why {
        Why { kind: Some(kind), code: Some(code), tries: None }
    }

    #[test]
    fn a_log_of_exactly_the_limit_is_kept_whole_and_one_byte_more_costs_the_older_half() {
        let path = fresh("limit");
        failure(&path, "model", &Why::default());
        let line = std::fs::read(&path).unwrap().len();
        for over in [0, 1] {
            let mut old = "0123456\n".repeat(MOST / 8);
            old.truncate(MOST - line + over - 1);
            old.push('\n');
            std::fs::write(&path, &old).unwrap();
            failure(&path, "model", &Why::default());
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(text.ends_with(" model\n"));
            if over == 0 {
                assert!(text.len() == MOST && text.starts_with(&old), "{}", text.len());
            } else {
                assert!(text.len() <= MOST / 2 && text.len() > MOST / 2 - 16 && text.starts_with("0123456\n"), "{}", text.len());
            }
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_log_that_is_not_text_still_takes_the_new_failure() {
        let path = fresh("bytes");
        for old in [vec![], b"\xff\xfe\0\n".to_vec(), b"\xff\n".repeat(MOST), vec![0xff; 100], vec![0xff; 2 * MOST]] {
            std::fs::write(&path, &old).unwrap();
            failure(&path, "helper", &Why::default());
            let new = std::fs::read(&path).unwrap();
            assert!(new.ends_with(b" helper\n") && new.len() <= MOST, "{} bytes of {:?}: {} left", old.len(), old.first(), new.len());
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_log_that_cannot_be_written_is_left_as_it_is() {
        let path = fresh("refused");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        failure(&path, "helper", &Why::default());
        assert!(path.join("inside").is_dir(), "a folder in its place");
        std::fs::remove_dir_all(&path).unwrap();

        std::fs::write(&path, "old\n").unwrap();
        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&path, read_only).unwrap();
        failure(&path, "helper", &Why::default());
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("old\n"));
        std::fs::set_permissions(&path, writable).unwrap();
        // Writable again, it goes on.
        failure(&path, "helper", &Why::default());
        assert!(std::fs::read_to_string(&path).unwrap().ends_with(" helper\n"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn only_a_short_word_and_numbers_pass_into_the_log() {
        let path = fresh("words");
        let long = "a".repeat(25);
        for bad in [json!(""), json!(null), json!(true), json!(1.5), json!(["x"]), json!({"a": "b"}), json!("two words"), json!("a\nb"), json!("a\r"), json!("C:\\mic"), json!("/dev/mic"), json!("mic.wav"), json!("Zoë"), json!("नमस्ते"), json!("Yeti\u{202e}"), json!(long)] {
            let _ = std::fs::remove_file(&path);
            failure(&path, "microphone", &Why { kind: Some(bad.clone()), code: Some(bad.clone()), tries: Some(bad.clone()) });
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text.split_once(' ').unwrap().1, "microphone\n", "{bad}");
        }
        for (kind, code, noted) in [
            (json!("a".repeat(24)), json!("-2004287478"), format!("kind={} code=-2004287478", "a".repeat(24))),
            (json!("Backend"), json!(i64::MIN), format!("kind=Backend code={}", i64::MIN)),
            // A word is no code.
            (json!("open_timed-out"), json!("Yeti"), "kind=open_timed-out".into()),
        ] {
            let _ = std::fs::remove_file(&path);
            failure(&path, "microphone", &why(kind, code));
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text.split_once(' ').unwrap().1, format!("microphone {noted}\n"));
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
