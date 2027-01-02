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
    let mut added: Vec<Value> = paths.iter().take(MAX_IMAGES).map(|p| {
        match std::fs::read(p) {
            Ok(bytes) => match attach(&bytes) {
                Ok(path) => json!({ "path": path }),
                Err(error) => json!({ "error": error }),
            },
            Err(_) => json!({ "error": "Couldn't read that file." }),
        }
    }).collect();
    if paths.len() > MAX_IMAGES {
        added.push(json!({ "error": "Up to 3 screenshots." }));
    }
    added
}

/// Drops the form's screenshots (a new form starts empty; a sent one is done with them).
pub fn clear_shots() {
    let Ok(entries) = std::fs::read_dir(shots_dir()) else { return };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with("shot-") { let _ = std::fs::remove_file(e.path()); }
    }
}

/// A path `attach` returned, checked again before it leaves the machine.
fn shot_file(rel: &str) -> Result<Vec<u8>, String> {
    let name = rel.strip_prefix("data/frame-feedback/").filter(|n| n.starts_with("shot-") && !n.contains(['/', '\\']))
        .ok_or("Unknown screenshot.")?;
    let path = shots_dir().join(name);
    let bytes = std::fs::read(&path).map_err(|_| "A screenshot is gone. Remove it and add it again.".to_owned())?;
    if bytes.len() > MAX_IMAGE_BYTES || sniff(&bytes).is_none() { return Err("A screenshot isn't a PNG or JPEG under 5 MB.".into()); }
    Ok(bytes)
}

const LOG_LINES: usize = 200;
/// The longest text the core's redaction takes.
const REDACT_MAX: usize = 64 * 1024;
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
            // A text too long for the core says nothing about the core: ask again once it fits.
            let ask = !raw.is_empty() && raw.len() <= REDACT_MAX;
            let redacted = if ask && !self.core_silent { redact(&raw) } else { None };
            self.core_silent |= ask && redacted.is_none();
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
    let mut seen = image::load_from_memory(bytes).map_err(|_| unreadable())?.into_rgba8();
    // Laid on white: JPEG has no transparency, and the colours under it must not come back.
    for pixel in seen.pixels_mut() {
        let alpha = u16::from(pixel[3]);
        for c in &mut pixel.0[..3] {
            *c = ((u16::from(*c) * alpha + 255 * (255 - alpha)) / 255) as u8;
        }
    }
    let full = image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(seen).into_rgb8());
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

/// `HX-` and 5 characters without look-alikes (no 0/O, 1/I).
fn number() -> String {
    use sha2::Digest;
    const LETTERS: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let hash = sha2::Sha256::digest(format!("{nanos} {} {n} {}", std::process::id(), crate::mods::app_dir().display()).as_bytes());
    format!("HX-{}", hash.iter().take(5).map(|b| LETTERS[usize::from(*b % 32)] as char).collect::<String>())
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

/// The reviewed draft and its screenshots, checked; the pictures as they are now (a window
/// opened later clears the form's folder).
pub fn checked(body: &Value, shots: &[String]) -> Result<Vec<Vec<u8>>, String> {
    validate(body)?;
    if shots.len() > MAX_IMAGES || body["images"].as_u64() != Some(shots.len() as u64) {
        return Err("Up to 3 screenshots.".into());
    }
    shots.iter().map(|s| shot_file(s)).collect()
}

/// Sends the reviewed report to PostHog (blocking): its number, and whether it arrived or waits.
/// `open` lives as long as the window: once it is gone, a notice tells how it went.
pub fn report(body: Value, shots: Vec<Vec<u8>>, open: std::sync::Weak<()>) -> Result<(String, bool), String> {
    let number = number();
    let props = properties(&number, &body);
    let sent = crate::analytics::bug_report(&number, props.clone(), || shots.iter().map(|s| picture(s)).collect());
    if open.strong_count() == 0 {
        let kept = sent.is_err() && crate::analytics::keep_unsent(&number, &props);
        let (level, text) = closed_notice(&number, &sent, kept);
        crate::agent_install::queue_toast("Report a bug", level, &text, json!([]));
    }
    Ok((number, sent?))
}

/// What the person who closed the window is told: the notice's level and words.
fn closed_notice(number: &str, sent: &Result<bool, String>, kept: bool) -> (&'static str, String) {
    match sent {
        Ok(true) => ("info", format!("Your bug report {number} was sent. Thank you.")),
        Ok(false) => ("info", format!("Your bug report {number} is saved. It goes out when you are online.")),
        Err(why) => {
            let why = why.trim_end_matches(" Your text is still here.");
            let words = if kept { "Its words are kept on this computer" } else { "Its words could not be kept" };
            ("error", format!("Your bug report could not be sent: {why} {words} (report {number})."))
        }
    }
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
            assert!(n.len() == 8 && n.starts_with("HX-") && !n[3..].contains(['0', 'O', '1', 'I']), "{n}");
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

    /// The app home of a test that keeps screenshots: none in the first process, which runs
    /// `name` again alone with a home of its own.
    fn own_home(name: &str) -> Option<PathBuf> {
        const CHILD: &str = "H0X_ADE_TEST_FEEDBACK";
        if let Some(home) = std::env::var_os(CHILD) {
            return Some(home.into());
        }
        let home = std::env::temp_dir().join(format!("h0x-feedback-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("feedback::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env(CHILD, &home)
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        None
    }

    fn encoded(image: impl Into<image::DynamicImage>, format: image::ImageFormat) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.into().write_to(&mut bytes, format).unwrap();
        bytes.into_inner()
    }

    /// The bytes of the picture that leaves.
    fn leaves(bytes: &[u8]) -> Vec<u8> {
        use base64::Engine;
        let text = picture(bytes).unwrap();
        assert!(text.len() < PICTURE_MAX, "{}", text.len());
        base64::engine::general_purpose::STANDARD.decode(text).unwrap()
    }

    #[test]
    fn a_message_of_4000_characters_goes_and_an_empty_one_or_4001_does_not() {
        // An emoji counts as two, as in the window's own field.
        for text in ["x".repeat(4000), "\u{1F600}".repeat(2000), "\u{5d0}".repeat(4000)] {
            assert_eq!(validate(&draft(&text, "", 0, "person", "main")), Ok(()));
        }
        for text in ["x".repeat(4001), "\u{1F600}".repeat(2000) + "x"] {
            assert_eq!(validate(&draft(&text, "", 0, "person", "main")).unwrap_err(), "Keep the message to 4000 characters.");
        }
        for text in ["", "   ", "\t\r\n \n", "\u{a0}\u{2003}"] {
            assert_eq!(validate(&draft(text, "", 0, "person", "main")).unwrap_err(), "Write a message first.", "{text:?}");
        }
        // 4000 characters that cleaning makes longer are cut to 4000, never refused for it.
        let addresses = "a@b ".repeat(999) + "a@bc";
        assert_eq!(addresses.len(), 4000);
        let p = Form::default().preview(draft(&addresses, "", 0, "person", "main"), false, || None, &|t| Some(t.into()), "/home/jane", Vec::new);
        assert_eq!(p["body"]["message"].as_str().unwrap().chars().count(), 4000);
        assert_eq!(validate(&p["body"]), Ok(()));
    }

    #[test]
    fn emoji_and_right_to_left_text_arrive_as_written_and_name_the_issue() {
        let said = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} \u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{645}\u{631}\u{62d}\u{628}\u{627}\n\u{202e}second\u{202c} line";
        let p = Form::default().preview(draft(said, "", 0, "person", "main"), false, || None, &|t| Some(t.into()), "/Users/jane", Vec::new);
        assert_eq!(p["body"]["message"], said);
        let sent = properties("HX-TEST", &p["body"]);
        assert_eq!(sent["text"], said);
        assert_eq!(sent["$exception_list"][0]["value"], said.lines().next().unwrap());
        // A first line of 4000 emoji is cut between two of them.
        let long = properties("HX-TEST", &draft(&"\u{1F600}".repeat(2000), "", 0, "person", "main"));
        assert_eq!(long["$exception_list"][0]["value"], "\u{1F600}".repeat(200));
    }

    #[test]
    fn what_is_sent_is_what_the_preview_shows() {
        let log = || Some("first\nkey sk-secret".to_owned());
        let redact = |t: &str| Some(t.replace("sk-secret", "[redacted]"));
        for with_log in [true, false] {
            let shown = Form::default().preview(draft("It broke\nkey sk-secret", "a@b.c", 2, "person", "main"), with_log, log, &redact, "/Users/jane", Vec::new);
            let shown = shown["body"].as_object().unwrap();
            let sent = properties("HX-TEST", &Value::Object(shown.clone()));
            let sent = sent.as_object().unwrap();
            assert_eq!(shown.contains_key("log"), with_log);
            assert!(!format!("{sent:?}").contains("sk-secret"), "{sent:?}");
            for (key, value) in shown.iter().filter(|(k, _)| *k != "v") {
                let to = if key == "message" { "text" } else { key };
                assert_eq!(sent.get(to), Some(value), "{key}");
            }
            // Only the number and what PostHog needs to show the report come on top.
            let added: Vec<&String> = sent.keys().filter(|k| !shown.contains_key(*k)).collect();
            assert_eq!(added.len(), 4, "{added:?}");
            for key in added {
                assert!(["number", "text", "$exception_list", "$exception_level"].contains(&key.as_str()), "{key}");
            }
        }
    }

    #[test]
    fn the_home_folder_and_its_name_leave_neither_in_the_text_nor_in_the_log() {
        let windows = (
            r"C:\Users\Jane Doe",
            &[
                r"at C:\Users\Jane Doe\app\x.rs:3",
                r"at c:\users\jane doe\app",
                r#"open "C:\\Users\\Jane Doe\\app\\x.rs" failed"#,
                "at C:/Users/Jane Doe/app",
                "at /c/Users/Jane Doe/app",
                r"at \\?\C:\Users\Jane Doe\app",
                "Jane Doe signed in",
            ][..],
        );
        let mac = (
            "/Users/jane.doe",
            &["at /Users/jane.doe/Library/Logs/x.log", "(/Users/jane.doe)", "cwd=/Users/jane.doe", "jane.doe signed in", "JANE.DOE: denied"][..],
        );
        for (home, lines) in [windows, mac] {
            let name = home.rsplit(['/', '\\']).next().unwrap().to_lowercase();
            for line in lines {
                let p = Form::default().preview(draft(line, "", 0, "person", "main"), true, || Some((*line).to_owned()), &|t| Some(t.into()), home, Vec::new);
                for part in ["message", "log"] {
                    let text = p["body"][part].as_str().unwrap();
                    assert!(!text.is_empty() && !text.to_lowercase().contains(&name), "{part} of {line}: {text}");
                }
            }
        }
    }

    // The core refuses a text over 64 KB; once it is shortened, the core can clean it again.
    #[test]
    fn a_secret_is_still_removed_after_a_pasted_text_was_too_long_and_got_shortened() {
        let redact = |t: &str| (t.len() <= 64 * 1024).then(|| t.replace("sk-secret", "[redacted]"));
        let mut form = Form::default();
        let mut shown = |text: &str| form.preview(draft(text, "", 0, "person", "main"), true, || None, &redact, "/Users/jane", Vec::new);
        shown("");
        shown(&"a pasted log line\n".repeat(5000));
        let p = shown("key sk-secret");
        assert_eq!(p["body"]["message"], "key [redacted]", "{}", p["note"]);
    }

    #[test]
    fn a_log_that_is_empty_huge_one_endless_line_or_not_text_is_no_problem() {
        let dir = std::env::temp_dir().join(format!("h0x-feedback-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let read = |name: &str, bytes: &[u8]| {
            let file = dir.join(name);
            std::fs::write(&file, bytes).unwrap();
            tail(&file)
        };
        assert_eq!(read("empty.log", b""), None);
        assert_eq!(read("endless.log", &vec![b'x'; 300 * 1024]), None);
        assert_eq!(tail(&dir), None, "a folder in its place");
        assert_eq!(read("windows.log", b"one\r\ntwo\r\n").as_deref(), Some("one\ntwo"));
        let huge: String = (0..200_000).map(|i| format!("line {i}\n")).collect();
        let kept = read("huge.log", huge.as_bytes()).unwrap();
        assert_eq!((kept.lines().count(), kept.lines().next(), kept.lines().last()), (200, Some("line 199800"), Some("line 199999")));
        // Every byte there is, more than is read: bytes that are no text take three when replaced.
        let junk: Vec<u8> = (0..400_000_u32).map(|i| (i % 256) as u8).collect();
        let kept = read("junk.log", &junk).unwrap();
        assert!(kept.len() <= LOG_MAX && kept.lines().count() <= LOG_LINES, "{}", kept.len());
        let p = Form::default().preview(draft("x", "", 0, "person", "main"), true, || Some(kept), &|t| Some(t.into()), "/Users/jane", Vec::new);
        assert!(p["hasLog"] == true && p["body"]["log"].as_str().unwrap().len() <= LOG_MAX);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_picture_of_one_pixel_or_one_line_leaves_as_a_jpeg() {
        for (width, height, side) in [(1, 1, 1), (20_000, 1, PICTURE_SIDE), (1, 20_000, PICTURE_SIDE)] {
            let jpeg = leaves(&encoded(image::RgbImage::new(width, height), image::ImageFormat::Png));
            let shown = image::load_from_memory(&jpeg).unwrap();
            assert_eq!(sniff(&jpeg), Some("jpg"));
            assert_eq!((shown.width().max(shown.height()), shown.width().min(shown.height())), (side, 1), "{width}x{height}");
        }
    }

    #[test]
    fn what_else_a_picture_file_holds_does_not_leave() {
        const HIDDEN: &[u8] = b"GPS 52.3702 4.8952 jane";
        let plain = image::RgbImage::from_pixel(40, 30, image::Rgb([200, 30, 30]));
        let mut png = encoded(plain.clone(), image::ImageFormat::Png);
        png.extend_from_slice(HIDDEN);
        // A comment right after the start of the JPEG, where cameras keep their details.
        let mut jpeg = encoded(plain, image::ImageFormat::Jpeg);
        let mut comment = vec![0xff, 0xfe, 0, (HIDDEN.len() + 2) as u8];
        comment.extend_from_slice(HIDDEN);
        jpeg.splice(2..2, comment);
        for file in [png, jpeg] {
            let has = |bytes: &[u8]| bytes.windows(HIDDEN.len()).any(|w| w == HIDDEN);
            assert!(has(&file));
            let sent = leaves(&file);
            assert!(!has(&sent));
            let shown = image::load_from_memory(&sent).unwrap().into_rgb8();
            assert_eq!(shown.dimensions(), (40, 30));
            assert!(shown.get_pixel(20, 15)[0] > 150 && shown.get_pixel(20, 15)[1] < 90, "still the picture");
        }
    }

    // A cut-out or rubbed-out part keeps its colours in the file, and the window shows nothing there.
    #[test]
    fn what_is_transparent_in_a_picture_stays_unseen() {
        let half = image::RgbaImage::from_fn(64, 64, |x, _| {
            let hidden = if x % 32 < 16 { [255, 0, 0] } else { [0, 255, 0] };
            image::Rgba([hidden[0], hidden[1], hidden[2], 0])
        });
        let shown = image::load_from_memory(&leaves(&encoded(half, image::ImageFormat::Png))).unwrap().into_rgb8();
        let (one, other) = (shown.get_pixel(8, 32), shown.get_pixel(24, 32));
        let far = one.0.iter().zip(other.0).map(|(a, b)| a.abs_diff(b)).max().unwrap();
        assert!(far < 16, "the erased pattern can be seen: {one:?} beside {other:?}");
    }

    #[test]
    fn a_picture_is_known_by_what_it_holds_and_a_bad_file_says_why() {
        let Some(home) = own_home("a_picture_is_known_by_what_it_holds_and_a_bad_file_says_why") else { return };
        let from = home.join("Screen Shot \u{e9} 1");
        std::fs::create_dir_all(&from).unwrap();
        let small = image::RgbImage::new(2, 2);
        let png = encoded(small.clone(), image::ImageFormat::Png);
        let add = |name: &str, bytes: &[u8]| {
            std::fs::write(from.join(name), bytes).unwrap();
            attach_files(&[from.join(name)]).remove(0)
        };
        let path = |v: Value| v["path"].as_str().unwrap_or_else(|| panic!("{v}")).to_owned();
        let named_wrong = path(add("a png.jpg", &png));
        assert!(named_wrong.ends_with(".png"), "{named_wrong}");
        let bitmap = path(add("a bitmap.png", &encoded(small, image::ImageFormat::Bmp)));
        assert_eq!(sniff(&std::fs::read(home.join(&bitmap)).unwrap()), Some("png"));
        for (name, bytes) in [("text.png", &b"not a picture"[..]), ("empty.png", b"")] {
            assert_eq!(add(name, bytes)["error"], "That isn't an image Hyper-0x ADE can read.", "{name}");
        }
        assert_eq!(attach_files(&[from.join("gone.png")])[0]["error"], "Couldn't read that file.");
        let mut big = png.clone();
        big.resize(MAX_IMAGE_BYTES, 0);
        path(add("5 MB.png", &big));
        big.push(0);
        assert_eq!(add("over.png", &big)["error"], "That image is over 5 MB.");

        // What is sent is looked at again: the number of pictures, and each still there.
        let body = |images| draft("words", "", images, "person", "main");
        assert_eq!(checked(&body(2), &[named_wrong.clone(), bitmap.clone()]).unwrap().len(), 2);
        assert!(checked(&body(4), &vec![bitmap.clone(); 4]).is_err(), "a fourth");
        assert!(checked(&body(1), &[named_wrong, bitmap.clone()]).is_err(), "one more than was shown");
        std::fs::remove_file(home.join(&bitmap)).unwrap();
        assert_eq!(checked(&body(1), &[bitmap]).unwrap_err(), "A screenshot is gone. Remove it and add it again.");
    }

    #[test]
    fn picking_four_pictures_says_that_one_was_left_out() {
        let Some(home) = own_home("picking_four_pictures_says_that_one_was_left_out") else { return };
        let png = encoded(image::RgbImage::new(1, 1), image::ImageFormat::Png);
        let files: Vec<PathBuf> = (0..4).map(|i| home.join(format!("{i}.png"))).collect();
        for file in &files {
            std::fs::write(file, &png).unwrap();
        }
        let added = attach_files(&files);
        assert_eq!(added.iter().filter(|a| a["path"].is_string()).count(), 3);
        assert!(added.iter().any(|a| a["error"].is_string()) || added.len() > 3, "the window is not told of the fourth: {added:?}");
    }

    /// The notices queued since the last call, as (level, words).
    fn notices() -> Vec<(String, String)> {
        crate::agent_install::take_toasts()
            .iter()
            .map(|n| {
                assert_eq!(n["title"], "Report a bug");
                (n["level"].as_str().unwrap().to_owned(), n["body"].as_str().unwrap().to_owned())
            })
            .collect()
    }

    /// The names of the files in the reports folder of `home` that end in `end`.
    fn kept(home: &Path, end: &str) -> Vec<String> {
        std::fs::read_dir(home.join("reports"))
            .map(|d| d.flatten().map(|f| f.file_name().to_string_lossy().into_owned()).filter(|n| n.ends_with(end)).collect())
            .unwrap_or_default()
    }

    // An address that is not https is never called: every upload fails at once, without a network.
    const NO_SERVER: &str = "http://example.test";

    #[test]
    fn a_report_that_ends_after_its_window_closed_gives_one_notice_and_an_open_window_none() {
        let Some(home) = own_home("a_report_that_ends_after_its_window_closed_gives_one_notice_and_an_open_window_none") else { return };
        crate::analytics::TestApp::start(&home, NO_SERVER);
        let window = std::sync::Arc::new(());
        let open = || std::sync::Arc::downgrade(&window);
        let closed = std::sync::Weak::new;
        let body = |images| draft("the words", "", images, "person", "main");
        let broken = || vec![b"\x89PNG\r\n\x1a\nbroken".to_vec()];

        // Saved for later.
        assert!(!report(body(0), vec![], open()).unwrap().1);
        assert!(notices().is_empty());
        let (number, sent) = report(body(0), vec![], closed()).unwrap();
        assert_eq!((sent, notices()), (false, vec![("info".into(), format!("Your bug report {number} is saved. It goes out when you are online."))]));
        assert_eq!(kept(&home, ".json").len(), 2);

        // Not sent: the window that is open still has the words, a closed one does not.
        assert!(report(body(1), broken(), open()).unwrap_err().contains("can't be read"));
        assert_eq!((notices(), kept(&home, ".told")), (vec![], vec![]));
        assert!(report(body(1), broken(), closed()).is_err());
        let told = kept(&home, ".told");
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(std::fs::read_to_string(home.join("reports").join(&told[0])).unwrap().contains("the words"));
        let said = notices();
        assert_eq!((said.len(), said[0].0.as_str()), (1, "error"), "{said:?}");
        let number = told[0].trim_end_matches(".told").rsplit_once("HX-").unwrap().1;
        assert!(said[0].1.contains(&format!("Its words are kept on this computer (report HX-{number}).")), "{said:?}");
        assert!(!said[0].1.contains("still here") && !said[0].1.contains("was sent"), "{said:?}");
        assert_eq!(crate::analytics::take_unsent(), Vec::<String>::new(), "the next window does not say it again");
        assert_eq!(kept(&home, ".json").len(), 2, "the two that wait are left alone");

        // Nothing can be written.
        std::fs::remove_dir_all(home.join("reports")).unwrap();
        std::fs::write(home.join("reports"), "a file, not a folder").unwrap();
        assert!(report(body(0), vec![], open()).unwrap_err().contains("Your text is still here."));
        assert!(notices().is_empty());
        assert!(report(body(0), vec![], closed()).is_err());
        let said = notices();
        assert_eq!((said.len(), said[0].0.as_str()), (1, "error"), "{said:?}");
        assert!(said[0].1.contains("Couldn't save the report") && said[0].1.contains("Its words could not be kept"), "{said:?}");
        assert!(!said[0].1.contains("still here"), "{said:?}");
    }

    #[test]
    fn only_a_report_that_arrived_is_called_sent_in_the_notice() {
        let (level, text) = closed_notice("HX-7K2M", &Ok(true), false);
        assert_eq!((level, text.as_str()), ("info", "Your bug report HX-7K2M was sent. Thank you."));
        let refused = Err("The server did not take the report. Your text is still here.".to_owned());
        for (sent, kept, words) in [
            (&Ok(false), false, "is saved"),
            (&refused, true, "could not be sent: The server did not take the report. Its words are kept on this computer"),
            (&refused, false, "could not be sent: The server did not take the report. Its words could not be kept"),
        ] {
            let (_, text) = closed_notice("HX-7K2M", sent, kept);
            assert!(text.contains(words) && text.contains("HX-7K2M") && !text.contains("was sent"), "{text}");
        }
    }

    // The preview against the file the upload is read from, and not one field that was not shown.
    #[test]
    fn every_field_that_leaves_is_one_the_preview_showed() {
        use base64::Engine;
        let Some(home) = own_home("every_field_that_leaves_is_one_the_preview_showed") else { return };
        crate::analytics::TestApp::start(&home, NO_SERVER);
        let log = || Some("opened C:\\Users\\Jane Doe\\x.rs\nkey sk-secret".to_owned());
        let redact = |t: &str| Some(t.replace("sk-secret", "[redacted]"));
        let said = "It broke\nkey sk-secret, mail jane@example.com";
        let shown = Form::default().preview(draft(said, "a@b.c", 2, "person", "main"), true, log, &redact, r"C:\Users\Jane Doe", Vec::new);
        let shown = shown["body"].clone();
        let shots = [[200, 30, 30], [30, 30, 200]].map(|c| encoded(image::RgbImage::from_pixel(8, 8, image::Rgb(c)), image::ImageFormat::Png));
        let window = std::sync::Arc::new(());
        let (number, _) = report(shown.clone(), shots.to_vec(), std::sync::Arc::downgrade(&window)).unwrap();

        let read = |end: &str| -> Value {
            let name = kept(&home, end).into_iter().find(|n| n.contains(&number)).unwrap();
            serde_json::from_str(&std::fs::read_to_string(home.join("reports").join(name)).unwrap()).unwrap()
        };
        let event = read(&format!("{number}.json"));
        assert_eq!(Some(event["distinct_id"].as_str().unwrap().to_owned()), crate::analytics::sent_id(), "the id above the preview");
        let sent = event["properties"].as_object().unwrap();
        for (key, value) in shown.as_object().unwrap().iter().filter(|(k, _)| *k != "v") {
            assert_eq!(sent.get(if key == "message" { "text" } else { key }), Some(value), "{key}");
        }
        assert_eq!(sent["log"], "opened ~\\x.rs\nkey [redacted]");
        let own = |k: &str| k == "text" || shown.get(k).is_some();
        let mut added: Vec<&str> = sent.keys().map(String::as_str).filter(|k| !own(k)).collect();
        added.sort_unstable();
        assert_eq!(added, ["$exception_fingerprint", "$exception_level", "$exception_list", "app_version", "arch", "number", "os"]);
        // These say again what the preview has under `app`.
        for (key, part) in [("app_version", "version"), ("os", "os"), ("arch", "arch")] {
            assert_eq!(sent[key], shown["app"][part], "{key}");
        }
        assert_eq!(sent["$exception_list"][0]["value"], "It broke");
        assert_eq!(sent["number"], number);

        for (i, colour) in [0, 2].into_iter().enumerate() {
            let picture = read(&format!("{number}.p{}.json", i + 1));
            let p = picture["properties"].as_object().unwrap();
            assert_eq!((&p["number"], &p["n"], &p["of"]), (&json!(number), &json!(i + 1), &json!(2)));
            let jpeg = base64::engine::general_purpose::STANDARD.decode(p["image"].as_str().unwrap()).unwrap();
            assert!(image::load_from_memory(&jpeg).unwrap().into_rgb8().get_pixel(4, 4)[colour] > 150, "picture {}", i + 1);
            let mut keys: Vec<&str> = p.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["app_version", "arch", "image", "n", "number", "of", "os"]);
        }
        assert_eq!(kept(&home, ".json").len(), 3);
    }

    #[test]
    fn an_email_that_is_not_one_plain_address_is_refused() {
        let long = |n: usize| format!("{}@b.example", "a".repeat(n - "@b.example".len()));
        for email in ["bad", "@b.c", "a@", "a@b", "a@.c", "a@b.", "a@b@c.d", "a b@c.d", "a@b.c\td@e.f", "Jane <jane@b.c>", &long(255)] {
            let refused = validate(&draft("ok", email, 0, "person", "main"));
            assert_eq!(refused.unwrap_err(), "Enter a plain email address, or leave it blank.", "{email}");
        }
        for email in ["", "   ", " a@b.c ", "jane.doe+h0x@mail.example.co.uk", &long(254)] {
            assert_eq!(validate(&draft("ok", email, 0, "person", "main")), Ok(()), "{email:?}");
        }
    }

    #[test]
    fn addresses_and_linux_or_encoded_home_paths_leave_neither_in_the_text_nor_in_the_log() {
        let lines = [
            ("/home/jane", "at /home/jane/.local/state/h0x-core/core.log:3", "jane"),
            ("/home/jane", "cwd=/home/jane, file:///home/jane/a%20b.txt", "jane"),
            ("/home/jane", "/mnt/c/Users/Jane/app failed", "jane"),
            ("/home/jane", "ssh jane@192.0.2.10 refused", "jane"),
            (r"C:\Users\Jane Doe", "open file:///C:/Users/Jane%20Doe/app/x.rs", "jane"),
            (r"C:\Users\Jane Doe", r"temp C:\Users\JANEDO~1\AppData\Local\Temp\x", "janedo"),
            (r"C:\Users\Jane Doe", r"\\server\share\Jane Doe\x", "jane"),
            ("/home/u1", "mail (jane@example.com), <jane@example.com>; to=jane@example.com", "jane"),
            ("/home/u1", "mailto:jane.doe+tag@mail.example.co.uk?subject=x", "jane"),
            ("/home/u1", "https://jane:secret@example.com/path?token=jane", "jane"),
        ];
        for (home, line, name) in lines {
            let p = Form::default().preview(draft(line, "", 0, "person", "main"), true, || Some(line.to_owned()), &|t| Some(t.into()), home, Vec::new);
            for part in ["message", "log"] {
                let text = p["body"][part].as_str().unwrap();
                assert!(!text.is_empty() && !text.to_lowercase().contains(name) && !text.contains("secret"), "{part} of {line}: {text}");
            }
        }
    }

    #[test]
    fn numbers_drawn_one_after_the_other_differ() {
        let drawn: std::collections::BTreeSet<String> = (0..10).map(|_| number()).collect();
        assert_eq!(drawn.len(), 10);
    }
}
