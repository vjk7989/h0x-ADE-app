//! Bug reports a person sends. Each waits in `reports/bug-<ms>-<number>.json`, its pictures
//! beside it as `.p<n>.json`: pictures are written first and the report last, so half a report is
//! never sent. One report is one request. Sent whatever the sharing setting says. A report given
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
/// One upload at a time, so the flusher never sends a report the window is sending.
static SENDING: Mutex<()> = Mutex::new(());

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

/// A report that failed after its window was closed: kept, and named by the next one.
pub fn keep_unsent(number: &str, props: &Value) {
    let Some(a) = GLOBAL.get() else { return };
    let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
    let file = a.reports().join(format!("bug-{:013}-{number}.unsent", now_ms()));
    let written = std::fs::create_dir_all(a.reports()).and_then(|()| crate::persist::write_atomic(&file, props.to_string()));
    if let Err(e) = written {
        tracing::warn!("unsent report {number} not kept: {e}");
    }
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
        let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        let stem = format!("bug-{:013}-{number}", now_ms());
        let unsaved = |e: std::io::Error| format!("Couldn't save the report: {e}. Your text is still here.");
        // The words first: the app may close while the pictures are made.
        {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            self.write_bug(&stem, number, props.clone(), &[]).map_err(unsaved)?;
        }
        let pictures = pictures().inspect_err(|_| self.remove_bug(&stem))?;
        self.keep_bug(&stem, number, props, &pictures).map_err(unsaved)?;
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
                Ok(false)
            }
        }
    }

    /// Writes one report, then makes room: a report that cannot be saved pushes none out.
    fn keep_bug(&self, stem: &str, number: &str, props: Value, pictures: &[String]) -> std::io::Result<()> {
        let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        self.write_bug(stem, number, props, pictures)?;
        let waiting = self.waiting_bugs();
        for old in waiting.iter().filter(|s| *s != stem).take(waiting.len().saturating_sub(WAITING_MAX)) {
            self.give_up(old);
        }
        Ok(())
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
}
