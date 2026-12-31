//! Crash reports and the device details of failure reports. A panic writes its report
//! synchronously (no lock, no network); the flusher sends it at the next start.

#[cfg(test)]
use super::scrub_text;
use super::{GLOBAL, STRING_MAX, now_ms, scrub_failure, session_seconds};
use serde_json::{Value, json};
use std::io::Write;

const FRAMES: usize = 12;

/// Installs the panic hook: a crash report when analytics runs in this build, then the previous
/// hook. Call before anything that can panic.
pub fn install_crash_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write_crash(info);
        previous(info);
    }));
}

/// Takes care not to panic: a panic inside the hook aborts the process.
fn write_crash(info: &std::panic::PanicHookInfo<'_>) {
    let Some(a) = GLOBAL.get() else { return };
    if a.token.is_none() {
        return;
    }
    let home = crate::mods::home().to_string_lossy().into_owned();
    let message = match info.payload().downcast_ref::<&str>() {
        Some(s) => (*s).to_string(),
        None => info.payload().downcast_ref::<String>().cloned().unwrap_or_default(),
    };
    let location = info
        .location()
        .map(|l| format!("{}:{}", file_name(l.file()), l.line()))
        .unwrap_or_default();
    let backtrace = frames(&std::backtrace::Backtrace::force_capture().to_string());
    let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
    let mut props = serde_json::Map::new();
    props.insert("message".into(), scrub_failure(&message, &home).into());
    props.insert("location".into(), location.into());
    props.insert("backtrace".into(), backtrace.into());
    props.insert("thread".into(), thread.into());
    props.insert("uptime_seconds".into(), session_seconds().into());
    props.insert("device".into(), device_details());
    props.insert("app_version".into(), env!("CARGO_PKG_VERSION").into());
    props.insert("os".into(), std::env::consts::OS.into());
    props.insert("arch".into(), std::env::consts::ARCH.into());
    let ms = now_ms();
    let event = json!({ "event": "failure_crash", "distinct_id": a.id, "timestamp": super::iso8601(ms), "properties": props });
    let dir = a.reports();
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    // Written under a name the flusher ignores, then renamed: it never sees half a report.
    let name = format!("{ms}-{}-crash", std::process::id());
    let tmp = dir.join(format!("{name}.tmp"));
    if let Ok(mut f) = std::fs::File::create(&tmp) {
        let done = f.write_all(event.to_string().as_bytes()).is_ok();
        drop(f);
        if !done || std::fs::rename(&tmp, dir.join(format!("{name}.json"))).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

/// A failure report of `kind` (a short fixed word) for the failed `step`, with the error text
/// and the device details.
pub fn report(kind: &str, step: &str, error: &str) {
    let error = scrub_failure(error, &crate::mods::home().to_string_lossy());
    super::failure(kind, json!({ "step": step, "error": error, "device": device_details() }));
}

/// A saved report (`failure_<kind>`) as the `$exception` event PostHog's error tracking reads,
/// with its properties kept. Done when sending, so a report saved by an older version goes out
/// in this form too.
pub(super) fn exception(mut event: Value) -> Value {
    let Some(kind) = event["event"].as_str().and_then(|n| n.strip_prefix("failure_")).map(str::to_string) else {
        return event;
    };
    if !event["properties"].is_object() {
        event["properties"] = json!({});
    }
    let Some(props) = event["properties"].as_object_mut() else { return event };
    // Scrubbed again: a report saved by an older version goes out clean too.
    let home = crate::mods::home().to_string_lossy().into_owned();
    let clean = |v: &mut Value, home: &str| {
        if let Value::String(s) = v {
            *s = scrub_failure(s, home);
        }
    };
    // File and function names are ours: a user called "update" must not change them.
    for (key, home) in [("message", home.as_str()), ("error", home.as_str()), ("location", "")] {
        if let Some(v) = props.get_mut(key) {
            clean(v, home);
        }
    }
    if let Some(names) = props.get_mut("backtrace").and_then(Value::as_array_mut) {
        names.iter_mut().for_each(|v| clean(v, ""));
    }
    let text = |key: &str| props.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let crash = kind == "crash";
    let message = text(if crash { "message" } else { "error" });
    let location = text("location");
    let (file, line) = match location.rsplit_once(':') {
        Some((file, line)) => (file, line.parse::<u32>().ok()),
        None => (location.as_str(), None),
    };
    // A crash's place is its file and the innermost function of our own code, not the line.
    let ours = props
        .get("backtrace")
        .and_then(Value::as_array)
        .and_then(|names| names.iter().filter_map(Value::as_str).find(|n| n.trim_start_matches('<').starts_with("h0x_")));
    let place = match ours {
        _ if !crash => text("step"),
        Some(function) => format!("{file}\n{function}"),
        None => file.to_string(),
    };
    let frame = |function: &str| json!({ "platform": "custom", "lang": "rust", "function": function, "in_app": true, "resolved": true });
    // Outermost first, the panic's own place last.
    let mut stack: Vec<Value> = props
        .get("backtrace")
        .and_then(Value::as_array)
        .map(|names| names.iter().rev().filter_map(Value::as_str).map(frame).collect())
        .unwrap_or_default();
    if !file.is_empty() {
        // PostHog wants a function on every frame; the panic's place has none.
        let mut at = frame("panic");
        at["filename"] = file.into();
        if let Some(line) = line {
            at["lineno"] = line.into();
        }
        stack.push(at);
    }
    let mut error = json!({ "type": kind, "value": message, "mechanism": { "handled": !crash, "synthetic": false } });
    if !stack.is_empty() {
        error["stacktrace"] = json!({ "type": "raw", "frames": stack });
    }
    props.insert("$exception_fingerprint".into(), fingerprint(&kind, &place, &message).into());
    props.insert("$exception_list".into(), json!([error]));
    props.insert("$exception_level".into(), "error".into());
    event["event"] = "$exception".into();
    event
}

/// The same error gives the same 64 hex digits, whatever its changing parts are.
fn fingerprint(kind: &str, place: &str, message: &str) -> String {
    use sha2::Digest;
    let text = format!("{kind}\n{place}\n{}", stable(message));
    sha2::Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// `message` with `#` for what changes from one time to the next: quoted names, and words that
/// are numbers, versions, paths, addresses, hex ids or file names. A number of up to 3 digits
/// right after a word such as `error` or `status` is a code and stays. Cut to 200 characters.
fn stable(message: &str) -> String {
    let mut unquoted = String::new();
    let mut rest = message;
    let mut before = ' ';
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        // Not an apostrophe ("can't"), and not a JSON string, which holds the message itself.
        if matches!(c, '\'' | '"')
            && (before.is_whitespace() || matches!(before, '(' | '[' | '='))
            && let Some(end) = rest.find(c)
        {
            unquoted.push('#');
            rest = &rest[end + 1..];
        } else {
            unquoted.push(c);
        }
        before = c;
    }
    // The last run of letters and digits seen.
    let mut before = String::new();
    let mut words: Vec<&str> = unquoted
        .split_whitespace()
        .map(|w| {
            let mut code = true;
            for run in w.split(|c: char| !c.is_alphanumeric()).filter(|run| !run.is_empty()) {
                if run.contains(|c: char| c.is_ascii_digit()) {
                    code &= run.len() <= 3
                        && run.bytes().all(|b| b.is_ascii_digit())
                        && matches!(before.as_str(), "error" | "code" | "status" | "http" | "exit" | "signal" | "curl");
                }
                before = run.to_ascii_lowercase();
            }
            let bare = w.trim_matches(|c: char| !c.is_alphanumeric());
            let changes = (!code && w.contains(|c: char| c.is_ascii_digit()))
                || w.contains(['/', '\\', '@', '~'])
                || w.contains("[path]")
                || bare.contains('.')
                || (bare.len() >= 8 && bare.bytes().all(|b| b.is_ascii_hexdigit()));
            if changes { "#" } else { w }
        })
        .collect();
    // A path with spaces is several words.
    words.dedup_by(|a, b| *a == "#" && *b == "#");
    words.join(" ").chars().take(200).collect()
}

/// The last component of a file path, either separator.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// The function names of a printed backtrace: its `at file:line` lines go, so do hashes and the
/// frames of the panic machinery. At most 12 are kept.
fn frames(printed: &str) -> Vec<String> {
    printed
        .lines()
        .filter_map(|l| {
            let (index, name) = l.trim().split_once(": ")?;
            if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let name = match name.trim().split_once(" - ") {
                Some((addr, n)) if addr.starts_with("0x") => n,
                _ => name.trim(),
            };
            let name = match name.rsplit_once("::h") {
                Some((head, hash)) if hash.len() == 16 && hash.bytes().all(|b| b.is_ascii_hexdigit()) => head,
                _ => name,
            };
            Some(name.to_string())
        })
        .filter(|n| {
            !["backtrace::", "panicking::", "panic_fmt", "analytics::crash", "rust_begin_unwind"]
                .iter()
                .any(|skip| n.contains(skip))
        })
        .take(FRAMES)
        .collect()
}

/// What the machine is, for failure reports: only fields that are cheap to read with the
/// standard library; the others are left out (never an empty or invented value). Not here:
/// GPU, screens and scale (gpui, at report time), install type (the app has no "default folder").
pub fn device_details() -> Value {
    let mut d = serde_json::Map::new();
    d.insert("os".into(), std::env::consts::OS.into());
    d.insert("arch".into(), std::env::consts::ARCH.into());
    d.insert("uptime_seconds".into(), session_seconds().into());
    if let Ok(n) = std::thread::available_parallelism() {
        d.insert("cpu_cores".into(), n.get().into());
    }
    let mut put = |key: &str, value: Option<String>| {
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            d.insert(key.into(), v.chars().take(STRING_MAX).collect::<String>().into());
        }
    };
    put("os_version", os_version());
    put("cpu_model", cpu_model());
    put("language", language());
    put("time_zone", time_zone());
    if let Some(mb) = ram_mb() {
        d.insert("ram_mb".into(), mb.into());
    }
    Value::Object(d)
}

#[cfg(target_os = "linux")]
fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// The value of `key` (before the colon or equals sign) in a `key: value` or `key=value` file.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once([':', '='])?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').to_string())
    })
}

fn os_version() -> Option<String> {
    #[cfg(target_os = "linux")]
    return field(&read("/etc/os-release"), "PRETTY_NAME");
    #[cfg(not(target_os = "linux"))]
    None
}

fn cpu_model() -> Option<String> {
    #[cfg(target_os = "linux")]
    return field(&read("/proc/cpuinfo"), "model name");
    #[cfg(windows)]
    return std::env::var("PROCESSOR_IDENTIFIER").ok();
    #[cfg(not(any(target_os = "linux", windows)))]
    None
}

fn ram_mb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    return field(&read("/proc/meminfo"), "MemTotal")?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
        .map(|kb| kb / 1024);
    #[cfg(not(target_os = "linux"))]
    None
}

/// `en_US` from `LC_ALL`, `LC_MESSAGES` or `LANG` (`en_US.UTF-8`).
fn language() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .map(|v| v.split(['.', '@']).next().unwrap_or_default().to_string())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
}

fn time_zone() -> Option<String> {
    std::env::var("TZ")
        .ok()
        .or_else(|| {
            #[cfg(target_os = "linux")]
            return Some(read("/etc/timezone"));
            #[cfg(not(target_os = "linux"))]
            None
        })
        .map(|v| v.trim().trim_start_matches(':').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_lose_their_folders_on_either_separator() {
        assert_eq!(file_name("C:\\Users\\me\\src\\main.rs"), "main.rs");
        assert_eq!(file_name("/home/me/src/main.rs"), "main.rs");
        assert_eq!(file_name("main.rs"), "main.rs");
        assert_eq!(file_name(""), "");
    }

    #[test]
    fn panic_messages_lose_paths_and_the_home_folder() {
        let m = scrub_text("cannot open C:\\Users\\me\\a.txt: gone", "C:\\Users\\me");
        assert_eq!(m, "cannot open ~\\a.txt: gone");
        assert_eq!(scrub_text("failed at /home/me/x/y", ""), "failed at [path]");
        assert_eq!(scrub_text("in /home/me.cfg", "/home/me"), "in [path]");
        assert_eq!(scrub_text("index out of bounds", "/home/me"), "index out of bounds");
        assert_eq!(scrub_text("", "/home/me"), "");
        assert_eq!(scrub_text("a\nb\tc", ""), "a b c");
        assert_eq!(scrub_text(&"x".repeat(900), "").chars().count(), STRING_MAX);
    }

    #[test]
    fn a_backtrace_keeps_function_names_only() {
        let printed = "   0: std::backtrace::Backtrace::force_capture\n             at /rustc/abc/library/std/src/backtrace.rs:1:1\n   1: h0x_ade::analytics::crash::write_crash\n   2: h0x_ade::update::swap::h0123456789abcdef\n             at C:\\Users\\me\\src\\update.rs:726:9\n   3: std::panicking::begin_panic\n   4:     0x7ff6e0 - h0x_ade::main\nnote: some hint";
        assert_eq!(frames(printed), vec!["h0x_ade::update::swap", "h0x_ade::main"]);
        let all = frames(&(0..30).map(|i| format!("  {i}: f{i}\n")).collect::<String>());
        assert_eq!(all.len(), FRAMES);
        assert!(frames("").is_empty());
    }

    #[test]
    fn an_exception_leaves_out_the_frames_and_places_a_report_does_not_have() {
        let list = |event: &str, props: Value| {
            let e = exception(json!({ "event": event, "properties": props }));
            assert_eq!(e["event"], "$exception");
            assert_eq!(e["properties"]["$exception_fingerprint"].as_str().unwrap().len(), 64);
            e["properties"]["$exception_list"][0].clone()
        };
        // Nothing known, empty values and values of the wrong type: no stack at all.
        for props in [
            json!({}),
            json!({ "message": "", "location": "", "backtrace": [] }),
            json!({ "message": null, "location": 7, "backtrace": "main" }),
        ] {
            let error = list("failure_crash", props);
            assert_eq!(error, json!({ "type": "crash", "value": "", "mechanism": { "handled": false, "synthetic": false } }));
        }
        // Only function names: no made-up panic frame.
        let error = list("failure_crash", json!({ "message": "m", "location": "", "backtrace": ["a::b"] }));
        let frames = error["stacktrace"]["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["function"], "a::b");
        assert!(frames[0].get("filename").is_none() && frames[0].get("lineno").is_none());
        // Only a place, with and without a usable line number.
        for (location, line) in [("main.rs:12", Some(12)), ("main.rs", None), ("main.rs:", None), ("main.rs:4294967296", None)] {
            let error = list("failure_crash", json!({ "message": "m", "location": location }));
            let frames = error["stacktrace"]["frames"].as_array().unwrap();
            assert_eq!(frames.len(), 1, "{location}");
            assert_eq!(frames[0]["filename"], "main.rs", "{location}");
            assert_eq!(frames[0].get("lineno").and_then(Value::as_u64), line, "{location}");
            for key in ["platform", "lang", "function"] {
                assert!(frames[0][key].as_str().is_some_and(|v| !v.is_empty()), "{location} {key}");
            }
        }
        // A usage event is left as it is.
        let usage = json!({ "event": "app_failure_seen", "properties": { "error": "e" } });
        assert_eq!(exception(usage.clone()), usage);
    }

    #[test]
    fn the_same_error_has_one_fingerprint_on_every_machine_and_version() {
        let print = |home: &str, message: &str| fingerprint("update_failed", "swap", &scrub_text(message, home));
        let (win, mac) = ("C:\\Users\\Jörg Müller", "/Users/bo");
        for (one, other) in [
            // Home folders and path styles.
            ("cannot open C:\\Users\\Jörg Müller\\AppData\\h0x.exe: gone", "cannot open /Users/bo/Library/h0x: gone"),
            ("cannot move C:\\Program Files\\Hyper 0x\\h0x.exe aside", "cannot move /opt/h0x/h0x aside"),
            ("cannot move \\\\server\\share\\h0x.exe aside", "cannot move /opt/h0x/h0x aside"),
            ("cannot read 'C:\\Users\\Jörg Müller\\a b.txt' now", "cannot read '/Users/bo/c.txt' now"),
            // Process ids, addresses, ports, ids and times.
            ("process 1234 is gone", "process 98 is gone"),
            ("cannot reach 127.0.0.1:8080 now", "cannot reach [::1]:9 now"),
            ("bad pointer 0x7ff6e0a1", "bad pointer 0x1"),
            ("session deadbeef ended", "session cafebabefeed ended"),
            ("stopped at 10:31:05 for good", "stopped at 2026-12-29T01:02:03.004Z for good"),
            // Sizes and versions.
            ("needs about 1200 MB, 80 MB free", "needs about 90 MB, 7 MB free"),
            ("the download doesn't run as 0.9.1", "the download doesn't run as 0.10.0-beta.2"),
        ] {
            assert_eq!(print(win, one), print(mac, other), "{one} | {other}");
        }
        // The crash's line moves between versions, and nothing about the machine counts.
        let crash = |location: &str, os: &str, version: &str| {
            let props = json!({ "message": "index out of bounds", "location": location, "os": os, "app_version": version });
            exception(json!({ "event": "failure_crash", "properties": props }))["properties"]["$exception_fingerprint"].clone()
        };
        assert_eq!(crash("main.rs:12", "windows", "0.1.0"), crash("main.rs:15", "macos", "0.2.0"));
        assert_ne!(crash("main.rs:12", "windows", "0.1.0"), crash("window.rs:12", "windows", "0.1.0"));
    }

    #[test]
    fn a_different_kind_step_or_text_has_another_fingerprint_of_the_same_length() {
        let prints = [
            fingerprint("update_failed", "swap", "access denied"),
            fingerprint("core_update_failed", "swap", "access denied"),
            fingerprint("update_failed", "check", "access denied"),
            fingerprint("update_failed", "swap", "disk full"),
            fingerprint("update_failed", "swap", ""),
            fingerprint("update_failed", "swap", "доступ запрещён"),
            fingerprint("update_failed", "swap", "ディスクがいっぱいです"),
            fingerprint("update_failed", "swap", "it can't, 'half quoted 😀"),
            fingerprint("update_failed", "swap", &"é".repeat(100_000)),
            fingerprint("", "", ""),
        ];
        for p in &prints {
            assert!(p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit()), "{p}");
        }
        assert_eq!(prints.iter().collect::<std::collections::HashSet<_>>().len(), prints.len());
    }

    /// The fingerprint of a crash in update.rs.
    fn crash_print(message: &str, line: u32, backtrace: &[&str]) -> Value {
        let props = json!({ "message": message, "location": format!("update.rs:{line}"), "backtrace": backtrace });
        exception(json!({ "event": "failure_crash", "properties": props }))["properties"]["$exception_fingerprint"].clone()
    }

    #[test]
    fn two_panics_in_one_file_have_two_fingerprints_and_a_moved_line_keeps_its_own() {
        const M: &str = "called `Option::unwrap()` on a `None` value";
        let swap = ["core::option::unwrap_failed", "h0x_ade::update::swap", "h0x_ade::main"];
        let first = crash_print(M, 10, &swap);
        assert_eq!(first, crash_print(M, 900, &swap), "the line moved");
        assert_eq!(first, crash_print(M, 10, &["h0x_ade::update::swap", "h0x_ade::other_caller"]), "only our innermost function counts");
        assert_ne!(first, crash_print(M, 10, &["core::option::unwrap_failed", "h0x_ade::update::check", "h0x_ade::main"]));
        // A method of a trait is printed in angle brackets.
        let (a, b) = ("<h0x_ade::update::A as core::ops::drop::Drop>::drop", "<h0x_ade::update::B as core::ops::drop::Drop>::drop");
        assert_ne!(crash_print(M, 10, &[a, "h0x_ade::main"]), crash_print(M, 10, &[b, "h0x_ade::main"]));
        // No backtrace, or none of our functions in it: still one, the same for both.
        let bare = crash_print(M, 10, &[]);
        assert_eq!(bare.as_str().unwrap().len(), 64);
        assert_eq!(bare, crash_print(M, 900, &["<unknown>", "std::rt::lang_start"]));
        assert_ne!(bare, first);
    }

    #[test]
    fn who_and_what_link_a_crash_names_does_not_reach_any_field_or_the_fingerprint() {
        let crash = |name: &str, secret: &str| {
            let text = format!("user {name}: mail {name}@example.test failed at https://{name}:{secret}@h.test/x?sig={secret} in swap (os error 5)");
            let props = json!({
                "message": scrub_failure(&text, &format!("/home/{name}")), "location": "update.rs:7", "backtrace": ["h0x_ade::update::swap"]
            });
            exception(json!({ "event": "failure_crash", "properties": props }))
        };
        let one = crash("alice", "S3CRET");
        let sent = one.to_string();
        assert!(!sent.contains("alice") && !sent.contains("S3CRET") && !sent.contains("example.test"), "{sent}");
        assert_eq!(one["properties"]["$exception_list"][0]["value"], "user [user]: mail [email] failed at https://h.test in swap (os error 5)");
        assert_eq!(one, crash("Zoë", "other"), "another user and secret give the same event, fingerprint too");
    }

    #[test]
    fn how_long_and_how_much_a_download_took_does_not_change_its_fingerprint() {
        for (one, other) in [
            (
                "curl: (7) Failed to connect to github.com port 443 after 21 ms: Couldn't connect to server",
                "curl: (7) Failed to connect to github.com port 443 after 2034 ms: Couldn't connect to server",
            ),
            (
                "curl: (28) Operation timed out after 5001 milliseconds with 512 out of 90000 bytes received",
                "curl: (28) Operation timed out after 5002 milliseconds with 77 out of 90000 bytes received",
            ),
        ] {
            assert_eq!(fingerprint("update_failed", "check", one), fingerprint("update_failed", "check", other), "{one} | {other}");
        }
    }

    #[test]
    fn error_codes_tell_fingerprints_apart() {
        for (one, other) in [
            ("HTTP 404", "HTTP 500"),
            ("the installer ended: exit status: 1", "the installer ended: exit status: 101"),
            ("Os { code: 5, kind: Other }", "Os { code: 32, kind: Other }"),
            ("curl: (22) The requested URL returned error: 404", "curl: (22) The requested URL returned error: 500"),
            ("cannot put the new version in place: failed (os error 5)", "cannot put the new version in place: failed (os error 32)"),
        ] {
            assert_ne!(fingerprint("update_failed", "check", one), fingerprint("update_failed", "check", other), "{one} | {other}");
        }
    }

    #[test]
    fn device_details_hold_the_basics_and_never_an_empty_field() {
        let d = device_details();
        let o = d.as_object().unwrap();
        assert_eq!(o["os"], std::env::consts::OS);
        assert_eq!(o["arch"], std::env::consts::ARCH);
        assert!(o.contains_key("uptime_seconds"));
        for (k, v) in o {
            assert!(!v.is_null() && *v != "", "{k} is empty");
        }
    }

    #[test]
    fn the_crash_hook_chains_to_the_previous_hook_and_never_panics_without_analytics() {
        use std::sync::atomic::{AtomicBool, Ordering};
        static SEEN: AtomicBool = AtomicBool::new(false);
        const MARK: &str = "h0x-crash-hook-test-panic";
        let original = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if info.payload().downcast_ref::<&str>() == Some(&MARK) {
                SEEN.store(true, Ordering::SeqCst);
            }
            original(info);
        }));
        install_crash_hook();
        // Tests carry no token, so no analytics: the hook must still return (a panic inside a
        // panic hook aborts the test process) and hand over to the previous hook.
        let unwound = std::panic::catch_unwind(|| {
            std::panic::panic_any(MARK);
        });
        assert!(unwound.is_err());
        assert!(SEEN.load(Ordering::SeqCst));
        // A report without analytics is a no-op, not a panic.
        report(
            "update_failed",
            "swap",
            "C:\\Users\\Jörg Müller\\h0x-ade.exe",
        );
    }

    #[test]
    fn a_backtrace_strips_only_real_hashes_and_ignores_location_lines() {
        let printed = concat!(
            "  0: h0x_ade::window::hello_world\n",
            "  1: h0x_ade::a::b::h0123456789abcde\n",
            "  2: h0x_ade::a::c::hzzzzzzzzzzzzzzzz\n",
            "  3: <alloc::boxed::Box<F> as core::ops::FnOnce<A>>::call_once::h0123456789abcdef\n",
            "  4:\n",
            "             at C:\\Program Files\\Rust: x\\src\\lib.rs:1:1\n",
            "             at /home/me/a b/c.rs:2:2\n",
            "  x: not_a_frame\n",
            "  5: core::panicking::panic_fmt\n",
            "  6: rust_begin_unwind\n",
        );
        assert_eq!(
            frames(printed),
            vec![
                "h0x_ade::window::hello_world",
                "h0x_ade::a::b::h0123456789abcde",
                "h0x_ade::a::c::hzzzzzzzzzzzzzzzz",
                "<alloc::boxed::Box<F> as core::ops::FnOnce<A>>::call_once",
            ]
        );
        // Exactly 12 frames after the panic machinery is skipped.
        let many = (0..14)
            .map(|i| {
                if i < 2 {
                    format!("  {i}: std::panicking::f{i}\n")
                } else {
                    format!("  {i}: app::f{i}\n")
                }
            })
            .collect::<String>();
        let kept = frames(&many);
        assert_eq!(kept.len(), FRAMES);
        assert_eq!(
            (kept[0].as_str(), kept[11].as_str()),
            ("app::f2", "app::f13")
        );
    }

    #[test]
    fn device_details_survive_the_report_scrub() {
        let d = device_details();
        let scrubbed = super::super::scrub(d.clone(), "");
        for k in ["os", "arch", "cpu_cores", "uptime_seconds"] {
            assert_eq!(scrubbed.get(k), d.get(k), "{k}");
        }
    }

    #[test]
    fn panic_messages_with_windows_homes_holding_spaces_lose_every_piece() {
        // A home folder with a space spans two words; no piece of it may stay in the report.
        let m = scrub_text(
            "cannot open C:\\Users\\Jörg Müller\\a.txt now",
            "C:\\Users\\Jörg Müller",
        );
        assert_eq!(m, "cannot open ~\\a.txt now");
        assert!(!m.contains("C:\\") && !m.contains("Müller"), "{m}");
        assert_eq!(scrub_text("at \\\\server\\share\\x", ""), "at [path]");
        assert_eq!(scrub_text("   ", "C:\\Users\\me"), "");
    }

    #[test]
    fn key_value_files_parse_both_separators() {
        assert_eq!(field("model name\t: Fast CPU\nx: y", "model name").as_deref(), Some("Fast CPU"));
        assert_eq!(field("PRETTY_NAME=\"Debian 12\"", "PRETTY_NAME").as_deref(), Some("Debian 12"));
        assert_eq!(field("a: b", "c"), None);
        assert_eq!(field("", "c"), None);
    }
}
