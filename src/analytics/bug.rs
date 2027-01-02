//! Bug reports a person sends. Each waits in `reports/bug-<ms>-<number>.json`, its pictures
//! beside it as `.p<n>.json`, written before it. The words are written once ahead of the pictures,
//! marked `pictures_missing`: if the app ends then, they go out saying so. One report is one request. Sent whatever the sharing setting says. A report given
//! up on is renamed to `.unsent`, and to `.told` once the window has said so.

use super::{Analytics, FILES, GLOBAL, REFUSED, iso8601, now_ms, post};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;

/// The report's own file is there but is no longer an event.
const DAMAGED: &str = "damaged report file";

/// Reports kept while offline: the oldest go first.
const WAITING_MAX: usize = 20;
const PICTURES_MAX: usize = 3;
/// One upload at a time, and no report is pushed out while one goes.
static SENDING: Mutex<()> = Mutex::new(());
/// Reports a press of Send still works on: the flusher leaves them.
static PRESSED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

struct Pressed(PathBuf);

impl Pressed {
    fn new(report: PathBuf) -> Self {
        PRESSED.lock().unwrap_or_else(|e| e.into_inner()).push(report.clone());
        Self(report)
    }

    fn holds(report: &PathBuf) -> bool {
        PRESSED.lock().unwrap_or_else(|e| e.into_inner()).contains(report)
    }
}

impl Drop for Pressed {
    fn drop(&mut self) {
        PRESSED.lock().unwrap_or_else(|e| e.into_inner()).retain(|r| *r != self.0);
    }
}

type Post<'a> = &'a dyn Fn(&str, &str) -> Result<(), String>;

/// Whether this build takes bug reports itself.
pub fn reporting() -> bool {
    GLOBAL.get().is_some_and(|a| a.token.is_some())
}

/// Keeps the report and tries to send it now: true when PostHog took it, false when it waits.
/// `pictures` makes them base64 JPEG, once the report's words are on the disk.
pub fn bug_report(number: &str, props: Value, pictures: impl FnOnce() -> Result<Vec<String>, String>) -> Result<bool, String> {
    let a = GLOBAL.get().ok_or("This build cannot send reports.")?;
    a.bug_with(number, props, pictures, &post)
}

/// Keeps the words of a report that failed after its window was closed; the notice names it,
/// so no later window does. False when they could not be written.
pub fn keep_unsent(number: &str, props: &Value) -> bool {
    let Some(a) = GLOBAL.get() else { return false };
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let file = a.reports().join(format!("bug-{:013}-{number}.told", now_ms()));
    let written = std::fs::create_dir_all(a.reports()).and_then(|()| crate::persist::write_atomic(&file, props.to_string()));
    written.inspect_err(|e| tracing::warn!("unsent report {number} not kept: {e}")).is_ok()
}

/// The id a report goes under: the account's, else the install's.
pub fn sent_id() -> Option<String> {
    GLOBAL.get().map(Analytics::distinct_id)
}

/// curl never reached a server, so the next report would not either.
fn offline(why: &str) -> bool {
    ["curl: (5)", "curl: (6)", "curl: (7)", "curl: (28) Resolving", "curl: (28) Connection", "curl: (28) Failed to connect"]
        .iter()
        .any(|start| why.starts_with(start))
}

/// A UUID made from `of`: PostHog counts an event sent twice under one id once.
fn uuid(of: &str) -> String {
    use sha2::Digest;
    let mut b = [0_u8; 16];
    b.copy_from_slice(&sha2::Sha256::digest(of.as_bytes())[..16]);
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Sends the reports that wait.
pub fn send_bug_reports() {
    if let Some(a) = GLOBAL.get() {
        a.send_bugs(&post);
    }
}

/// The numbers of the reports given up on since the last call.
pub fn take_unsent() -> Vec<String> {
    GLOBAL.get().map(Analytics::take_unsent).unwrap_or_default()
}

impl Analytics {
    fn take_unsent(&self) -> Vec<String> {
        let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        let mut names: Vec<String> = self
            .report_files()
            .into_iter()
            .filter(|n| n.ends_with(".unsent"))
            .collect();
        names.sort();
        names
            .iter()
            .filter_map(|name| {
                let file = self.reports().join(name);
                std::fs::rename(&file, file.with_extension("told")).ok()?;
                name.strip_suffix(".unsent")?
                    .splitn(3, '-')
                    .nth(2)
                    .map(str::to_owned)
            })
            .collect()
    }

    /// Never sent again: its words stay on this computer and the next window names it.
    fn give_up(&self, stem: &str) {
        let report = self.reports().join(format!("{stem}.json"));
        let _ = std::fs::rename(&report, report.with_extension("unsent"));
        self.remove_bug(stem);
    }

    #[cfg(test)]
    fn bug(&self, number: &str, props: Value, pictures: &[String], send: Post) -> Result<bool, String> {
        self.bug_with(number, props, || Ok(pictures.to_vec()), send)
    }

    fn bug_with(&self, number: &str, props: Value, pictures: impl FnOnce() -> Result<Vec<String>, String>, send: Post) -> Result<bool, String> {
        let stem = format!("bug-{:013}-{number}", now_ms());
        let _pressed = Pressed::new(self.reports().join(&stem));
        let unsaved = |e: std::io::Error| format!("Couldn't save the report: {e}. Your text is still here.");
        // The words first: the app may close while the pictures are made.
        let mut words = props.clone();
        if words["images"].as_u64().is_some_and(|n| n > 0) {
            words["pictures_missing"] = true.into();
        }
        {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            self.write_bug(&stem, number, words, &[]).map_err(unsaved)?;
        }
        let pictures = pictures().inspect_err(|_| self.remove_bug(&stem))?;
        {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            self.write_bug(&stem, number, props, &pictures).map_err(unsaved)?;
        }
        // All of it is on the disk before this waits for another upload.
        let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        match self.send_bug(&stem, send) {
            Ok(()) => Ok(true),
            Err(e) if e.starts_with(REFUSED) => {
                self.remove_bug(&stem);
                tracing::warn!("bug report refused: {e}");
                Err("The server did not take the report. Your text is still here.".into())
            }
            Err(e) if e == DAMAGED => {
                self.remove_bug(&stem);
                Err("The report could not be read back from the disk. Your text is still here.".into())
            }
            Err(e) => {
                tracing::warn!("bug report waits: {e}");
                self.make_room(&stem);
                Ok(false)
            }
        }
    }

    #[cfg(test)]
    fn keep_bug(&self, stem: &str, number: &str, props: Value, pictures: &[String]) -> std::io::Result<()> {
        self.write_bug(stem, number, props, pictures)?;
        self.make_room(stem);
        Ok(())
    }

    /// Only for a `stem` that waits: one that is sent, refused or not saved pushes none out.
    fn make_room(&self, stem: &str) {
        let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        let waiting = self.waiting_bugs();
        for old in waiting.iter().filter(|s| *s != stem).take(waiting.len().saturating_sub(WAITING_MAX)) {
            self.give_up(old);
        }
    }

    /// `FILES` is held.
    fn write_bug(&self, stem: &str, number: &str, props: Value, pictures: &[String]) -> std::io::Result<()> {
        std::fs::create_dir_all(self.reports())?;
        let event = |name: &str, n: usize, mut props: Value| {
            props["app_version"] = env!("CARGO_PKG_VERSION").into();
            props["os"] = std::env::consts::OS.into();
            props["arch"] = std::env::consts::ARCH.into();
            json!({ "uuid": uuid(&format!("{stem} {n} {}", self.id)), "event": name, "distinct_id": self.distinct_id(), "timestamp": iso8601(now_ms()), "properties": props }).to_string()
        };
        let mut props = props;
        // Each report is its own issue.
        props["$exception_fingerprint"] = stem.into();
        let write = || {
            for (i, image) in pictures.iter().enumerate() {
                let props =
                    json!({ "number": number, "n": i + 1, "of": pictures.len(), "image": image });
                let file = self.reports().join(format!("{stem}.p{}.json", i + 1));
                crate::persist::write_atomic(&file, event("bug_report_image", i + 1, props))?;
            }
            crate::persist::write_atomic(
                &self.reports().join(format!("{stem}.json")),
                event("$exception", 0, props),
            )
        };
        write().inspect_err(|_| self.remove_bug(stem))
    }

    /// The stems of the complete reports, oldest first.
    fn waiting_bugs(&self) -> Vec<String> {
        let mut stems: Vec<String> = self
            .report_files()
            .into_iter()
            .filter_map(|n| {
                n.strip_suffix(".json")
                    .filter(|s| !s.contains('.'))
                    .map(str::to_owned)
            })
            .collect();
        stems.sort();
        stems
    }

    fn report_files(&self) -> Vec<String> {
        std::fs::read_dir(self.reports())
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .filter(|n| n.starts_with("bug-"))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn bug_files(&self, stem: &str) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = (1..=PICTURES_MAX)
            .map(|n| self.reports().join(format!("{stem}.p{n}.json")))
            .collect();
        files.push(self.reports().join(format!("{stem}.json")));
        files
    }

    fn remove_bug(&self, stem: &str) {
        for file in self.bug_files(stem) {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Sends one report with its pictures in one request, and removes them once taken.
    fn send_bug(&self, stem: &str, send: Post) -> Result<(), String> {
        let Some(token) = &self.token else {
            return Err("no token".into());
        };
        let read = |p: &PathBuf| serde_json::from_str::<Value>(&std::fs::read_to_string(p).ok()?).ok();
        let mut files = self.bug_files(stem);
        let report = files.pop().and_then(|p| read(&p)).ok_or(DAMAGED)?;
        let mut events: Vec<Value> = files.iter().filter_map(read).collect();
        events.push(report);
        send(&format!("{}/batch/", self.host), &json!({ "api_key": token, "batch": events }).to_string())?;
        self.remove_bug(stem);
        Ok(())
    }

    fn send_bugs(&self, send: Post) {
        let stems = {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            let stems = self.waiting_bugs();
            let mut told: Vec<String> = self.report_files().into_iter().filter(|n| n.ends_with(".told")).collect();
            told.sort();
            for old in told.iter().rev().skip(WAITING_MAX) {
                let _ = std::fs::remove_file(self.reports().join(old));
            }
            // Pictures without their report, and temporary files, are from a write that was cut short.
            for name in self.report_files() {
                let orphan = name.split_once(".p").is_some_and(|(stem, _)| name.ends_with(".json") && !stems.iter().any(|s| s == stem));
                if orphan || name.contains(".tmp.") {
                    let _ = std::fs::remove_file(self.reports().join(&name));
                }
            }
            stems
        };
        for stem in stems {
            // Held for one report only, so a press of Send waits for one upload at most.
            let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
            if Pressed::holds(&self.reports().join(&stem)) {
                continue;
            }
            match self.send_bug(&stem, send) {
                Ok(()) => {}
                Err(e) if e.starts_with(REFUSED) || e == DAMAGED => {
                    tracing::warn!("bug report given up: {e}");
                    self.give_up(&stem);
                }
                Err(e) if offline(&e) => break,
                Err(e) => tracing::warn!("bug report waits: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn app(name: &str) -> Analytics {
        let dir = std::env::temp_dir().join(format!("h0x-bug-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Analytics {
            share: Mutex::new(super::super::Share::load(&dir)),
            dir,
            token: Some("test-token".into()),
            host: "https://example.test".into(),
            id: "ab".repeat(16),
            account: Mutex::new(None),
        }
    }

    #[test]
    fn a_report_that_cannot_go_waits_and_goes_out_once_with_its_pictures_first() {
        let a = app("waits");
        let props = json!({ "number": "HX-TEST", "text": "x".repeat(4000) });
        let sent = a.bug(
            "HX-TEST",
            props,
            &["aaaa".into(), "bbbb".into()],
            &|_, _| Err("offline".into()),
        );
        assert_eq!(sent, Ok(false));
        assert_eq!(a.report_files().len(), 3);
        // The quit flush leaves bug reports alone.
        a.flush(&|_, body| panic!("{body}"));
        let seen = RefCell::new(Vec::new());
        let take = |_: &str, body: &str| {
            seen.borrow_mut()
                .push(serde_json::from_str::<Value>(body).unwrap());
            Ok(())
        };
        a.send_bugs(&take);
        a.send_bugs(&take);
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 1);
        let batch = seen[0]["batch"].as_array().unwrap();
        let names: Vec<_> = batch.iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["bug_report_image", "bug_report_image", "$exception"]
        );
        assert_eq!(
            (&batch[1]["properties"]["n"], &batch[1]["properties"]["of"]),
            (&json!(2), &json!(2))
        );
        assert_eq!(
            batch[2]["properties"]["text"].as_str().unwrap().len(),
            4000,
            "not cut to 500"
        );
        assert!(a.report_files().is_empty());
    }

    #[test]
    fn a_refused_report_is_an_error_and_pictures_without_a_report_are_cleared() {
        let a = app("refused");
        let refused = a.bug("HX-TEST", json!({}), &[], &|_, _| {
            Err(format!("{REFUSED}HTTP 401"))
        });
        assert!(refused.is_err());
        assert!(a.report_files().is_empty());
        std::fs::write(a.reports().join("bug-1-HX-HALF.p1.json"), "{}").unwrap();
        a.send_bugs(&|_, body| panic!("{body}"));
        assert!(a.report_files().is_empty());
    }

    #[test]
    fn at_most_20_reports_wait_and_the_oldest_go() {
        let a = app("cap");
        for i in 0..23 {
            a.keep_bug(
                &format!("bug-{i:013}-HX-TEST"),
                "HX-TEST",
                json!({}),
                &["a".into()],
            )
            .unwrap();
        }
        let waiting = a.waiting_bugs();
        assert_eq!(waiting.len(), WAITING_MAX);
        assert_eq!(waiting[0], format!("bug-{:013}-HX-TEST", 3));
        assert_eq!(
            a.report_files().len(),
            2 * WAITING_MAX + 3,
            "the three pushed out are kept to be named"
        );
        assert_eq!(a.take_unsent(), ["HX-TEST"; 3]);
        assert!(a.take_unsent().is_empty(), "said once");
    }

    #[test]
    fn a_waiting_report_the_server_refuses_is_named_once_and_not_sent_again() {
        let a = app("later");
        assert_eq!(
            a.bug(
                "HX-LATE",
                json!({ "text": "words" }),
                &["a".into()],
                &|_, _| Err("offline".into())
            ),
            Ok(false)
        );
        a.send_bugs(&|_, _| Err(format!("{REFUSED}HTTP 413")));
        a.send_bugs(&|_, body| panic!("{body}"));
        let kept = a.report_files();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(
            std::fs::read_to_string(a.reports().join(&kept[0]))
                .unwrap()
                .contains("words")
        );
        assert_eq!(a.take_unsent(), ["HX-LATE"]);
        assert!(a.take_unsent().is_empty());
    }

    fn batch(body: &str) -> Vec<Value> {
        let body: Value = serde_json::from_str(body).unwrap();
        body["batch"].as_array().unwrap().clone()
    }

    /// Something that is not a file stands where `file` should be written.
    fn block(file: &std::path::Path) {
        std::fs::create_dir_all(file.join("in the way")).unwrap();
    }

    #[test]
    fn a_report_goes_with_usage_sharing_off_and_nothing_goes_when_none_was_sent() {
        let a = app("sharing-off");
        a.note_sharing(true, 1);
        a.note_sharing(false, 2);
        a.send_bugs(&|_, body| panic!("{body}"));
        let seen = RefCell::new(Vec::new());
        let sent = a.bug("HX-TEST", json!({ "text": "words" }), &[], &|url, body| {
            seen.borrow_mut().push((url.to_owned(), batch(body)));
            Ok(())
        });
        assert_eq!(sent, Ok(true));
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0, "https://example.test/batch/");
        assert_eq!(seen[0].1[0]["event"], "$exception");
        assert_eq!(seen[0].1[0]["properties"]["text"], "words");
        assert!(a.report_files().is_empty());
        assert!(!a.queue().exists(), "no usage event is made of it");
    }

    #[test]
    fn a_refusal_is_said_and_any_other_failure_waits_and_then_goes_once() {
        for code in ["400", "413"] {
            let a = app(code);
            let answer = a.bug("HX-TEST", json!({}), &["a".into()], &|_, _| {
                Err(format!("{REFUSED}HTTP {code}"))
            });
            assert!(
                answer.unwrap_err().contains("Your text is still here"),
                "{code}"
            );
            assert!(a.report_files().is_empty(), "{code}: a new press sends it");
        }
        for (name, why) in [
            ("500", "HTTP 500"),
            ("429", "HTTP 429"),
            ("never", "curl: (28) Operation timed out"),
            ("no-words", ""),
        ] {
            let a = app(name);
            let answer = a.bug("HX-TEST", json!({}), &["a".into()], &|_, _| Err(why.into()));
            assert_eq!(answer, Ok(false), "{why}: not called sent");
            a.send_bugs(&|_, _| Err(why.into()));
            assert_eq!(a.waiting_bugs().len(), 1, "{why}: still waits");
            let posts = RefCell::new(0);
            let online = |_: &str, body: &str| {
                assert_eq!(batch(body).len(), 2, "{why}");
                *posts.borrow_mut() += 1;
                Ok(())
            };
            a.send_bugs(&online);
            a.send_bugs(&online);
            assert_eq!(posts.into_inner(), 1, "{why}");
        }
    }

    #[test]
    fn a_report_that_cannot_be_saved_is_an_error_and_goes_once_the_folder_is_back() {
        let a = app("no-folder");
        std::fs::write(a.reports(), "a file, not a folder").unwrap();
        let answer = a.bug("HX-TEST", json!({}), &["a".into()], &|_, body| {
            panic!("{body}")
        });
        let why = answer.unwrap_err();
        assert!(
            why.starts_with("Couldn't save the report") && why.contains("Your text is still here"),
            "{why}"
        );
        std::fs::remove_file(a.reports()).unwrap();
        let posts = RefCell::new(0);
        let again = a.bug("HX-TEST", json!({}), &["a".into()], &|_, _| {
            *posts.borrow_mut() += 1;
            Ok(())
        });
        assert_eq!((again, posts.into_inner()), (Ok(true), 1));
    }

    #[test]
    fn a_disk_that_fills_up_between_two_pictures_leaves_no_half_report() {
        let a = app("full-between");
        let stem = "bug-0000000000001-HX-HALF";
        let second = a.reports().join(format!("{stem}.p2.json"));
        block(&second);
        let pictures = ["a".to_owned(), "b".to_owned()];
        assert!(a.keep_bug(stem, "HX-HALF", json!({}), &pictures).is_err());
        std::fs::remove_dir_all(&second).unwrap();
        assert!(a.report_files().is_empty(), "{:?}", a.report_files());
    }

    #[test]
    fn a_report_that_cannot_be_saved_pushes_no_waiting_report_out() {
        let a = app("full-and-20");
        for i in 0..WAITING_MAX {
            a.keep_bug(&format!("bug-{i:013}-HX-WAIT"), "HX-WAIT", json!({}), &[])
                .unwrap();
        }
        let stem = "bug-9000000000000-HX-NEW2";
        block(&a.reports().join(format!("{stem}.p1.json")));
        assert!(
            a.keep_bug(stem, "HX-NEW2", json!({}), &["a".into()])
                .is_err()
        );
        let waiting = a
            .waiting_bugs()
            .iter()
            .filter(|s| s.ends_with("HX-WAIT"))
            .count();
        assert_eq!(waiting, WAITING_MAX, "the new one was not kept");
    }

    #[test]
    fn twenty_waiting_reports_go_oldest_first_and_go_on_after_a_break() {
        let a = app("twenty");
        for i in (0..WAITING_MAX).rev() {
            a.keep_bug(
                &format!("bug-{i:013}-HX-TEST"),
                "HX-TEST",
                json!({ "text": i }),
                &["a".into()],
            )
            .unwrap();
        }
        assert!(a.take_unsent().is_empty(), "20 fit");
        let seen = RefCell::new(Vec::new());
        let send = |body: &str, most: usize| {
            if seen.borrow().len() == most {
                return Err("offline".to_owned());
            }
            let events = batch(body);
            seen.borrow_mut()
                .push(events[1]["properties"]["text"].as_u64().unwrap());
            Ok(())
        };
        a.send_bugs(&|_, body| send(body, 7));
        assert_eq!(a.waiting_bugs().len(), WAITING_MAX - 7);
        a.send_bugs(&|_, body| send(body, usize::MAX));
        assert_eq!(seen.into_inner(), (0..20).collect::<Vec<_>>());
        assert!(a.report_files().is_empty());
    }

    // The app ends in the middle of the upload: nothing after the upload runs.
    #[test]
    fn a_report_cut_short_by_the_end_of_the_app_goes_once_after_the_next_start() {
        let a = app("closed");
        let dir = a.dir.clone();
        let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            a.bug(
                "HX-TEST",
                json!({ "text": "words" }),
                &["a".into()],
                &|_, _| panic!("the app ends here"),
            )
        }));
        assert!(ended.is_err());
        drop(a);
        let next = Analytics {
            share: Mutex::new(super::super::Share::load(&dir)),
            dir,
            token: Some("test-token".into()),
            host: "https://example.test".into(),
            id: "ab".repeat(16),
            account: Mutex::new(None),
        };
        let seen = RefCell::new(Vec::new());
        let take = |_: &str, body: &str| {
            seen.borrow_mut().push(batch(body));
            Ok(())
        };
        next.send_bugs(&take);
        next.send_bugs(&take);
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].len(), 2);
        assert_eq!(seen[0][1]["properties"]["text"], "words");
    }

    // The server took it, but the answer never came (or the app ended before it was noted).
    #[test]
    fn a_report_sent_again_after_a_lost_answer_can_be_counted_once() {
        let a = app("lost-answer");
        let seen = RefCell::new(Vec::new());
        let first = a.bug("HX-TEST", json!({}), &["a".into()], &|_, body| {
            seen.borrow_mut().push(batch(body));
            Err("curl: (28) Operation timed out".into())
        });
        assert_eq!(first, Ok(false));
        a.send_bugs(&|_, body| {
            seen.borrow_mut().push(batch(body));
            Ok(())
        });
        let seen = seen.into_inner();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], seen[1], "the same events");
        for event in &seen[1] {
            assert!(
                event["uuid"].is_string(),
                "PostHog drops a repeated event by its uuid, without one it counts twice: {event}"
            );
        }
    }

    #[test]
    fn a_damaged_report_file_is_neither_lost_nor_sent_as_pictures_alone() {
        let a = app("damaged-report");
        let stem = "bug-0000000000001-HX-HALF";
        a.keep_bug(stem, "HX-HALF", json!({ "text": "words" }), &["a".into()])
            .unwrap();
        std::fs::write(
            a.reports().join(format!("{stem}.json")),
            "{\"event\":\"$exc",
        )
        .unwrap();
        let posts = RefCell::new(0);
        a.send_bugs(&|_, _| {
            *posts.borrow_mut() += 1;
            Ok(())
        });
        let named = a.take_unsent() == ["HX-HALF"] || a.waiting_bugs() == [stem];
        assert_eq!(
            (posts.into_inner(), named),
            (0, true),
            "(uploads, still known)"
        );
    }

    // `bug` answers with what `send_bug` says: `Ok` is shown as "Sent. Thank you."
    #[test]
    fn a_report_whose_file_cannot_be_read_back_is_not_called_sent() {
        let a = app("unreadable");
        let stem = "bug-0000000000001-HX-GONE";
        a.keep_bug(stem, "HX-GONE", json!({ "text": "words" }), &[])
            .unwrap();
        std::fs::write(a.reports().join(format!("{stem}.json")), [0_u8; 64]).unwrap();
        let posts = RefCell::new(0);
        let answer = a.send_bug(stem, &|_, _| {
            *posts.borrow_mut() += 1;
            Ok(())
        });
        assert!(
            answer.is_err() || posts.into_inner() > 0,
            "sent, but nothing was uploaded"
        );
    }

    #[test]
    fn a_damaged_picture_does_not_hold_back_the_words() {
        let a = app("damaged-picture");
        let stem = "bug-0000000000001-HX-PICT";
        let pictures = ["a".to_owned(), "b".to_owned()];
        a.keep_bug(stem, "HX-PICT", json!({ "text": "words" }), &pictures)
            .unwrap();
        std::fs::write(a.reports().join(format!("{stem}.p1.json")), [0_u8; 64]).unwrap();
        let seen = RefCell::new(Vec::new());
        a.send_bugs(&|_, body| {
            seen.borrow_mut().push(batch(body));
            Ok(())
        });
        let seen = seen.into_inner();
        assert_eq!((seen.len(), seen[0].len()), (1, 2));
        assert_eq!(seen[0][0]["properties"]["n"], 2);
        assert_eq!(seen[0][1]["properties"]["text"], "words");
    }

    #[test]
    fn a_half_written_picture_does_not_stay_on_the_disk() {
        let a = app("leftover");
        std::fs::create_dir_all(a.reports()).unwrap();
        // What `write_atomic` leaves when the app ends in the middle of it.
        let half = a
            .reports()
            .join("bug-0000000000001-HX-HALF.p1.json.tmp.4242.7");
        std::fs::write(half, "{\"event\":\"bug_rep").unwrap();
        a.send_bugs(&|_, body| panic!("{body}"));
        assert!(a.report_files().is_empty(), "{:?}", a.report_files());
    }

    #[test]
    fn a_report_that_never_gets_through_does_not_hold_back_the_later_ones() {
        let a = app("stuck");
        a.keep_bug(
            "bug-0000000000001-HX-SLOW",
            "HX-SLOW",
            json!({}),
            &["a".into()],
        )
        .unwrap();
        a.keep_bug("bug-0000000000002-HX-FAST", "HX-FAST", json!({}), &[])
            .unwrap();
        let fast = RefCell::new(0);
        for _ in 0..3 {
            a.send_bugs(&|_, body| {
                if body.contains("HX-SLOW") {
                    return Err("curl: (28) Operation timed out".into());
                }
                *fast.borrow_mut() += 1;
                Ok(())
            });
        }
        assert_eq!(fast.into_inner(), 1);
        assert_eq!(a.waiting_bugs(), ["bug-0000000000001-HX-SLOW"]);
    }

    #[test]
    fn two_reports_that_drew_the_same_number_stay_two() {
        let a = app("same-number");
        let offline = |_: &str, _: &str| Err("offline".to_owned());
        assert_eq!(a.bug("HX-SAME", json!({}), &[], &offline), Ok(false));
        let first = now_ms();
        while now_ms() <= first {
            std::thread::yield_now();
        }
        assert_eq!(a.bug("HX-SAME", json!({}), &[], &offline), Ok(false));
        let seen = RefCell::new(Vec::new());
        a.send_bugs(&|_, body| {
            let events = batch(body);
            seen.borrow_mut()
                .push(events[0]["properties"]["$exception_fingerprint"].clone());
            Ok(())
        });
        let seen = seen.into_inner();
        assert!(seen.len() == 2 && seen[0] != seen[1], "{seen:?}");
    }

    // Each byte of a control character takes six in JSON: the longest text and log there can be.
    #[test]
    fn a_request_with_three_largest_pictures_stays_under_8_mb_and_each_event_under_1_mb() {
        let a = app("largest");
        let props = json!({ "text": "\u{1}".repeat(4000), "log": "\u{1}".repeat(60_000), "email": "e".repeat(254) });
        let pictures = vec!["A".repeat(699_999); PICTURES_MAX];
        let size = RefCell::new(0);
        let sent = a.bug("HX-TEST", props, &pictures, &|_, body| {
            *size.borrow_mut() = body.len();
            let events = batch(body);
            assert_eq!(events.len(), 4);
            for event in events {
                assert!(event.to_string().len() < 1_000_000, "{}", event["event"]);
            }
            Ok(())
        });
        assert_eq!(sent, Ok(true));
        let size = size.into_inner();
        assert!(size > 2_000_000 && size < 8_000_000, "{size}");
    }

    // The real upload, as far as it goes without a server it trusts.
    #[test]
    fn the_real_upload_ends_when_nothing_answers_and_when_nothing_listens() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut a = app("real-upload");
        a.host = format!("https://{}", silent.local_addr().unwrap());
        let began = std::time::Instant::now();
        assert_eq!(a.bug("HX-MUTE", json!({}), &[], &post), Ok(false));
        assert!(began.elapsed().as_secs() < 60, "{:?}", began.elapsed());
        assert_eq!(a.waiting_bugs().len(), 1);

        // A large body goes to curl whole, without a wait for a reader that never comes.
        drop(silent);
        let began = std::time::Instant::now();
        let pictures = vec!["A".repeat(699_999); PICTURES_MAX];
        assert_eq!(a.bug("HX-SHUT", json!({}), &pictures, &post), Ok(false));
        assert!(began.elapsed().as_secs() < 60, "{:?}", began.elapsed());
        assert_eq!(a.waiting_bugs().len(), 2);
    }

    #[test]
    fn the_background_sender_leaves_a_report_whose_pictures_a_press_still_makes() {
        let a = app("pressed");
        let posts = RefCell::new(Vec::new());
        let sent = a.bug_with(
            "HX-TEST",
            json!({ "text": "words" }),
            || {
                assert_eq!(a.waiting_bugs().len(), 1, "the words are kept first");
                a.send_bugs(&|_, body| panic!("sent without its picture: {body}"));
                Ok(vec!["a".into()])
            },
            &|_, body| {
                posts.borrow_mut().push(batch(body).len());
                Ok(())
            },
        );
        a.send_bugs(&|_, body| panic!("sent again: {body}"));
        assert_eq!((sent, posts.into_inner()), (Ok(true), vec![2]));
    }

    #[test]
    fn a_background_round_during_an_upload_does_not_send_that_report_again() {
        let a = app("round-during-upload");
        let posts = std::sync::atomic::AtomicUsize::new(0);
        let count = |_: &str, _: &str| {
            posts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        };
        let (app, count) = (&a, &count);
        std::thread::scope(|s| {
            let sent = a.bug("HX-TEST", json!({}), &["a".into()], &|url, body| {
                // It waits for this upload, and has listed this report or finds it gone.
                s.spawn(move || app.send_bugs(count));
                count(url, body)
            });
            assert_eq!(sent, Ok(true));
        });
        assert_eq!(posts.into_inner(), 1);
        assert!(a.report_files().is_empty(), "{:?}", a.report_files());
        assert!(a.take_unsent().is_empty(), "sent, so not named as lost");
    }

    // The first upload hangs; the second press is whole on the disk, and a start after that sends both once.
    #[test]
    fn a_report_pressed_while_another_upload_hangs_is_whole_on_the_disk_and_goes_once_after_a_restart() {
        let a = app("second-press");
        let after = app("second-press-restarted");
        std::fs::create_dir_all(after.reports()).unwrap();
        let (started, first_started) = std::sync::mpsc::channel();
        let (end_first, first_may_end) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            let a = &a;
            let first = s.spawn(move || {
                a.bug("HX-ONE", json!({ "text": "first" }), &["a".into()], &|_, _| {
                    started.send(()).unwrap();
                    let _ = first_may_end.recv();
                    Ok(())
                })
            });
            first_started.recv().unwrap();
            let second = s.spawn(move || a.bug("HX-TWO", json!({ "text": "second" }), &["b".into(), "c".into()], &|_, _| Ok(())));
            let whole = || a.report_files().iter().filter(|n| n.contains("HX-TWO") && n.ends_with(".json")).count() == 3;
            let began = std::time::Instant::now();
            while !whole() && began.elapsed().as_secs() < 60 {
                std::thread::yield_now();
            }
            let (whole, waits) = (whole(), !second.is_finished() && !first.is_finished());
            // What a start finds if the app ends here.
            for name in a.report_files().iter().filter(|n| n.ends_with(".json")) {
                let _ = std::fs::copy(a.reports().join(name), after.reports().join(name));
            }
            end_first.send(()).unwrap();
            assert!(whole && waits, "the second is on the disk while the first is on its way");
            assert_eq!((first.join().unwrap(), second.join().unwrap()), (Ok(true), Ok(true)));
        });
        assert!(a.report_files().is_empty(), "{:?}", a.report_files());
        let seen = RefCell::new(Vec::new());
        for _ in 0..2 {
            after.send_bugs(&|_, body| {
                let events = batch(body);
                seen.borrow_mut().push((events.last().unwrap()["properties"]["text"].clone(), events.len()));
                Ok(())
            });
        }
        assert_eq!(seen.into_inner(), [(json!("first"), 2), (json!("second"), 3)]);
    }

    fn twenty_waiting(name: &str) -> Analytics {
        let a = app(name);
        for i in 0..WAITING_MAX {
            let number = format!("HX-OLD{i}");
            a.keep_bug(&format!("bug-{i:013}-{number}"), &number, json!({ "text": i }), &["a".into()])
                .unwrap();
        }
        a
    }

    #[test]
    fn a_press_that_cannot_go_with_20_waiting_pushes_only_the_oldest_out_and_it_is_named_once() {
        let a = twenty_waiting("press-21-offline");
        let answer = a.bug("HX-NEW", json!({}), &["a".into()], &|_, _| Err("offline".into()));
        assert_eq!(answer, Ok(false));
        let waiting = a.waiting_bugs();
        assert_eq!(waiting.len(), WAITING_MAX);
        assert!(waiting[0].ends_with("HX-OLD1") && waiting[19].ends_with("HX-NEW"), "{waiting:?}");
        assert_eq!(a.take_unsent(), ["HX-OLD0"]);
        assert!(a.take_unsent().is_empty(), "named once");
        let told: Vec<String> = a.report_files().into_iter().filter(|n| n.ends_with(".told")).collect();
        assert_eq!(told, ["bug-0000000000000-HX-OLD0.told"], "its words are still there");
        a.send_bugs(&|_, body| {
            assert!(!body.contains("bug-0000000000000-"), "{body}");
            Ok(())
        });
    }

    // Nothing more waits than before, so there is nothing to make room for.
    #[test]
    fn a_press_that_gets_through_with_20_waiting_pushes_none_out() {
        for (name, answer) in [("press-21-sent", Ok(())), ("press-21-refused", Err(format!("{REFUSED}HTTP 400")))] {
            let a = twenty_waiting(name);
            let _ = a.bug("HX-NEW", json!({}), &[], &|_, _| answer.clone());
            assert_eq!(a.take_unsent(), Vec::<String>::new(), "{name}: a waiting report was given up for one that does not wait");
            assert_eq!(a.waiting_bugs().len(), WAITING_MAX, "{name}");
        }
    }

    // The app ends after the words are kept and before the pictures are.
    #[test]
    fn only_a_report_cut_short_before_its_pictures_says_that_they_are_missing() {
        for (images, cut, missing) in [(2, true, true), (2, false, false), (0, true, false), (0, false, false)] {
            let case = format!("pictures-{images}-{cut}");
            let a = app(&case);
            let pictures = || {
                assert!(!cut, "the app ends here");
                Ok(vec!["a".to_owned(); images])
            };
            let props = json!({ "text": "words", "images": images });
            let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.bug_with("HX-TEST", props, pictures, &|_, _| Err("offline".into()))));
            assert_eq!(ended.is_err(), cut, "{case}");
            let seen = RefCell::new(Vec::new());
            for _ in 0..2 {
                a.send_bugs(&|_, body| {
                    seen.borrow_mut().push(batch(body));
                    Ok(())
                });
            }
            let seen = seen.into_inner();
            assert_eq!(seen.len(), 1, "{case}: sent once");
            assert_eq!(seen[0].len(), if cut { 1 } else { images + 1 }, "{case}");
            for event in &seen[0] {
                let said = event["properties"].get("pictures_missing");
                assert_eq!(said, missing.then_some(&json!(true)), "{case}: {event}");
            }
            assert_eq!(seen[0].last().unwrap()["properties"]["images"], images, "{case}");
        }
    }

    #[test]
    fn a_background_round_keeps_the_newest_20_told_reports_and_files_that_are_not_ours() {
        for told in [0, 20, 21, 23] {
            let a = app(&format!("told-{told}"));
            std::fs::create_dir_all(a.reports()).unwrap();
            let name = |i: usize| format!("bug-{i:013}-HX-TOLD.told");
            for i in 0..told {
                std::fs::write(a.reports().join(name(i)), "{}").unwrap();
            }
            let others = ["notes.told", "crash-1.json", "bug-0000000000000-HX-LOST.unsent"];
            for other in others {
                std::fs::write(a.reports().join(other), "{}").unwrap();
            }
            a.send_bugs(&|_, body| panic!("{body}"));
            let mut left: Vec<String> = std::fs::read_dir(a.reports()).unwrap().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
            left.sort();
            let mut want: Vec<String> = (told - told.min(20)..told).map(name).chain(others.map(Into::into)).collect();
            want.sort();
            assert_eq!(left, want, "{told}");
        }
    }
}
