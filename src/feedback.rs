//! Explicit, person-reviewed bug reports. A build with our PostHog key sends the report the
//! person reviewed, pictures and (if ticked) the core's last log lines, cleaned. Any other build
//! posts nothing: it opens a prefilled GitHub issue in the browser, and the screenshots stay in
//! the form's folder for the person to drag in.
use serde_json::{Value, json};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

pub const MAX_IMAGES: usize = 3;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

const ISSUES_URL: &str = "https://github.com/hyper-0x/h0x-ADE-Releases/issues/new";
/// GitHub rejects a longer new-issue link.
const MAX_URL: usize = 8000;
const TRUNCATED: &str = "\n\n(truncated — paste the rest into the issue)";

pub fn draft(message: &str, email: &str, images: usize, from: &str, layout: &str) -> Value {
    json!({
        "v": 1,
        "from": if from == "agent" { "agent" } else { "person" },
        "message": message.trim(),
        "email": if email.trim().is_empty() { None } else { Some(email.trim()) },
        "app": {
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "channel": "stable",
        },
        "core": { "version": crate::update::core().version.as_deref().map(version) },
        "layout": if crate::window::shipped_layouts().contains(&layout) { layout } else { "other" },
        "images": images,
    })
}

/// A release version (`0.2.0`, `0.2.0-rc.1`), else `other`: never a free string.
fn version(v: &str) -> String {
    let v = v.trim().trim_start_matches("h0x-core ").trim_start_matches('v');
    let number = |s: &str| !s.is_empty() && s.len() <= 4 && s.bytes().all(|b| b.is_ascii_digit());
    let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
    let parts: Vec<&str> = core.split('.').collect();
    let pre_ok = pre.is_none_or(|p| {
        let (label, n) = p.split_once('.').map_or((p, None), |(l, n)| (l, Some(n)));
        matches!(label, "alpha" | "beta" | "rc" | "preview") && n.is_none_or(number)
    });
    if parts.len() == 3 && parts.iter().all(|p| number(p)) && pre_ok { v.to_owned() } else { "other".into() }
}

/// Where the form keeps the screenshots it shows (its data folder: `image()` reads from the app home).
fn shots_dir() -> PathBuf { crate::mods::app_dir().join("data").join("frame-feedback") }

fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { Some("png") }
    else if bytes.starts_with(&[0xff, 0xd8, 0xff]) { Some("jpg") }
    else { None }
}

/// Keeps a pasted or picked image for the form: PNG or JPEG as is, any other
/// image as PNG. Returns its path from the app home.
pub fn attach(bytes: &[u8]) -> Result<String, String> {
    let (bytes, ext) = match sniff(bytes) {
        Some(ext) => (bytes.to_vec(), ext),
        None => {
            let img = image::load_from_memory(bytes).map_err(|_| "That isn't an image Hyper-0x ADE can read.".to_owned())?;
            let mut png = std::io::Cursor::new(Vec::new());
            img.write_to(&mut png, image::ImageFormat::Png).map_err(|_| "Couldn't convert that image.".to_owned())?;
            (png.into_inner(), "png")
        }
    };
    if bytes.len() > MAX_IMAGE_BYTES { return Err("That image is over 5 MB.".into()); }
    let dir = shots_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let name = format!("shot-{stamp}.{ext}");
    std::fs::write(dir.join(&name), bytes).map_err(|e| e.to_string())?;
    Ok(format!("data/frame-feedback/{name}"))
}

/// Picker and external drops share the same conversion and size limits.
pub fn attach_files(paths: &[PathBuf]) -> Vec<Value> {
    paths.iter().take(MAX_IMAGES).map(|p| {
        match std::fs::read(p) {
            Ok(bytes) => match attach(&bytes) {
                Ok(path) => json!({ "path": path }),
                Err(error) => json!({ "error": error }),
            },
            Err(_) => json!({ "error": "Couldn't read that file." }),
        }
    }).collect()
}

/// Drops the form's screenshots (a new form starts empty; a sent one is done with them).
pub fn clear_shots() {
    let Ok(entries) = std::fs::read_dir(shots_dir()) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with("shot-") { let _ = std::fs::remove_file(e.path()); }
    }
}

/// A path `attach` returned, checked again before it leaves the machine.
fn shot_file(rel: &str) -> Result<PathBuf, String> {
    let name = rel.strip_prefix("data/frame-feedback/").filter(|n| n.starts_with("shot-") && !n.contains(['/', '\\']))
        .ok_or("Unknown screenshot.")?;
    let path = shots_dir().join(name);
    let bytes = std::fs::read(&path).map_err(|_| "A screenshot is gone. Remove it and add it again.".to_owned())?;
    if bytes.len() > MAX_IMAGE_BYTES || sniff(&bytes).is_none() { return Err("A screenshot isn't a PNG or JPEG under 5 MB.".into()); }
    Ok(path)
}

const LOG_LINES: usize = 200;
/// The core's redaction takes 64 KB.
const LOG_MAX: usize = 60_000;
const LOG_LINE_MAX: usize = 4000;
const LOG_READ: u64 = 256 * 1024;
/// Base64 bytes of one picture; PostHog takes about 1 MB an event.
const PICTURE_MAX: usize = 700_000;
const PICTURE_SIDE: u32 = 1920;

/// The local core's log, found the way the core finds its state folder.
fn core_log(env: impl Fn(&str) -> Option<PathBuf>, home: &Path, windows: bool) -> PathBuf {
    let env = |k: &str| env(k).filter(|v| !v.as_os_str().is_empty());
    let state = env("XDG_STATE_HOME").unwrap_or_else(|| {
        if windows {
            env("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData").join("Local"))
        } else {
            home.join(".local").join("state")
        }
    });
    let session = env("H0X_CORE_SESSION").map(|s| s.to_string_lossy().trim().to_owned()).filter(|s| !s.is_empty());
    state.join("h0x-core").join(session.as_deref().unwrap_or("default")).join("core.log")
}

/// The last whole lines of `text`, within the line and size limits.
fn last_lines(text: &str) -> String {
    let mut size = 0;
    let mut kept: Vec<&str> = text
        .lines()
        .rev()
        .take(LOG_LINES)
        // Left out whole: a cut could leave half a secret that redaction no longer knows.
        .map(|l| if l.len() > LOG_LINE_MAX { "[long line left out]" } else { l })
        .take_while(|l| {
            size += l.len() + 1;
            size <= LOG_MAX
        })
        .collect();
    kept.reverse();
    kept.join("\n")
}

/// The raw last lines of a log file; `None` when there is none.
fn tail(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let skipped = file.metadata().ok()?.len().saturating_sub(LOG_READ);
    file.seek(std::io::SeekFrom::Start(skipped)).ok()?;
    let mut bytes = Vec::new();
    file.take(LOG_READ).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // The first line after a jump is cut.
    let text = if skipped > 0 { text.split_once('\n').map_or("", |(_, rest)| rest) } else { &text };
    Some(last_lines(text)).filter(|t| !t.is_empty())
}

pub fn log_tail() -> Option<String> {
    tail(&core_log(|k| std::env::var_os(k).map(PathBuf::from), &crate::mods::home(), cfg!(windows)))
}

/// What one open window has cleaned already: the core is asked once for each text.
#[derive(Default)]
pub struct Form {
    message: Option<(String, String)>,
    /// `Ok(None)`: there is no log. `Err`: it could not be cleaned, so it is left out.
    log: Option<Result<Option<String>, ()>>,
    /// The core did not redact once; it is not asked again.
    core_silent: bool,
    /// The line about earlier reports that could not be sent.
    unsent: Option<Option<String>>,
}

impl Form {
    /// The report as it will be sent, from `draft`: `{body, direct, hasLog, note}`. `redact`
    /// is the core's secret redaction.
    pub fn preview(
        &mut self,
        mut draft: Value,
        with_log: bool,
        log: impl FnOnce() -> Option<String>,
        redact: &dyn Fn(&str) -> Option<String>,
        home: &str,
        unsent: impl FnOnce() -> Vec<String>,
    ) -> Value {
        let raw = draft["message"].as_str().unwrap_or_default().to_owned();
        if self.message.as_ref().is_none_or(|(was, _)| *was != raw) {
            let redacted = if raw.is_empty() || self.core_silent { None } else { redact(&raw) };
            self.core_silent |= redacted.is_none() && !raw.is_empty();
            let mut clean = crate::analytics::clean_lines(redacted.as_deref().unwrap_or(&raw), home);
            // Cleaning can lengthen a text that fitted.
            if raw.encode_utf16().count() <= 4000 {
                let mut units = 0;
                clean = clean.chars().take_while(|c| {
                    units += c.len_utf16();
                    units <= 4000
                }).collect();
            }
            self.message = Some((raw, clean));
        }
        let silent = self.core_silent;
        let log = self.log.get_or_insert_with(|| {
            let Some(raw) = log() else { return Ok(None) };
            let redacted = if silent { None } else { redact(&raw) };
            redacted.map(|t| Some(last_lines(&crate::analytics::clean_lines(&t, home)))).ok_or(())
        });
        draft["message"] = self.message.as_ref().map(|(_, clean)| clean.clone()).into();
        draft["system"] = crate::analytics::device_details();
        if with_log && let Ok(Some(text)) = log {
            draft["log"] = text.clone().into();
        }
        let unsent = self.unsent.get_or_insert_with(|| {
            let numbers = unsent();
            let what = if numbers.len() == 1 { "Report" } else { "Reports" };
            (!numbers.is_empty()).then(|| format!("{what} {} could not be sent.", numbers.join(", ")))
        });
        let cleaning = match (log.is_err(), self.core_silent) {
            (true, true) => Some("The log lines are left out: they could not be cleaned. Secrets in your text were not checked either: read it below."),
            (true, false) => Some("The log lines are left out: they could not be cleaned."),
            (false, true) => Some("Secrets in your text could not be checked: read it below."),
            (false, false) => None,
        };
        let note = [unsent.as_deref(), cleaning].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let note = Some(note).filter(|n| !n.is_empty());
        json!({ "body": draft, "direct": true, "hasLog": matches!(log, Ok(Some(_))), "note": note })
    }
}

/// `bytes` as base64 JPEG, made smaller until it fits one event. Encoding again also drops
/// whatever else the file held.
fn picture(bytes: &[u8]) -> Result<String, String> {
    use base64::Engine;
    let unreadable = || "A screenshot can't be read. Remove it and add it again.".to_owned();
    let full = image::DynamicImage::ImageRgb8(image::load_from_memory(bytes).map_err(|_| unreadable())?.into_rgb8());
    let mut side = PICTURE_SIDE;
    loop {
        let small = (full.width().max(full.height()) > side).then(|| full.resize(side, side, image::imageops::FilterType::Triangle));
        let shown = small.as_ref().unwrap_or(&full);
        for quality in [85, 70, 55] {
            let mut jpeg = Vec::new();
            shown.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality)).map_err(|_| unreadable())?;
            let text = base64::engine::general_purpose::STANDARD.encode(jpeg);
            if text.len() < PICTURE_MAX {
                return Ok(text);
            }
        }
        side = side * 3 / 4;
    }
}

/// `HX-` and 4 characters without look-alikes (no 0/O, 1/I).
fn number() -> String {
    use sha2::Digest;
    const LETTERS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let hash = sha2::Sha256::digest(format!("{nanos} {} {n} {}", std::process::id(), crate::mods::app_dir().display()).as_bytes());
    format!("HX-{}", hash.iter().take(4).map(|b| LETTERS[usize::from(*b % 32)] as char).collect::<String>())
}

/// The `$exception` properties of one report: PostHog names the issue after the first line.
fn properties(number: &str, body: &Value) -> Value {
    let mut p = body.clone();
    let text = p.as_object_mut().and_then(|o| {
        o.remove("v");
        o.remove("message")
    });
    let text = text.and_then(|t| t.as_str().map(str::to_owned)).unwrap_or_default();
    let name: String = text.lines().next().unwrap_or_default().chars().take(200).collect();
    p["number"] = number.into();
    p["text"] = text.into();
    p["$exception_list"] = json!([{ "type": "BugReport", "value": name, "mechanism": { "handled": true, "synthetic": false } }]);
    p["$exception_level"] = "error".into();
    p
}

fn checked(body: &Value, shots: &[String]) -> Result<Vec<PathBuf>, String> {
    validate(body)?;
    if shots.len() > MAX_IMAGES || body["images"].as_u64() != Some(shots.len() as u64) {
        return Err("Up to 3 screenshots.".into());
    }
    shots.iter().map(|s| shot_file(s)).collect()
}

/// Sends the reviewed report to PostHog (blocking): its number, and whether it arrived or waits.
pub fn report(body: Value, shots: Vec<String>) -> Result<(String, bool), String> {
    let pictures = checked(&body, &shots)?
        .iter()
        .map(|file| picture(&std::fs::read(file).map_err(|e| format!("A screenshot can't be read: {e}"))?))
        .collect::<Result<Vec<_>, _>>()?;
    let number = number();
    let sent = crate::analytics::bug_report(&number, properties(&number, &body), &pictures)?;
    Ok((number, sent))
}

fn validate(body: &Value) -> Result<(), String> {
    let message = body["message"].as_str().unwrap_or_default();
    if message.is_empty() { return Err("Write a message first.".into()); }
    if message.encode_utf16().count() > 4000 { return Err("Keep the message to 4000 characters.".into()); }
    if let Some(email) = body["email"].as_str() {
        let valid = email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && domain.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
                && !domain.contains('@')
        });
        if email.len() > 254 || !valid || email.chars().any(char::is_whitespace) {
            return Err("Enter a plain email address, or leave it blank.".into());
        }
    }
    Ok(())
}

/// Opens a new GitHub issue in the browser, prefilled with the reviewed draft.
/// Screenshots are checked but never uploaded: they stay in the form's folder
/// for the person to drag into the issue.
pub async fn send(body: Value, shots: Vec<String>) -> Result<(), String> {
    checked(&body, &shots)?;
    crate::links::open(&crate::links::Target::Url(issue_url(&body)));
    Ok(())
}

/// `ISSUES_URL?title=…&body=…`: the message's first line as the title, the
/// whole draft in the body, cut (with a note) to keep the link under `MAX_URL`.
fn issue_url(body: &Value) -> String {
    let message = body["message"].as_str().unwrap_or_default();
    let title: String = message.lines().next().unwrap_or_default().chars().take(80).collect();
    let field = |k: &str| body[k].as_str().unwrap_or_default().to_owned();
    let email = field("email");
    let text = format!(
        "{message}\n\n---\n- from: {}\n- email: {}\n- app: {} ({} {})\n- core: {}\n- layout: {}\n- screenshots: {} (drag them into this issue)\n",
        field("from"),
        if email.is_empty() { "-" } else { email.as_str() },
        body["app"]["version"].as_str().unwrap_or_default(),
        body["app"]["os"].as_str().unwrap_or_default(),
        body["app"]["arch"].as_str().unwrap_or_default(),
        body["core"]["version"].as_str().unwrap_or("-"),
        field("layout"),
        body["images"].as_u64().unwrap_or(0),
    );
    let url = format!("{ISSUES_URL}?title={}&body=", encode(&title));
    let budget = MAX_URL - 1 - url.len();
    let body = encode(&text);
    if body.len() <= budget {
        return url + &body;
    }
    let room = budget - encode(TRUNCATED).len();
    let mut used = 0;
    let end = text
        .char_indices()
        .find_map(|(i, c)| {
            used += encode(c.encode_utf8(&mut [0; 4])).len();
            (used > room).then_some(i)
        })
        .unwrap_or(text.len());
    url + &encode(&text[..end]) + &encode(TRUNCATED)
}

/// Percent-encodes everything but unreserved characters (RFC 3986).
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_are_releases_or_other() {
        assert_eq!(version("0.2.0"), "0.2.0");
        assert_eq!(version("h0x-core 0.1.5"), "0.1.5");
        assert_eq!(version("0.2.0-rc.1"), "0.2.0-rc.1");
        assert_eq!(version("0.2.0-my/secret path"), "other");
        assert_eq!(version("h0x-core 0.1.5-acmeclient"), "other");
        assert_eq!(version("0.1.5-rc.x"), "other");
        assert_eq!(version("dev"), "other");
    }

    #[test]
    fn payload_is_text_only_and_custom_layouts_are_hidden() {
        let body = draft("  broken  ", "  ", 2, "agent", "private-layout");
        assert_eq!(body["message"], "broken");
        assert_eq!(body["email"], Value::Null);
        assert_eq!(body["from"], "agent");
        assert_eq!(body["layout"], "other");
        assert_eq!(body["images"], 2);
        assert_eq!(body.as_object().unwrap().len(), 8);
        assert!(body.get("install").is_none());
        assert_eq!(draft("ok", "a@b.c", 0, "person", "main")["layout"], "main");
    }
    #[test]
    fn invalid_message_and_email_are_explained() {
        for (message, email) in [("", ""), (&"x".repeat(4001), ""), ("ok", "bad"), ("ok", "a b@c.d")] {
            assert!(validate(&draft(message, email, 0, "person", "main")).is_err());
        }
        assert!(validate(&draft("ok", "a@b.c", 0, "person", "main")).is_ok());
    }
    #[test]
    fn the_issue_link_targets_the_repo_and_carries_the_draft() {
        let url = issue_url(&draft("Tabs vanish\nafter a resize & reload", "me@x.y", 1, "person", "main"));
        assert!(url.starts_with("https://github.com/hyper-0x/h0x-ADE-Releases/issues/new?title=Tabs%20vanish&body="), "{url}");
        assert_eq!(url.matches('&').count(), 1, "everything else is encoded: {url}");
        assert!(url.contains("resize%20%26%20reload"), "{url}");
        assert!(url.contains("email%3A%20me%40x.y"), "{url}");
        assert!(url.contains("screenshots%3A%201"), "{url}");
        let blank = issue_url(&draft("x", "", 0, "person", "main"));
        assert!(blank.contains("email%3A%20-"), "{blank}");
        assert_eq!(encode(""), "");
        assert_eq!(encode("a b/\u{e9}"), "a%20b%2F%C3%A9");
    }
    #[test]
    fn a_long_draft_is_cut_on_a_character_to_keep_the_link_short() {
        for c in ["\u{e9}", "\u{1F600}"] {
            let url = issue_url(&draft(&c.repeat(4000), "", 0, "person", "main"));
            assert!(url.len() < MAX_URL, "{}", url.len());
            assert!(url.is_ascii());
            let body = url.split_once("&body=").unwrap().1;
            let kept = body.strip_suffix(&encode(TRUNCATED)).expect("ends with the truncation note");
            let one = encode(c);
            assert!(!kept.is_empty(), "{kept}");
            assert_eq!(kept, one.repeat(kept.len() / one.len()), "cut between characters, never inside one");
        }
        let short = issue_url(&draft("short", "", 0, "person", "main"));
        assert!(!short.contains("truncated"), "{short}");
    }
    #[test]
    fn the_issue_title_is_the_first_line_cut_at_80_characters() {
        let title = |url: &str| url.split_once("?title=").unwrap().1.split_once("&body=").unwrap().0.to_owned();
        // An empty draft still makes a well-formed link, with an empty title.
        let empty = issue_url(&draft("", "", 0, "person", "main"));
        assert!(empty.starts_with("https://github.com/hyper-0x/h0x-ADE-Releases/issues/new?title=&body="), "{empty}");
        // 80 is kept whole; 200 is cut to 80 in the title but whole in the body.
        assert_eq!(title(&issue_url(&draft(&"a".repeat(80), "", 0, "person", "main"))), "a".repeat(80));
        let long = issue_url(&draft(&format!("{}\nsecond line", "b".repeat(200)), "", 0, "person", "main"));
        assert_eq!(title(&long), "b".repeat(80));
        assert!(long.contains(&format!("&body={}%0Asecond%20line", "b".repeat(200))), "{long}");
        // Non-ASCII is cut by character, never inside one, and fully encoded.
        let accents = issue_url(&draft(&"\u{e9}".repeat(200), "", 0, "person", "main"));
        assert_eq!(title(&accents), "%C3%A9".repeat(80));
        let emoji = issue_url(&draft("\u{1F600} \u{65e5}\u{672c}", "", 0, "person", "main"));
        assert_eq!(title(&emoji), "%F0%9F%98%80%20%E6%97%A5%E6%9C%AC");
        assert!(emoji.is_ascii(), "{emoji}");
        // A Windows line ending ends the first line too.
        assert_eq!(title(&issue_url(&draft("crash\r\nat start", "", 0, "person", "main"))), "crash");
    }

    #[test]
    fn the_preview_cleans_text_and_log_and_says_when_it_cannot() {
        let home = r"C:\Users\Jane Doe";
        let redact = |t: &str| Some(t.replace("sk-secret", "[redacted]"));
        let log = || Some("opened C:\\Users\\Jane Doe\\app\\x.rs\nkey sk-secret".to_owned());
        let said = "It broke at C:\\Users\\Jane Doe\\a b\\c.txt\nkey sk-secret, mail jane@example.com";
        let mut form = Form::default();
        let p = form.preview(draft(said, "jane@example.com", 0, "person", "main"), true, log, &redact, home, Vec::new);
        assert_eq!(p["body"]["message"], "It broke at ~\\a b\\c.txt\nkey [redacted], mail [email]");
        assert_eq!(p["body"]["log"], "opened ~\\app\\x.rs\nkey [redacted]");
        assert_eq!((&p["body"]["email"], &p["hasLog"], &p["note"]), (&json!("jane@example.com"), &json!(true), &Value::Null));
        let sent = properties("HX-TEST", &p["body"]);
        assert_eq!(sent["text"], p["body"]["message"]);
        assert_eq!(sent["$exception_list"][0]["value"], "It broke at ~\\a b\\c.txt");
        assert_eq!(sent["$exception_list"][0]["type"], "BugReport");
        let unticked = form.preview(draft(said, "", 0, "person", "main"), false, || panic!("read once"), &redact, home, Vec::new);
        assert!(unticked["body"].get("log").is_none() && unticked["hasLog"] == true);

        let silent = Form::default().preview(draft("x", "", 0, "person", "main"), true, log, &|_| None, home, Vec::new);
        assert!(silent["body"].get("log").is_none() && silent["hasLog"] == false, "{silent}");
        assert!(silent["note"].as_str().unwrap().starts_with("The log lines are left out"), "{silent}");
        let none = Form::default().preview(draft("", "", 0, "person", "main"), true, || None, &|_| None, home, Vec::new);
        assert!(none["hasLog"] == false && none["note"].is_null(), "{none}");
        let mut form = Form::default();
        let lost = form.preview(draft("", "", 0, "person", "main"), true, || None, &redact, home, || vec!["HX-7K2M".into()]);
        assert_eq!(lost["note"], "Report HX-7K2M could not be sent.");
        let typed = form.preview(draft("a", "", 0, "person", "main"), true, || None, &redact, home, || panic!("asked once"));
        assert_eq!(typed["note"], lost["note"], "it stays while the window is open");
    }

    #[test]
    fn a_log_keeps_200_whole_lines_and_60_kb_from_the_end() {
        let many: String = (0..500).map(|i| format!("line {i}\n")).collect();
        let kept = last_lines(&many);
        assert_eq!((kept.lines().count(), kept.lines().next(), kept.lines().last()), (200, Some("line 300"), Some("line 499")));
        let wide = format!("{}\n", "w".repeat(1000)).repeat(200);
        assert!(last_lines(&wide).len() <= LOG_MAX);
        assert_eq!(last_lines(&format!("a\n{}\nb", "x".repeat(5000))), "a\n[long line left out]\nb");
        assert_eq!(tail(Path::new("no/such/core.log")), None);
        let home = Path::new("/home/u");
        let env = |k: &str| (k == "H0X_CORE_SESSION").then(|| PathBuf::from("test-1"));
        assert_eq!(core_log(env, home, false), home.join(".local/state").join("h0x-core").join("test-1").join("core.log"));
        assert_eq!(core_log(|_| None, home, true), home.join("AppData").join("Local").join("h0x-core").join("default").join("core.log"));
    }

    #[test]
    fn a_huge_picture_becomes_a_small_jpeg_and_a_broken_one_is_refused() {
        use base64::Engine;
        // Noise does not compress: both the quality and the size have to go down.
        let mut seed = 1u32;
        let noise = image::RgbImage::from_fn(3000, 2000, |_, _| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            image::Rgb(seed.to_be_bytes()[..3].try_into().unwrap())
        });
        let mut png = std::io::Cursor::new(Vec::new());
        noise.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let text = picture(&png.into_inner()).unwrap();
        assert!(text.len() < PICTURE_MAX, "{}", text.len());
        let jpeg = base64::engine::general_purpose::STANDARD.decode(text).unwrap();
        let shown = image::load_from_memory(&jpeg).unwrap();
        assert!(sniff(&jpeg) == Some("jpg") && shown.width() <= PICTURE_SIDE);
        assert!(picture(b"\x89PNG\r\n\x1a\nbroken").is_err());
    }

    #[test]
    fn a_report_number_has_no_look_alikes() {
        for _ in 0..200 {
            let n = number();
            assert!(n.len() == 7 && n.starts_with("HX-") && !n[3..].contains(['0', 'O', '1', 'I']), "{n}");
        }
    }

    #[test]
    fn only_png_and_jpeg_leave_as_they_are() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\nrest"), Some("png"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some("jpg"));
        assert_eq!(sniff(b"GIF89a"), None);
        assert!(shot_file("data/frame-feedback/../../settings.json").is_err());
        assert!(shot_file("/etc/passwd").is_err());
    }
}
