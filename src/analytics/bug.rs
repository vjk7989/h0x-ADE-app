//! Bug reports a person sends. Each waits in `reports/bug-<ms>-<number>.json`, its pictures
//! beside it as `.p<n>.json`: pictures are written first and the report last, so half a report is
//! never sent. One report is one request. Sent whatever the sharing setting says. A report given
//! up on is renamed to `.unsent`, and to `.told` once the window has said so.

use super::{Analytics, FILES, GLOBAL, REFUSED, iso8601, now_ms, post};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Mutex;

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
/// `pictures` are base64 JPEG.
pub fn bug_report(number: &str, props: Value, pictures: &[String]) -> Result<bool, String> {
    let a = GLOBAL.get().ok_or("This build cannot send reports.")?;
    a.bug(number, props, pictures, &post)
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

    fn bug(
        &self,
        number: &str,
        props: Value,
        pictures: &[String],
        send: Post,
    ) -> Result<bool, String> {
        let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        let stem = format!("bug-{:013}-{number}", now_ms());
        self.keep_bug(&stem, number, props, pictures)
            .map_err(|e| format!("Couldn't save the report: {e}. Your text is still here."))?;
        match self.send_bug(&stem, send) {
            Ok(()) => Ok(true),
            Err(e) if e.starts_with(REFUSED) => {
                self.remove_bug(&stem);
                tracing::warn!("bug report refused: {e}");
                Err("The server did not take the report. Your text is still here.".into())
            }
            Err(e) => {
                tracing::warn!("bug report waits: {e}");
                Ok(false)
            }
        }
    }

    fn keep_bug(
        &self,
        stem: &str,
        number: &str,
        props: Value,
        pictures: &[String],
    ) -> std::io::Result<()> {
        let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        std::fs::create_dir_all(self.reports())?;
        let waiting = self.waiting_bugs();
        for old in waiting
            .iter()
            .take((waiting.len() + 1).saturating_sub(WAITING_MAX))
        {
            self.give_up(old);
        }
        let event = |name: &str, mut props: Value| {
            props["app_version"] = env!("CARGO_PKG_VERSION").into();
            props["os"] = std::env::consts::OS.into();
            props["arch"] = std::env::consts::ARCH.into();
            json!({ "event": name, "distinct_id": self.distinct_id(), "timestamp": iso8601(now_ms()), "properties": props }).to_string()
        };
        let mut props = props;
        // Each report is its own issue.
        props["$exception_fingerprint"] = stem.into();
        let write = || {
            for (i, image) in pictures.iter().enumerate() {
                let props =
                    json!({ "number": number, "n": i + 1, "of": pictures.len(), "image": image });
                let file = self.reports().join(format!("{stem}.p{}.json", i + 1));
                crate::persist::write_atomic(&file, event("bug_report_image", props))?;
            }
            crate::persist::write_atomic(
                &self.reports().join(format!("{stem}.json")),
                event("$exception", props),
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
        let events: Vec<Value> = self
            .bug_files(stem)
            .iter()
            .filter_map(|p| serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok())
            .collect();
        if !events.is_empty() {
            send(
                &format!("{}/batch/", self.host),
                &json!({ "api_key": token, "batch": events }).to_string(),
            )?;
        }
        self.remove_bug(stem);
        Ok(())
    }

    fn send_bugs(&self, send: Post) {
        let stems = {
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            let stems = self.waiting_bugs();
            // Pictures without their report are from a write that was cut short.
            for name in self.report_files() {
                if let Some((stem, _)) = name.split_once(".p")
                    && name.ends_with(".json")
                    && !stems.iter().any(|s| s == stem)
                {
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
                Err(e) if e.starts_with(REFUSED) => {
                    tracing::warn!("bug report refused: {e}");
                    self.give_up(&stem);
                }
                Err(_) => break,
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
}
