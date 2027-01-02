//! Usage analytics and failure reports, sent to PostHog (docs/security.md, "What HyperOx sends").
//!
//! Only builds made with `H0X_ADE_POSTHOG_TOKEN` (the release workflow) send anything; every
//! other build is a no-op. Events wait in the app home (`analytics/queue.jsonl` for usage,
//! `reports/*.json` for failures, one file each) and go out every minute and when the app quits.
//! Usage events are kept only while `share_analytics` is on and the current terms are agreed
//! (what is queued is still sent when the switch goes off), and nothing that happened while they
//! were not is made into an event later (`analytics/sharing.json` keeps since when they have been);
//! failure reports always go, as PostHog `$exception` events. Every event is scrubbed of paths and long text first.
//! A bug report the person sends goes the same way (`bug`), cleaned before they see it.

use serde_json::{Value, json};
mod bug;
mod crash;
pub use bug::{bug_report, keep_unsent, reporting, send_bug_reports, sent_id, take_unsent};
pub use crash::{device_details, install_crash_hook, report};

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TOKEN: Option<&str> = option_env!("H0X_ADE_POSTHOG_TOKEN");
const HOST: Option<&str> = option_env!("H0X_ADE_POSTHOG_HOST");
const DEFAULT_HOST: &str = "https://eu.i.posthog.com";
/// The usage queue's size limit: the oldest events are dropped beyond it.
const QUEUE_MAX: u64 = 1_000_000;
/// Events per request.
const BATCH: usize = 100;
const STRING_MAX: usize = 500;
/// Only `$ai_input` (a redacted prompt) may be longer than `STRING_MAX`.
const AI_INPUT_MAX: usize = 2000;
const TICK: Duration = Duration::from_secs(60);

struct Analytics {
    dir: PathBuf,
    token: Option<String>,
    host: String,
    /// The install id: the distinct id while nobody is signed in.
    id: String,
    /// `account:<uid>` while someone is signed in (never the email).
    account: Mutex<Option<String>>,
    share: Mutex<Share>,
}

/// `analytics/sharing.json`: whether usage is shared, since when (Unix ms it last came on), and
/// when the Token Saver was last booked.
#[derive(Default)]
struct Share {
    on: bool,
    since: u64,
    booked: u64,
    /// The file does not say this yet.
    unsaved: bool,
}

impl Share {
    /// A missing or damaged file reads as off, so sharing that is on counts from now.
    fn load(dir: &Path) -> Self {
        let v: Value = std::fs::read_to_string(share_file(dir)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        match (v["on"].as_bool(), v["since"].as_u64()) {
            (Some(on), Some(since)) => Share { on, since, booked: v["booked"].as_u64().unwrap_or(0), unsaved: false },
            _ => Share::default(),
        }
    }
}

fn share_file(dir: &Path) -> PathBuf {
    dir.join("analytics").join("sharing.json")
}

static GLOBAL: OnceLock<Analytics> = OnceLock::new();
/// The `share_analytics` setting; usage is kept only with `CONSENT` too (`on`).
static SHARING: AtomicBool = AtomicBool::new(false);
/// The current terms are agreed (`Person::consent_current`).
static CONSENT: AtomicBool = AtomicBool::new(false);
static STARTED: OnceLock<Instant> = OnceLock::new();
/// Usage has been shared all the time since `start`.
static WHOLE_SESSION: AtomicBool = AtomicBool::new(false);
/// One change of `SHARING` and `CONSENT` at a time, so both are judged together.
static SWITCH: Mutex<()> = Mutex::new(());
/// Serializes the queue file and the reports folder inside this process.
static FILES: Mutex<()> = Mutex::new(());
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Starts the once-a-minute flusher (a no-op in builds without a token). `share` is the
/// `share_analytics` setting and `consent` whether the current terms are agreed; the flusher
/// re-reads both every minute.
pub fn start(share: bool, consent: bool) {
    let _ = STARTED.set(Instant::now());
    let Some(token) = TOKEN.filter(|t| !t.is_empty()) else {
        return;
    };
    let dir = crate::mods::app_dir();
    let id = crate::settings::install_id(&dir);
    let host = HOST
        .filter(|h| !h.is_empty())
        .unwrap_or(DEFAULT_HOST)
        .trim_end_matches('/')
        .to_string();
    if GLOBAL
        .set(Analytics {
            share: Mutex::new(Share::load(&dir)),
            dir,
            token: Some(token.to_string()),
            host,
            id,
            account: Mutex::new(crate::auth::current().map(|a| account_id(&a.uid))),
        })
        .is_err()
    {
        return;
    }
    set_state(share, consent);
    WHOLE_SESSION.store(on(), Ordering::Relaxed);
    let spawned = std::thread::Builder::new()
        .name("analytics".into())
        .spawn(|| {
            loop {
                std::thread::sleep(TICK);
                {
                    // Read under the lock, so a switch made meanwhile is not undone.
                    let _one = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
                    if let Ok(person) = crate::settings::load_person() {
                        apply_state(Some(person.share_analytics), Some(person.consent_current()));
                    }
                }
                flush();
                send_bug_reports();
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("analytics flusher not started: {e}");
    }
}

/// Whether usage events are kept from now on. Failure reports are not governed by this.
pub fn set_sharing(on: bool) {
    switch(Some(on), None);
}

/// The person has agreed (or not) to the current terms; usage is kept only while they have.
pub fn set_consent(on: bool) {
    switch(None, Some(on));
}

/// Both at once: one after the other could look like sharing going off or on when it did not.
fn set_state(share: bool, consent: bool) {
    switch(Some(share), Some(consent));
}

fn switch(share: Option<bool>, consent: Option<bool>) {
    let _one = SWITCH.lock().unwrap_or_else(|e| e.into_inner());
    apply_state(share, consent);
}

/// `SWITCH` is held.
fn apply_state(share: Option<bool>, consent: Option<bool>) {
    if let Some(v) = share {
        SHARING.store(v, Ordering::Relaxed);
    }
    if let Some(v) = consent {
        CONSENT.store(v, Ordering::Relaxed);
    }
    if !on() {
        WHOLE_SESSION.store(false, Ordering::Relaxed);
    }
    if let Some(a) = GLOBAL.get() {
        a.note_sharing(on(), now_ms());
    }
}

fn on() -> bool {
    SHARING.load(Ordering::Relaxed) && CONSENT.load(Ordering::Relaxed)
}

/// Seconds since `start`.
pub fn session_seconds() -> u64 {
    STARTED.get().map_or(0, |t| t.elapsed().as_secs())
}

/// Whether usage events are being kept (the Settings switch and the agreed terms).
pub fn sharing() -> bool {
    on()
}

/// Since when (Unix ms) usage has been shared without a break; `None` while it is not (and in
/// builds that send nothing). Nothing older may go into an event.
pub fn shared_since() -> Option<u64> {
    GLOBAL.get().filter(|_| sharing()).and_then(Analytics::since)
}

/// Whether usage has been shared for all of this run of the app.
pub fn shared_all_session() -> bool {
    WHOLE_SESSION.load(Ordering::Relaxed)
}

/// Notes a Token Saver booking: true when usage was shared all the time since the one before.
pub fn booked_while_sharing() -> bool {
    GLOBAL.get().is_some_and(|a| a.book(now_ms()))
}

/// A usage event, dropped when sharing is off. `props` must hold no free text from a terminal (the redacted typed prompt in `$ai_input` apart).
pub fn event(name: &str, props: Value) {
    if on()
        && let Some(a) = GLOBAL.get()
    {
        a.record(false, name, props);
    }
}

/// `event` for something that happened at `at` (Unix milliseconds), such as a turn read late.
pub fn event_at(name: &str, props: Value, at: u64) {
    if on()
        && let Some(a) = GLOBAL.get()
    {
        a.record_at(false, name, props, Some(at));
    }
}

/// Events belong to this account from now on (`None`: signed out, back to the install id).
/// Signing in also links the install id to the account, but only while sharing is on.
pub fn identify(account: Option<&crate::auth::Account>) {
    if let Some(a) = GLOBAL.get() {
        a.identify(account.map(|x| (x.uid.as_str(), x.provider.as_str())), on());
    }
}

fn account_id(uid: &str) -> String {
    format!("account:{uid}")
}

/// A failure report: kept whatever the sharing setting says. `kind` is a short fixed word.
pub fn failure(kind: &str, props: Value) {
    if let Some(a) = GLOBAL.get() {
        a.record(true, kind, props);
    }
}

/// Sends what is queued now (the app quitting: short timeout, one try).
pub fn flush() {
    if let Some(a) = GLOBAL.get() {
        a.flush(&post);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// `2026-11-13T09:30:00.123Z` for Unix milliseconds.
pub(crate) fn iso8601(ms: u64) -> String {
    let (secs, milli) = (ms / 1000, ms % 1000);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{milli:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Where the first path of this machine starts in `s`, before byte `upto`: a rooted or drive path,
/// whatever stands before it, unless that makes it part of a name, a relative path or a web link.
fn path_at(s: &str, upto: usize) -> Option<usize> {
    let name = |c: char| c.is_alphanumeric() || "_-.~".contains(c);
    let mut link = false;
    s.char_indices().take_while(|(i, _)| *i < upto).find_map(|(i, c)| {
        let before = &s[..i];
        if s[i..].starts_with("://") {
            let scheme = before.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or_default();
            link |= ["http", "https", "ws", "wss", "ftp", "ssh", "git"].iter().any(|web| scheme.eq_ignore_ascii_case(web));
        }
        link &= c.is_alphanumeric() || "-._~:/?#[]@!$&*+%=".contains(c);
        if link || before.ends_with(['/', '\\']) || before.ends_with("[user]") || !rooted(&s[i..]) {
            return None;
        }
        // An option such as `-L` is not part of the path's name.
        let run = before.rsplit(|c: char| !name(c)).next().unwrap_or_default();
        (run.is_empty() || run.starts_with('-')).then_some(i)
    })
}

fn path_like(text: &str) -> bool {
    path_at(text, text.len()).is_some()
}

fn rooted(t: &str) -> bool {
    let b = t.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    // The first folder's name may have spaces: the second separator can come a few words later.
    drive || t.strip_prefix(['/', '\\']).is_some_and(|rest| {
        rest.trim_start_matches(['/', '\\']).starts_with(|c: char| !c.is_whitespace())
            && rest.split(' ').take(5).any(|word| word.contains(['/', '\\']))
    })
}

/// The length of the home folder written at the start of `text` (ASCII case-insensitive on Windows).
fn home_at(text: &[u8], homes: &[String]) -> Option<usize> {
    homes.iter().map(String::len).zip(homes).find_map(|(n, home)| {
        let start = text.get(..n)?;
        let same = if cfg!(windows) { start.eq_ignore_ascii_case(home.as_bytes()) } else { start == home.as_bytes() };
        same.then_some(n)
    })
}

/// `s` with the home folder replaced by `~` where the folder's name surely ends there and the path
/// does not climb out of it; anything else stays a path.
fn replace_home(s: &str, homes: &[String]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut skip = 0;
    for (i, c) in s.char_indices() {
        if i < skip {
            continue;
        }
        let ends = |n: &usize| {
            let rest = &s[i + n..];
            let after = rest.trim_start_matches(|c: char| ".,:;!?\"'`)]}>”’“»」）".contains(c));
            let ended = rest.starts_with(['/', '\\']) || after.is_empty() || (after.len() < rest.len() && after.starts_with(' '));
            let mut depth = 0;
            ended && !rest.split(['/', '\\']).take(64).any(|part| {
                depth += match part.strip_prefix("..") {
                    Some(tail) if !tail.contains(char::is_alphanumeric) => -1,
                    _ if part.is_empty() || part == "." => 0,
                    _ => 1,
                };
                depth < 0
            })
        };
        match home_at(&s.as_bytes()[i..], homes).filter(ends) {
            Some(n) => {
                out.push('~');
                skip = i + n;
            }
            None => out.push(c),
        }
    }
    out
}

/// The word after the closing mark of a quote or bracket that opens the path at byte `at` of `words[0]`.
fn closing(words: &[&str], at: usize) -> Option<usize> {
    let open = words.first()?[..at].chars().next_back()?;
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        '“' => '”',
        '‘' => '’',
        '„' => '“',
        '«' => '»',
        '「' => '」',
        '（' => '）',
        '"' | '\'' | '`' => open,
        _ => return None,
    };
    let mut end = None;
    for (n, word) in words.iter().enumerate().take(16) {
        let word = if n == 0 { &word[at..] } else { word };
        if end.is_some() && path_like(word) {
            break;
        }
        let closes = word.match_indices(close).any(|(i, _)| !word[i + close.len_utf8()..].starts_with(char::is_alphanumeric));
        // A name may hold the mark itself (`(old) notes/x)`): a later name that has it too still belongs.
        if closes && (end.is_none() || word.contains(['/', '\\'])) {
            end = Some(n + 1);
        }
    }
    end
}

/// Where the path that reaches `words[end - 1]` stops, spaces in its names included: it goes on to a
/// later word with a separator or a file name, to the `:` that ends it, and over words that read as names.
fn path_end(words: &[&str], mut end: usize) -> usize {
    let clause = |w: &str| w.ends_with([':', ';']);
    let other = |w: &str| path_like(w) || w.contains("://") || w.starts_with('~');
    let file_name = |w: &str| {
        let w = w.trim_end_matches(|c: char| !c.is_alphanumeric());
        w.rsplit_once('.').is_some_and(|(stem, ext)| stem.ends_with(char::is_alphanumeric) && ext.contains(char::is_alphabetic))
    };
    while end < words.len() && !clause(words[end - 1]) {
        let mut next = None;
        for (j, word) in words.iter().enumerate().skip(end).take(8) {
            if word.starts_with("(os") {
                next = (j > end).then_some(j);
                break;
            }
            if other(word) {
                break;
            }
            if word.contains(['/', '\\']) || file_name(word) || clause(word) {
                next = Some(j + 1);
                break;
            }
        }
        let named = words[end].starts_with(|c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || (!c.is_ascii() && c.is_alphanumeric()));
        match next {
            Some(next) => end = next,
            None if named && !other(words[end]) => end += 1,
            None => break,
        }
    }
    end
}

/// One line of `s` with the traces of this machine removed: the home folder (either separator
/// form) becomes `~`, every other absolute path becomes `[path]`, and the result is cut to `max` characters.
fn scrub_text_max(s: &str, home: &str, max: usize) -> String {
    let words: Vec<&str> = s.split_whitespace().collect();
    let line = words.join(" ");
    let mut homes = Vec::new();
    if !home.is_empty() && home != "/" {
        let home = home.split_whitespace().collect::<Vec<_>>().join(" ");
        homes = vec![home.replace('/', "\\"), home.replace('\\', "/")];
    }
    let mut out: Vec<String> = Vec::new();
    let (mut i, mut at) = (0, 0);
    while i < words.len() {
        let word = words[i];
        // Where a home folder that starts in this word ends.
        let home_end = (0..word.len()).find_map(|p| home_at(&line.as_bytes()[at + p..], &homes).map(|n| at + p + n));
        let mut end = i + 1;
        let start = path_at(&words[i..words.len().min(i + 5)].join(" "), word.len());
        if home_end.is_some() || start.is_some() {
            let mut reached = at + word.len();
            while end < words.len() && home_end.is_some_and(|h| reached < h) {
                reached += 1 + words[end].len();
                end += 1;
            }
            match start.or_else(|| word.find(['/', '\\'])).and_then(|p| closing(&words[i..], p)) {
                Some(n) => end = end.max(i + n),
                None => end = path_end(&words, end),
            }
        }
        let span = words[i..end].join(" ");
        let shown = replace_home(&span, &homes);
        out.push(if path_like(&shown) { "[path]".into() } else { shown });
        at += span.len() + 1;
        i = end;
    }
    out.join(" ").chars().take(max).collect()
}

/// `word`, cut at the `?` when it holds a link.
fn without_query(word: &str) -> &str {
    if word.contains("://") { word.split('?').next().unwrap_or(word) } else { word }
}

/// `s` as one scrubbed line of at most `max` characters, for text shown on this machine.
pub(crate) fn one_line(s: &str, max: usize) -> String {
    // A link's query can carry a signature or token: cut each link at its `?`.
    let s = s.split_whitespace().map(without_query).collect::<Vec<_>>().join(" ");
    scrub_text_max(&s, &crate::mods::home().to_string_lossy(), max)
}

/// Text a person reads before sending it: each line scrubbed as a failure report is, not cut.
pub(crate) fn clean_lines(s: &str, home: &str) -> String {
    s.lines().map(|line| scrub_failure_max(line, home, usize::MAX)).collect::<Vec<_>>().join("\n")
}

/// The text of a failure report: `scrub_text` that also removes e-mail addresses, the private
/// parts of links, and the user's name (the home folder's, 3 characters or more).
fn scrub_failure(s: &str, home: &str) -> String {
    scrub_failure_max(s, home, STRING_MAX)
}

fn scrub_failure_max(s: &str, home: &str, max: usize) -> String {
    let text = scrub_text_max(s, home, usize::MAX);
    let mut line = text.split(' ').map(without_address).collect::<Vec<_>>().join(" ");
    let name = home.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or_default();
    let length = name.chars().count();
    if length >= 3 {
        let part_of_word = |c: char| c.is_alphanumeric() || c == '_';
        let mut out = String::new();
        let mut skip = 0;
        for (i, c) in line.char_indices() {
            if i < skip {
                continue;
            }
            let end = line[i..].char_indices().nth(length).map_or(line.len(), |(n, _)| i + n);
            let found = line[i..end].chars().flat_map(char::to_lowercase).eq(name.chars().flat_map(char::to_lowercase))
                && !line[..i].ends_with(part_of_word)
                && !line[end..].starts_with(part_of_word)
                // Not inside our own marks, so a second scrub changes nothing.
                && !(line[..i].ends_with('[') && line[end..].starts_with(']') && matches!(&line[i..end], "user" | "email" | "path"));
            if found {
                out.push_str("[user]");
                skip = end;
            } else {
                out.push(c);
            }
        }
        line = out;
    }
    line.chars().take(max).collect()
}

/// `word` with its link cut at the `?`; with an `@` in it only the link's `scheme://host`, or `[email]`.
fn without_address(word: &str) -> String {
    if !word.contains('@') {
        return without_query(word).into();
    }
    if let Some((before, after)) = word.split_once("://") {
        let scheme = before.rsplit(|c: char| !(c.is_ascii_alphanumeric() || "+-.".contains(c))).next().unwrap_or_default();
        let authority = after.split(['/', '?', '#']).next().unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let host = host.split(|c: char| !(c.is_alphanumeric() || ".-_:[]%".contains(c))).next().unwrap_or_default();
        return format!("{scheme}://{}", host.trim_end_matches([':', '.']));
    }
    if word.trim_matches('@').contains('@') { "[email]".into() } else { word.into() }
}

fn scrub_text(s: &str, home: &str) -> String {
    scrub_text_max(s, home, STRING_MAX)
}

/// `v` with every string (and object key) passed through `scrub_text`. The value of `$ai_input`
/// (the redacted prompt) may be 2,000 characters; every other string stops at 500.
fn scrub(v: Value, home: &str) -> Value {
    scrub_max(v, home, STRING_MAX)
}

fn scrub_max(v: Value, home: &str, max: usize) -> Value {
    match v {
        Value::String(s) => Value::String(scrub_text_max(&s, home, max)),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| scrub_max(x, home, max)).collect()),
        Value::Object(o) => Value::Object(
            o.into_iter()
                .map(|(k, x)| {
                    let max = if k == "$ai_input" { AI_INPUT_MAX } else { max };
                    (scrub_text(&k, home), scrub_max(x, home, max))
                })
                .collect(),
        ),
        other => other,
    }
}

impl Analytics {
    fn distinct_id(&self) -> String {
        let account = self.account.lock().unwrap_or_else(|e| e.into_inner());
        account.clone().unwrap_or_else(|| self.id.clone())
    }

    /// Switches the distinct id. Signing in (`Some((uid, provider))`) also links the install id
    /// to the account with PostHog's `$identify` (only when `share` is on); only the provider is
    /// sent as a person property. The distinct id switches either way.
    fn identify(&self, who: Option<(&str, &str)>, share: bool) {
        *self.account.lock().unwrap_or_else(|e| e.into_inner()) = who.map(|(uid, _)| account_id(uid));
        if let (true, Some((_, provider))) = (share, who) {
            self.record(false, "$identify", json!({ "$anon_distinct_id": self.id, "$set": { "provider": provider } }));
        }
    }

    /// Notes whether usage is shared at `now`; a change is written at once.
    fn note_sharing(&self, on: bool, now: u64) {
        let mut s = self.share.lock().unwrap_or_else(|e| e.into_inner());
        if s.on != on {
            s.on = on;
            if on {
                s.since = now;
            }
            s.unsaved = true;
        }
        self.save_share(&mut s);
    }

    fn since(&self) -> Option<u64> {
        let s = self.share.lock().unwrap_or_else(|e| e.into_inner());
        s.on.then_some(s.since)
    }

    fn book(&self, now: u64) -> bool {
        let mut s = self.share.lock().unwrap_or_else(|e| e.into_inner());
        let clean = s.on && s.booked >= s.since;
        s.booked = now;
        s.unsaved = true;
        self.save_share(&mut s);
        clean
    }

    /// Writes what the file does not say yet; a failed write is tried again by the next flush.
    fn save_share(&self, s: &mut Share) {
        if !s.unsaved || self.token.is_none() {
            return;
        }
        let file = share_file(&self.dir);
        let body = json!({ "on": s.on, "since": s.since, "booked": s.booked }).to_string();
        match std::fs::create_dir_all(self.dir.join("analytics")).and_then(|()| crate::persist::write_atomic(&file, body)) {
            Ok(()) => s.unsaved = false,
            Err(e) => {
                // An old "on" must not outlive the app: without the file, or with an empty one
                // (a read-only folder keeps it), a start counts from then.
                if std::fs::remove_file(&file).is_err() {
                    let _ = std::fs::write(&file, "");
                }
                tracing::warn!("analytics sharing state not kept: {e}");
            }
        }
    }

    fn queue(&self) -> PathBuf {
        self.dir.join("analytics").join("queue.jsonl")
    }

    fn reports(&self) -> PathBuf {
        self.dir.join("reports")
    }

    /// Queues one scrubbed event. Nothing is written without a token.
    fn record(&self, failure: bool, name: &str, props: Value) {
        self.record_at(failure, name, props, None);
    }

    /// `record` for something that happened at `at` (Unix ms) rather than now.
    fn record_at(&self, failure: bool, name: &str, props: Value, at: Option<u64>) {
        if self.token.is_none() {
            return;
        }
        let home = crate::mods::home().to_string_lossy().into_owned();
        let mut props = match scrub(props, &home) {
            Value::Object(o) => o,
            _ => Default::default(),
        };
        props.insert("app_version".into(), env!("CARGO_PKG_VERSION").into());
        props.insert("os".into(), std::env::consts::OS.into());
        props.insert("arch".into(), std::env::consts::ARCH.into());
        let ms = now_ms();
        let name = if failure {
            format!("failure_{name}")
        } else {
            name.to_string()
        };
        let event = json!({ "event": name, "distinct_id": self.distinct_id(), "timestamp": iso8601(at.unwrap_or(ms)), "properties": props });
        let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        let wrote = if failure {
            let file = self.reports().join(format!(
                "{ms}-{}-{}.json",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(self.reports()).and_then(|()| crate::persist::write_atomic(&file, event.to_string()))
        } else {
            self.append(&event.to_string())
        };
        if let Err(e) = wrote {
            tracing::warn!("analytics event not kept: {e}");
        }
    }

    /// Adds a line to the usage queue; past 1 MB the oldest lines go.
    fn append(&self, line: &str) -> std::io::Result<()> {
        let file = self.queue();
        if let Some(parent) = file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)?;
        writeln!(f, "{line}")?;
        drop(f);
        if std::fs::metadata(&file)?.len() > QUEUE_MAX {
            let text = std::fs::read_to_string(&file)?;
            let mut size = text.len() as u64;
            let kept: Vec<&str> = text
                .lines()
                .skip_while(|l| {
                    let over = size > QUEUE_MAX;
                    size -= (l.len() + 1) as u64;
                    over
                })
                .collect();
            std::fs::write(
                &file,
                kept.iter().map(|l| format!("{l}\n")).collect::<String>(),
            )?;
        }
        Ok(())
    }

    /// Sends every queued event through `send(url, body)`: failure reports first, then usage.
    /// What was sent (or refused by the server) is deleted; on any other error the rest stays
    /// for the next time.
    fn flush(&self, send: &dyn Fn(&str, &str) -> Result<(), String>) {
        let Some(token) = &self.token else { return };
        self.save_share(&mut self.share.lock().unwrap_or_else(|e| e.into_inner()));
        let url = format!("{}/batch/", self.host);
        let body = |events: &[Value]| json!({ "api_key": token, "batch": events }).to_string();

        let guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
        let mut files: Vec<PathBuf> = std::fs::read_dir(self.reports())
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == "json"))
                    // Bug reports are sent on their own: they are large and never hold up a quit.
                    .filter(|p| !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("bug-")))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        let queued = std::fs::read_to_string(self.queue()).unwrap_or_default();
        let lines: Vec<&str> = queued.lines().filter(|l| !l.is_empty()).collect();
        drop(guard);

        for chunk in files.chunks(BATCH) {
            // A file that is not an event (damaged by a crash) is deleted, not retried for ever.
            let events: Vec<Value> = chunk
                .iter()
                .filter_map(|p| std::fs::read_to_string(p).ok())
                .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
                .filter(Value::is_object)
                .map(crash::exception)
                .collect();
            if !events.is_empty() && !deliver(send, &url, &body(&events)) {
                return;
            }
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            for p in chunk {
                let _ = std::fs::remove_file(p);
            }
        }
        let mut sent = 0;
        for chunk in lines.chunks(BATCH) {
            let events: Vec<Value> = chunk
                .iter()
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect();
            if !events.is_empty() && !deliver(send, &url, &body(&events)) {
                break;
            }
            sent += chunk.len();
        }
        if sent > 0 {
            // Events added while sending are after the sent lines; the cap may have dropped some of those.
            let _guard = FILES.lock().unwrap_or_else(|e| e.into_inner());
            let now = std::fs::read_to_string(self.queue()).unwrap_or_default();
            let rest: String = now
                .lines()
                .filter(|l| !l.is_empty())
                .skip(sent)
                .map(|l| format!("{l}\n"))
                .collect();
            let _ = std::fs::write(self.queue(), rest);
        }
    }
}

/// The start of the error `post` returns when the server answered with an HTTP 4xx.
const REFUSED: &str = "refused: ";

/// Sends one batch. True when it is done with: sent, or refused by the server (dropped, since
/// sending it again would be refused again). False when it should be tried again later.
fn deliver(send: &dyn Fn(&str, &str) -> Result<(), String>, url: &str, body: &str) -> bool {
    match send(url, body) {
        Ok(()) => true,
        Err(e) if e.starts_with(REFUSED) => {
            tracing::warn!("analytics batch dropped: {e}");
            true
        }
        Err(_) => false,
    }
}

/// POSTs `body` to `url` with curl: https only, no shell, a short timeout, the body on stdin.
fn post(url: &str, body: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err(format!("not https: {url}"));
    }
    let mut curl = crate::spawn::command(crate::update::system("curl"));
    curl.args([
        "-sS",
        "-o",
        if cfg!(windows) { "NUL" } else { "/dev/null" },
        "-w",
        "%{http_code}",
        "--max-time",
        // Pictures need longer: 50 KB a second at the least.
        &(5 + body.len() / 50_000).to_string(),
        "-H",
        "Content-Type: application/json",
        "--data-binary",
        "@-",
    ])
    .args(crate::update::CURL_HTTPS)
    .arg(url);
    let mut child = curl
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("curl: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(body.as_bytes())
            .map_err(|e| format!("curl: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let code = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match code.chars().next() {
        Some('2') => Ok(()),
        // 408 and 429 mean "later", not "never": those are tried again.
        Some('4') if code != "408" && code != "429" => Err(format!("{REFUSED}HTTP {code}")),
        _ => Err(format!("HTTP {code}")),
    }
}

/// The analytics of one app home, for tests of the whole path in other modules (`events`).
#[cfg(test)]
pub(crate) struct TestApp(Analytics);

#[cfg(test)]
impl TestApp {
    /// What `start` makes of the files in `dir`, with a token and `account` signed in.
    pub(crate) fn open(dir: &Path, account: Option<String>) -> Self {
        TestApp(Analytics {
            dir: dir.to_path_buf(),
            token: Some("t".into()),
            host: "https://example.test".into(),
            id: "ab".repeat(16),
            account: Mutex::new(account),
            share: Mutex::new(Share::load(dir)),
        })
    }

    /// Makes this process's app one that sends to `host`: only in a test process of its own.
    pub(crate) fn start(dir: &Path, host: &str) {
        let TestApp(mut app) = Self::open(dir, None);
        app.host = host.into();
        assert!(GLOBAL.set(app).is_ok(), "already started");
    }

    pub(crate) fn account(&self) -> Option<String> {
        self.0.account.lock().unwrap().clone()
    }

    pub(crate) fn note_sharing(&self, on: bool, now: u64) {
        self.0.note_sharing(on, now);
    }

    pub(crate) fn since(&self) -> Option<u64> {
        self.0.since()
    }

    /// `identify` as the module does it: linked only while sharing is on.
    pub(crate) fn identify(&self, who: Option<(&str, &str)>) {
        self.0.identify(who, self.since().is_some());
    }

    /// `event_at` as the module does it: dropped while sharing is off.
    pub(crate) fn event_at(&self, name: &str, props: Value, at: u64) {
        if self.since().is_some() {
            self.0.record_at(false, name, props, Some(at));
        }
    }

    /// The bytes of the queue file and of what a flush then sends (which empties the queue).
    pub(crate) fn out(&self) -> (String, String) {
        let kept = std::fs::read_to_string(self.0.queue()).unwrap_or_default();
        let body = std::cell::RefCell::new(String::new());
        self.0.flush(&|_, b| {
            body.borrow_mut().push_str(b);
            Ok(())
        });
        (kept, body.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn home_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-analytics-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make(dir: &Path, token: Option<&str>) -> Analytics {
        Analytics {
            dir: dir.to_path_buf(),
            token: token.map(Into::into),
            host: "https://example.test".into(),
            id: "ab".repeat(16),
            account: Mutex::new(None),
            share: Mutex::new(Share::load(dir)),
        }
    }

    fn sent_batches(a: &Analytics, ok: bool) -> Vec<Value> {
        let seen = RefCell::new(Vec::new());
        a.flush(&|url, body| {
            seen.borrow_mut()
                .push(json!({ "url": url, "body": serde_json::from_str::<Value>(body).unwrap() }));
            if ok { Ok(()) } else { Err("offline".into()) }
        });
        seen.into_inner()
    }

    #[test]
    fn no_token_writes_and_sends_nothing() {
        let dir = home_dir("notoken");
        let a = make(&dir, None);
        a.record(false, "x", json!({}));
        a.record(true, "y", json!({}));
        assert!(!dir.join("analytics").exists() && !dir.join("reports").exists());
        assert!(sent_batches(&a, true).is_empty());
    }

    #[test]
    fn signing_in_switches_the_distinct_id_and_sends_identify_without_an_email() {
        let dir = home_dir("identify");
        let a = make(&dir, Some("phc_test"));
        let install = "ab".repeat(16);
        a.record(false, "before", json!({}));
        a.identify(Some(("u_123", "github")), true);
        a.record(false, "after", json!({}));
        a.identify(None, true);
        a.record(false, "signed_out", json!({}));
        let sent = sent_batches(&a, true);
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        let ids: Vec<(&str, &str)> = batch.iter().map(|e| (e["event"].as_str().unwrap(), e["distinct_id"].as_str().unwrap())).collect();
        assert_eq!(
            ids,
            [("before", install.as_str()), ("$identify", "account:u_123"), ("after", "account:u_123"), ("signed_out", install.as_str())]
        );
        let identify = &batch[1]["properties"];
        assert_eq!(identify["$anon_distinct_id"], install, "the id is a hex string, not a path");
        assert_eq!(identify["$set"], json!({ "provider": "github" }));
        assert!(!sent[0]["body"].to_string().contains('@'));
    }

    #[test]
    fn identify_with_sharing_off_switches_the_ids_but_queues_no_identify() {
        let dir = home_dir("identify-off");
        let a = make(&dir, Some("phc_test"));
        a.identify(Some(("u_123", "github")), false);
        assert_eq!(a.distinct_id(), "account:u_123");
        a.record(false, "after", json!({}));
        let sent = sent_batches(&a, true);
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        let names: Vec<&str> = batch.iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(names, ["after"]);
        a.identify(None, false);
        assert_eq!(a.distinct_id(), "ab".repeat(16));
    }

    #[test]
    fn signing_out_sends_no_identify() {
        let dir = home_dir("identify-out");
        let a = make(&dir, Some("phc_test"));
        a.identify(None, true);
        assert!(sent_batches(&a, true).is_empty());
    }

    #[test]
    fn signing_out_with_sharing_off_queues_nothing_and_keeps_the_install_id() {
        let dir = home_dir("identify-none-off");
        let a = make(&dir, Some("phc_test"));
        a.identify(None, false);
        a.identify(None, false);
        assert_eq!(a.distinct_id(), "ab".repeat(16));
        assert!(sent_batches(&a, true).is_empty());
    }

    #[test]
    fn a_sign_in_while_sharing_was_off_is_not_linked_later_but_the_next_one_with_sharing_on_is() {
        let dir = home_dir("identify-off-then-on");
        let a = make(&dir, Some("phc_test"));
        a.identify(Some(("u_1", "google.com")), false);
        a.identify(None, false);
        a.identify(Some(("u_2", "github.com")), true);
        assert_eq!(a.distinct_id(), "account:u_2");
        let sent = sent_batches(&a, true);
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        let ids: Vec<(&str, &str)> = batch.iter().map(|e| (e["event"].as_str().unwrap(), e["distinct_id"].as_str().unwrap())).collect();
        assert_eq!(ids, [("$identify", "account:u_2")]);
        assert!(!sent[0]["body"].to_string().contains("u_1"), "the account signed in with sharing off is never linked");
    }

    #[test]
    fn batch_body_has_key_events_and_the_install_id() {
        let dir = home_dir("shape");
        let a = make(&dir, Some("phc_test"));
        a.record(false, "app_started", json!({ "n": 1 }));
        let sent = sent_batches(&a, true);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["url"], "https://example.test/batch/");
        let body = &sent[0]["body"];
        assert_eq!(body["api_key"], "phc_test");
        let e = &body["batch"][0];
        assert_eq!(
            (&e["event"], &e["distinct_id"]),
            (&json!("app_started"), &json!("ab".repeat(16)))
        );
        assert_eq!(e["properties"]["n"], 1);
        assert_eq!(e["properties"]["app_version"], env!("CARGO_PKG_VERSION"));
        assert!(e["properties"]["os"].is_string() && e["properties"]["arch"].is_string());
        assert!(e["timestamp"].as_str().unwrap().ends_with('Z'));
        // Sent: gone. A second flush has nothing.
        assert!(sent_batches(&a, true).is_empty());
    }

    #[test]
    fn a_failed_send_keeps_everything_for_the_next_try() {
        let dir = home_dir("retry");
        let a = make(&dir, Some("t"));
        a.record(false, "one", json!({}));
        a.record(true, "bad", json!({}));
        assert_eq!(sent_batches(&a, false).len(), 1);
        let sent = sent_batches(&a, true);
        let names: Vec<_> = sent.iter().flat_map(event_names).collect();
        assert_eq!(names, ["bad", "one"]);
        assert!(sent_batches(&a, true).is_empty());
    }

    #[test]
    fn failure_reports_survive_a_restart() {
        let dir = home_dir("restart");
        make(&dir, Some("t")).record(true, "crash", json!({ "where": "pty" }));
        assert_eq!(std::fs::read_dir(dir.join("reports")).unwrap().count(), 1);
        let sent = sent_batches(&make(&dir, Some("t")), true);
        assert_eq!(event_names(&sent[0]), ["crash"]);
        assert_eq!(std::fs::read_dir(dir.join("reports")).unwrap().count(), 0);
    }

    #[test]
    fn a_damaged_report_is_deleted_not_retried() {
        let dir = home_dir("damaged");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        std::fs::write(a.reports().join("1.json"), "{ not json").unwrap();
        assert!(sent_batches(&a, true).is_empty());
        assert!(!a.reports().join("1.json").exists());
    }

    #[test]
    fn the_usage_queue_is_capped_dropping_the_oldest() {
        let dir = home_dir("cap");
        let a = make(&dir, Some("t"));
        let line = format!("{{\"n\":\"{}\"}}", "x".repeat(990));
        for i in 0..1100 {
            a.append(&line.replace('n', &format!("n{i}"))).unwrap();
        }
        let text = std::fs::read_to_string(a.queue()).unwrap();
        assert!(text.len() as u64 <= QUEUE_MAX, "{}", text.len());
        assert!(text.lines().last().unwrap().contains("\"n1099\""));
        assert!(!text.contains("\"n0\""));
        assert!(text.lines().count() > 900);
    }

    #[test]
    fn scrub_redacts_paths_and_caps_strings() {
        let home = "C:\\Users\\someone";
        let v = scrub(
            json!({
                "a": "C:\\Users\\someone\\repo",
                "b": "opened /home/x/project now",
                "c": "D:/work/x",
                "d": "\\\\server\\share",
                "e": "fine and/or ok https://github.com/x",
                "f": "y".repeat(900),
                "g": ["/usr/bin/ls", 3, true, null],
                "h": { "i": "c:/users/someone/x" },
            }),
            home,
        );
        // The home folder becomes `~`; other path words become `[path]`; the rest stays.
        assert_eq!(
            (&v["a"], &v["b"], &v["c"], &v["d"]),
            (
                &json!("~\\repo"),
                &json!("opened [path] now"),
                &json!("[path]"),
                &json!("[path]")
            )
        );
        assert_eq!(v["e"], "fine and/or ok https://github.com/x");
        assert_eq!(v["f"].as_str().unwrap().chars().count(), 500);
        assert_eq!(v["g"], json!(["[path]", 3, true, null]));
        // The home is matched without regard to case on Windows only.
        assert_eq!(v["h"]["i"], if cfg!(windows) { "~/x" } else { "[path]" });
        assert_eq!(scrub(json!("/tmp"), ""), json!("/tmp"));
        // Object keys are scrubbed too; a lone "/" home is not replaced.
        assert_eq!(
            scrub(json!({ "/a/b/c": 1 }), "/"),
            json!({ "[path]": 1 })
        );
        assert_eq!(scrub(json!("go /x/y"), "/"), json!("go [path]"));
    }

    #[test]
    fn recorded_events_are_scrubbed_and_non_object_props_become_empty() {
        let dir = home_dir("scrubbed");
        let a = make(&dir, Some("t"));
        a.record(false, "e", json!({ "cwd": "/home/someone/code/x" }));
        a.record(false, "f", json!("loose"));
        let sent = sent_batches(&a, true);
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        assert_eq!(batch[0]["properties"]["cwd"], "[path]");
        assert!(
            batch[1]["properties"].get("loose").is_none()
                && batch[1]["properties"]["os"].is_string()
        );
    }

    #[test]
    fn off_switch_drops_usage_events_but_keeps_failures() {
        // The module-level gate: nothing is recorded while sharing is off or before start.
        let _gate = Gate::hold();
        set_sharing(false);
        event("x", json!({}));
        failure("y", json!({}));
        assert!(GLOBAL.get().is_none() || !SHARING.load(Ordering::Relaxed));
        // What is already queued is still sent after the switch goes off.
        let dir = home_dir("off");
        let a = make(&dir, Some("t"));
        a.record(false, "queued_before", json!({}));
        set_sharing(false);
        let sent = sent_batches(&a, true);
        assert_eq!(sent[0]["body"]["batch"][0]["event"], "queued_before");
    }

    /// `SHARING`, `CONSENT` and `GLOBAL` are process-wide: tests that touch them hold this, and
    /// both switches go back off when it is let go (also after a failed assertion).
    static GATE: Mutex<()> = Mutex::new(());

    struct Gate(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

    impl Gate {
        fn hold() -> Gate {
            Gate(GATE.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl Drop for Gate {
        fn drop(&mut self) {
            set_sharing(false);
            set_consent(false);
        }
    }

    /// The module-level instance for gate tests: a token and a temp home, never sent anywhere
    /// (only `flush()` sends, and these tests read the files instead).
    fn global() -> &'static Analytics {
        GLOBAL.get_or_init(|| make(&home_dir("module-gate"), Some("t")))
    }

    fn queued(a: &Analytics) -> Vec<Value> {
        std::fs::read_to_string(a.queue())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn queued_names(a: &Analytics) -> Vec<String> {
        queued(a).iter().filter_map(|e| e["event"].as_str().map(String::from)).collect()
    }

    fn report_names(a: &Analytics) -> Vec<String> {
        std::fs::read_dir(a.reports())
            .map(|d| {
                d.filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
                    .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
                    .filter_map(|e| e["event"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn sharing_is_on_only_with_the_switch_and_the_current_terms_both_agreed() {
        let _gate = Gate::hold();
        // Every combination, in an order that flips each switch back and forth.
        for (share, consent) in [(false, false), (true, false), (false, true), (true, true), (true, false), (true, true), (false, true), (false, false), (true, true)] {
            set_sharing(share);
            set_consent(consent);
            assert_eq!(sharing(), share && consent, "share {share}, consent {consent}");
        }
        // The order the two are set in does not matter.
        set_sharing(false);
        set_consent(false);
        set_consent(true);
        assert!(!sharing(), "consent alone is not enough");
        set_sharing(true);
        assert!(sharing());
    }

    #[test]
    fn revoked_consent_shuts_the_gate_and_the_settings_switch_cannot_reopen_it() {
        let _gate = Gate::hold();
        set_sharing(true);
        set_consent(true);
        assert!(sharing());
        set_consent(false);
        assert!(!sharing(), "consent revoked");
        // Settings turning the switch on again (`set_sharing`) does not bypass consent.
        set_sharing(true);
        set_sharing(true);
        assert!(!sharing());
        set_sharing(false);
        set_sharing(true);
        assert!(!sharing());
        set_consent(true);
        assert!(sharing(), "agreeing again reopens it");
    }

    #[test]
    fn module_events_are_kept_only_with_sharing_and_consent_but_failures_always() {
        let _gate = Gate::hold();
        let a = global();
        let combos = [(false, false), (true, false), (false, true), (true, true)];
        for (share, consent) in combos {
            set_sharing(share);
            set_consent(consent);
            event(&format!("gate_event_{share}_{consent}"), json!({}));
            event_at(&format!("gate_event_at_{share}_{consent}"), json!({}), 1_700_000_000_000);
            failure(&format!("gate_failure_{share}_{consent}"), json!({}));
        }
        // Consent revoked after it was given: nothing more is kept.
        set_sharing(true);
        set_consent(true);
        set_consent(false);
        event("gate_event_revoked", json!({}));
        event_at("gate_event_at_revoked", json!({}), 1_700_000_000_000);
        failure("gate_failure_revoked", json!({}));
        let names = queued_names(a);
        let ours: Vec<&str> = names.iter().map(String::as_str).filter(|n| n.starts_with("gate_event")).collect();
        assert_eq!(ours, ["gate_event_true_true", "gate_event_at_true_true"], "usage kept only with both on");
        let reports = report_names(a);
        for name in ["false_false", "true_false", "false_true", "true_true", "revoked"] {
            let want = format!("failure_gate_failure_{name}");
            assert!(reports.contains(&want), "failure reports go whatever the gate says: {want} in {reports:?}");
        }
    }

    #[test]
    fn identify_with_consent_missing_queues_no_identify_even_with_the_switch_on() {
        let _gate = Gate::hold();
        let a = global();
        let account = |uid: &str| crate::auth::Account {
            uid: uid.into(),
            provider: "gate-probe".into(),
            name: None,
            email: None,
            picture: None,
        };
        let linked = |a: &Analytics| -> Vec<String> {
            queued(a)
                .iter()
                .filter(|e| e["event"] == "$identify" && e["properties"]["$set"]["provider"] == "gate-probe")
                .filter_map(|e| e["distinct_id"].as_str().map(String::from))
                .collect()
        };
        set_sharing(true);
        set_consent(false);
        identify(Some(&account("gate_no_consent")));
        set_sharing(false);
        set_consent(true);
        identify(Some(&account("gate_switch_off")));
        set_sharing(true);
        set_consent(true);
        set_consent(false);
        identify(Some(&account("gate_revoked")));
        assert!(linked(a).is_empty(), "no account is linked without both: {:?}", linked(a));
        set_consent(true);
        identify(Some(&account("gate_agreed")));
        assert_eq!(linked(a), ["account:gate_agreed"]);
        set_consent(false);
        identify(None);
    }

    #[test]
    fn a_build_without_a_token_starts_nothing_and_leaves_the_gate_shut() {
        if TOKEN.is_some_and(|t| !t.is_empty()) {
            // A token build would start the real flusher against the real home: not here.
            return;
        }
        let _gate = Gate::hold();
        set_sharing(false);
        set_consent(false);
        start(true, true);
        assert!(!SHARING.load(Ordering::Relaxed) && !CONSENT.load(Ordering::Relaxed), "start returns before touching the switches");
        assert!(!sharing());
        start(false, false);
        assert!(!sharing());
    }

    #[test]
    fn start_and_the_minute_reread_both_pass_the_terms_through() {
        // `start` and the flusher need a token and the real home, so their wiring is read here.
        let source = include_str!("analytics.rs").split("#[cfg(test)]").next().unwrap();
        let reread = source.split("std::thread::sleep(TICK);").nth(1).unwrap();
        let reread = &reread[..reread.find("flush();").unwrap()];
        assert!(reread.contains("apply_state(Some(person.share_analytics), Some(person.consent_current()));"), "{reread}");
        let begin = &source[source.find("pub fn start(share: bool, consent: bool)").unwrap()..];
        let begin = &begin[..begin.find(".spawn(").unwrap()];
        assert!(begin.contains("set_state(share, consent);"), "{begin}");
        let main = include_str!("main.rs");
        assert!(main.contains("person.as_ref().is_ok_and(|p| p.consent_current())"), "a missing or unreadable person file means no consent");
        // `sharing()` and every usage path read the combined gate, never the bare switch.
        assert_eq!(source.matches("SHARING.load(").count(), 1, "only `on()` reads the switch");
    }

    #[test]
    fn timestamps_are_iso8601() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601(1_709_164_800_123), "2024-02-29T00:00:00.123Z");
        assert_eq!(iso8601(1_794_563_400_000), "2026-11-13T09:50:00.000Z");
    }

    #[test]
    fn an_event_keeps_the_time_it_happened_through_the_queue_and_the_batch() {
        let dir = home_dir("event-at");
        let a = make(&dir, Some("phc_test"));
        a.record_at(false, "late", json!({}), Some(1_709_164_800_123));
        let sent = sent_batches(&a, true);
        assert_eq!(sent[0]["body"]["batch"][0]["timestamp"], "2024-02-29T00:00:00.123Z");
    }

    #[test]
    fn post_refuses_plain_http() {
        assert!(post("http://example.test/batch/", "{}").is_err());
    }

    /// The name of each event; for a sent failure report (`$exception`), its type.
    fn event_names(batch: &Value) -> Vec<String> {
        batch["body"]["batch"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| match e["event"].as_str().unwrap() {
                "$exception" => e["properties"]["$exception_list"][0]["type"].as_str().unwrap().to_string(),
                name => name.to_string(),
            })
            .collect()
    }

    #[test]
    fn reports_go_first_and_everything_goes_in_batches_of_100() {
        let dir = home_dir("batches");
        let a = make(&dir, Some("t"));
        for i in 0..150 {
            a.record(true, &format!("r{i}"), json!({}));
            a.record(false, &format!("u{i}"), json!({}));
        }
        let sent = sent_batches(&a, true);
        let names: Vec<Vec<String>> = sent.iter().map(event_names).collect();
        assert_eq!(
            names.iter().map(Vec::len).collect::<Vec<_>>(),
            [100, 50, 100, 50]
        );
        assert!(
            names[..2]
                .iter()
                .flatten()
                .all(|n| n.starts_with('r'))
        );
        assert!(names[2..].iter().flatten().all(|n| n.starts_with('u')));
        assert_eq!(
            (names[2][0].as_str(), names[3][49].as_str()),
            ("u0", "u149")
        );
        assert_eq!(std::fs::read_dir(a.reports()).unwrap().count(), 0);
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "");
    }

    #[test]
    fn a_send_failing_midway_keeps_only_the_unsent_usage_events() {
        let dir = home_dir("midway");
        let a = make(&dir, Some("t"));
        for i in 0..150 {
            a.record(false, &format!("u{i}"), json!({}));
        }
        let calls = std::cell::Cell::new(0);
        a.flush(&|_, _| {
            calls.set(calls.get() + 1);
            if calls.get() == 2 {
                Err("offline".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(calls.get(), 2);
        let left = std::fs::read_to_string(a.queue()).unwrap();
        assert_eq!(left.lines().count(), 50);
        assert!(left.lines().next().unwrap().contains("\"u100\""));
        let sent = sent_batches(&a, true);
        assert_eq!(sent.len(), 1);
        assert_eq!(event_names(&sent[0]).last().unwrap(), "u149");
    }

    #[test]
    fn an_empty_or_unparsable_queue_sends_nothing_and_its_junk_is_cleared() {
        let dir = home_dir("junk");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.queue().parent().unwrap()).unwrap();
        // A 0-byte queue file.
        std::fs::write(a.queue(), "").unwrap();
        assert!(sent_batches(&a, true).is_empty());
        // Only lines that are not JSON: nothing is sent and they do not stay.
        std::fs::write(a.queue(), "not json\n\n{\"event\":\n").unwrap();
        assert!(sent_batches(&a, true).is_empty());
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "");
        // A line that is not JSON between two events: the events go, the junk goes with them.
        a.record(false, "first", json!({}));
        a.append("garbage {").unwrap();
        a.record(false, "second", json!({}));
        let sent = sent_batches(&a, true);
        assert_eq!(sent.len(), 1);
        assert_eq!(event_names(&sent[0]), ["first", "second"]);
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "");
    }

    #[test]
    fn the_cap_keeps_a_queue_of_exactly_1_mb_and_never_keeps_an_oversized_event() {
        let dir = home_dir("capedge");
        let a = make(&dir, Some("t"));
        // One line plus its newline is exactly the limit: kept.
        a.append(&"x".repeat(QUEUE_MAX as usize - 1)).unwrap();
        assert_eq!(std::fs::metadata(a.queue()).unwrap().len(), QUEUE_MAX);
        // One byte over: the oldest line goes.
        a.append("y").unwrap();
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "y\n");
        // A single event larger than the limit cannot be kept at all.
        a.append(&"z".repeat(QUEUE_MAX as usize)).unwrap();
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "");
    }

    #[test]
    fn concurrent_failure_reports_land_in_distinct_files() {
        let dir = home_dir("concurrent");
        let a = make(&dir, Some("t"));
        std::thread::scope(|s| {
            for t in 0..8 {
                let a = &a;
                s.spawn(move || {
                    for i in 0..5 {
                        a.record(true, &format!("t{t}_{i}"), json!({}));
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(a.reports()).unwrap().count(), 40);
        let names: std::collections::HashSet<String> = sent_batches(&a, true)
            .iter()
            .flat_map(event_names)
            .collect();
        assert_eq!(names.len(), 40);
    }

    #[test]
    fn scrub_handles_windows_homes_with_spaces_and_non_ascii() {
        let home = "C:\\Users\\Jörg Müller";
        let v = scrub(
            json!({
                "a": "saved in C:\\Users\\Jörg Müller\\notes",
                "b": "C:/Users/Jörg Müller/x",
                "c": "C:\\Program Files\\HyperOx\\h0x-ade.exe",
                "d": "/é/ü",
                "e": "é".repeat(500),
                "f": "é".repeat(501),
            }),
            home,
        );
        assert_eq!(v["a"], "saved in ~\\notes");
        assert_eq!(v["b"], "~/x");
        // A space does not end a path: all of it goes.
        assert_eq!(v["c"], "[path]");
        assert_eq!(v["d"], "[path]");
        assert!(!v.to_string().contains("Müller"));
        assert_eq!(v["e"], "é".repeat(500));
        assert_eq!(v["f"], "é".repeat(500));
    }

    #[test]
    fn scrub_with_an_empty_home_redacts_only_absolute_paths() {
        for kept in ["", "plain text", "/", "/tmp", "C:", "a/b/c", "x:y"] {
            assert_eq!(scrub(json!(kept), ""), json!(kept), "{kept}");
        }
        for path in ["C:\\", "c:/", "/a/b", "\\\\?\\C:\\x", "f(/a/b)"] {
            assert_eq!(scrub(json!(path), ""), json!("[path]"), "{path}");
        }
        assert_eq!(scrub(json!(null), ""), json!(null));
        assert_eq!(scrub(json!({}), ""), json!({}));
        assert_eq!(scrub(json!([]), ""), json!([]));
    }

    #[test]
    fn iso8601_handles_leap_days_and_century_boundaries() {
        assert_eq!(iso8601(946_684_799_000), "1999-12-31T23:59:59.000Z");
        assert_eq!(iso8601(951_868_799_999), "2000-02-29T23:59:59.999Z");
        assert_eq!(iso8601(4_107_542_399_999), "2100-02-28T23:59:59.999Z");
        assert_eq!(iso8601(4_107_542_400_000), "2100-03-01T00:00:00.000Z");
        assert!(iso8601(u64::MAX).ends_with('Z'));
    }

    #[test]
    fn a_batch_the_server_refuses_is_dropped_but_other_errors_are_retried() {
        let dir = home_dir("refused");
        let a = make(&dir, Some("t"));
        a.record(false, "one", json!({}));
        a.flush(&|_, _| Err(format!("{REFUSED}HTTP 400")));
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap(), "");
        a.record(false, "two", json!({}));
        a.flush(&|_, _| Err("HTTP 503".into()));
        assert_eq!(std::fs::read_to_string(a.queue()).unwrap().lines().count(), 1);
    }

    /// `props` without what the `$exception` form adds: what the report itself held.
    fn own_props(props: &Value) -> Value {
        let mut own = props.clone();
        own.as_object_mut().unwrap().retain(|k, _| !k.starts_with("$exception"));
        own
    }

    #[test]
    fn a_crash_left_by_the_previous_version_goes_out_once_as_an_exception_after_a_failed_try() {
        let dir = home_dir("oldcrash");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        // As version 0.1 wrote it.
        let props = json!({
            "message": "called `Option::unwrap()` on a `None` value", "location": "update.rs:726",
            "backtrace": ["h0x_ade::update::swap", "h0x_ade::main"], "thread": "main", "uptime_seconds": 3,
            "device": { "os": "windows", "cpu_cores": 8 }, "app_version": "0.1.0", "os": "windows", "arch": "x86_64"
        });
        let old = json!({ "event": "failure_crash", "distinct_id": "d1", "timestamp": "2026-01-02T03:04:05.000Z", "properties": props });
        let file = a.reports().join("1-2-crash.json");
        std::fs::write(&file, old.to_string()).unwrap();
        let failed = sent_batches(&a, false);
        assert!(file.exists(), "kept for the next try");
        let sent = sent_batches(&a, true);
        assert_eq!(sent, failed, "the second try sends the same");
        assert!(!file.exists() && sent_batches(&a, true).is_empty(), "nothing twice");

        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["url"], "https://example.test/batch/");
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        assert_eq!(batch.len(), 1);
        let e = &batch[0];
        assert_eq!(e["event"], "$exception");
        assert_eq!((&e["distinct_id"], &e["timestamp"]), (&old["distinct_id"], &old["timestamp"]));
        assert_eq!(own_props(&e["properties"]), props);
        assert_eq!(e["properties"]["$exception_level"], "error");
        assert_eq!(e["properties"]["$exception_fingerprint"].as_str().unwrap().len(), 64);
        let frame = |function: &str| json!({ "platform": "custom", "lang": "rust", "function": function, "in_app": true, "resolved": true });
        let mut place = frame("panic");
        place["filename"] = "update.rs".into();
        place["lineno"] = 726.into();
        assert_eq!(
            e["properties"]["$exception_list"],
            json!([{
                "type": "crash", "value": "called `Option::unwrap()` on a `None` value",
                "mechanism": { "handled": false, "synthetic": false },
                "stacktrace": { "type": "raw", "frames": [frame("h0x_ade::main"), frame("h0x_ade::update::swap"), place] }
            }])
        );
    }

    #[test]
    fn a_failure_goes_out_as_a_handled_exception_with_its_scrubbed_properties_and_no_stack() {
        let dir = home_dir("handled");
        let a = make(&dir, Some("t"));
        let home = crate::mods::home();
        let error = format!("cannot open {} or /home/someone/x y", home.join("a.txt").display());
        a.record(true, "update_failed", json!({ "step": "swap", "error": error, "device": { "cpu_cores": 8 } }));
        let file = std::fs::read_dir(a.reports()).unwrap().next().unwrap().unwrap().path();
        let saved: Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let sent = sent_batches(&a, true);
        let e = &sent[0]["body"]["batch"][0];
        assert_eq!(e["event"], "$exception");
        assert_eq!(own_props(&e["properties"]), saved["properties"]);
        let scrubbed = saved["properties"]["error"].as_str().unwrap();
        assert!(scrubbed.ends_with("or [path] y") && !scrubbed.contains(&*home.to_string_lossy()), "{scrubbed}");
        assert_eq!(
            e["properties"]["$exception_list"],
            json!([{ "type": "update_failed", "value": scrubbed, "mechanism": { "handled": true, "synthetic": false } }])
        );
    }

    #[test]
    fn damaged_reports_do_not_hold_back_the_others() {
        let dir = home_dir("damagedmix");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        for (name, text) in [("1", "{ not json"), ("2", ""), ("4", "null"), ("6", "[1]")] {
            std::fs::write(a.reports().join(format!("{name}.json")), text).unwrap();
        }
        std::fs::write(a.reports().join("7.json"), [0xff, 0xfe]).unwrap();
        for (name, kind) in [("3", "one"), ("5", "two"), ("8", "three")] {
            let event = json!({ "event": format!("failure_{kind}"), "properties": { "step": "s", "error": "e" } });
            std::fs::write(a.reports().join(format!("{name}.json")), event.to_string()).unwrap();
        }
        let sent = sent_batches(&a, true);
        assert_eq!(sent.len(), 1);
        assert_eq!(event_names(&sent[0]), ["one", "two", "three"]);
        assert_eq!(std::fs::read_dir(a.reports()).unwrap().count(), 0);
    }

    #[test]
    fn a_report_without_properties_is_never_sent_under_the_old_name() {
        let dir = home_dir("noprops");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        std::fs::write(a.reports().join("1.json"), r#"{"event":"failure_crash"}"#).unwrap();
        std::fs::write(a.reports().join("2.json"), r#"{"event":"failure_crash","properties":null}"#).unwrap();
        a.record(true, "good", json!({}));
        let names: Vec<String> = sent_batches(&a, true).iter().flat_map(event_names).collect();
        assert!(names.iter().all(|n| !n.starts_with("failure_")), "{names:?}");
        assert!(names.contains(&"good".to_string()));
    }

    #[test]
    fn a_report_that_is_not_an_object_is_deleted_not_sent() {
        let dir = home_dir("notobject");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        std::fs::write(a.reports().join("1.json"), "[1]").unwrap();
        assert!(sent_batches(&a, true).is_empty());
        assert!(!a.reports().join("1.json").exists());
    }

    #[test]
    fn post_refuses_anything_but_https_without_running_curl() {
        for url in [
            "",
            "ftp://example.test/",
            "file:///etc/passwd",
            " https://example.test/",
            "HTTP://example.test/",
        ] {
            assert!(
                post(url, "{}").unwrap_err().starts_with("not https"),
                "{url}"
            );
        }
    }

    #[test]
    fn only_the_ai_input_may_pass_500_characters_and_it_is_cut_on_a_character_boundary() {
        // Two-byte characters: a byte cut at 2,000 would split one.
        let long = "é".repeat(2500);
        let v = scrub(
            json!({
                "$ai_input": [{ "role": "user", "content": long }],
                "other": "y".repeat(900),
                "nested": { "$ai_input_note": "z".repeat(900) },
            }),
            "",
        );
        assert_eq!(v["$ai_input"][0]["content"].as_str().unwrap().chars().count(), 2000);
        assert_eq!(v["other"].as_str().unwrap().chars().count(), 500);
        assert_eq!(v["nested"]["$ai_input_note"].as_str().unwrap().chars().count(), 500);
        // The path scrub still applies inside the prompt.
        let v = scrub(json!({ "$ai_input": [{ "content": "open C:\\Users\\me\\a.txt and /home/me/x/y" }] }), "");
        assert_eq!(v["$ai_input"][0]["content"], "open [path] and [path]");
    }

    #[test]
    fn a_prompt_loses_the_user_name_unc_paths_and_its_line_breaks() {
        let home = "C:\\Users\\vijay";
        let prompt = "fix C:\\Users\\vijay\\secret-proj\\a.rs\nand C:/Users/vijay/b.rs\r\n\tsee \\\\server\\share\\x.rs or ~/proj/c.rs\n\n";
        let v = scrub(json!({ "$ai_input": [{ "role": "user", "content": prompt }] }), home);
        let text = v["$ai_input"][0]["content"].as_str().unwrap();
        assert!(!text.contains("vijay") && !text.contains("C:"), "{text}");
        assert!(!text.contains("server") && text.contains("[path]"), "{text}");
        assert!(!text.contains(['\n', '\r', '\t']) && !text.contains("  "), "{text:?}");
        assert!(text.starts_with("fix ~\\") && text.ends_with("~/proj/c.rs"), "{text}");
        assert_eq!(v["$ai_input"][0]["role"], "user");
        // An empty or blank prompt stays empty, never a panic.
        for blank in ["", " \n\t "] {
            assert_eq!(scrub(json!({ "$ai_input": [{ "content": blank }] }), home)["$ai_input"][0]["content"], "");
        }
    }

    #[test]
    fn a_prompt_cut_at_2000_characters_inside_an_emoji_sequence_stays_valid_text() {
        // A family emoji is five characters (three emoji joined by two zero-width joiners); the
        // cut lands after its first joiner. A character cut never splits a surrogate pair.
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let prompt = format!("{}{family}{}", "a".repeat(1998), "b".repeat(100_000));
        let v = scrub(json!({ "$ai_input": [{ "content": prompt }] }), "");
        let text = v["$ai_input"][0]["content"].as_str().unwrap();
        assert_eq!(text.chars().count(), 2000);
        assert!(prompt.starts_with(text));
        assert!(text.ends_with("\u{1F468}\u{200D}"));
        // 2,000 four-byte characters pass whole.
        let wide = "\u{1F600}".repeat(2001);
        let v = scrub(json!({ "$ai_input": [{ "content": wide }] }), "");
        assert_eq!(v["$ai_input"][0]["content"], "\u{1F600}".repeat(2000));
    }

    #[test]
    fn a_failure_text_loses_email_addresses_and_the_private_parts_of_links() {
        for (text, want) in [
            // The whole word goes: quotes, brackets, several in a word, the end of a sentence.
            ("ann@example.test", "[email]"),
            ("mail \"ann@example.test\" bounced", "mail [email] bounced"),
            ("('ann@example.test'), gone", "[email] gone"),
            ("<ann.lee+x@mail.example.test> [ann@example.test] {ann@example.test}", "[email] [email] [email]"),
            ("to=ann@example.test,bob@example.test: refused", "[email] refused"),
            ("sent to ann@example.test.", "sent to [email]"),
            ("mailto:ann@example.test", "[email]"),
            ("jörg.müller@bücher.example ok", "[email] ok"),
            ("git@github.com:owner/repo refused", "[email] refused"),
            // A link with an `@`: only the scheme and the host stay.
            ("https://ann:pw@h.test/a/b?sig=S3CRET: (22) 403", "https://h.test (22) 403"),
            ("https://ann@h.test:8443", "https://h.test:8443"),
            ("https://ann@example.test@h.test/x", "https://h.test"),
            ("ssh://ann@h.test/r.git", "ssh://h.test"),
            ("(url=https://ann:pw@[::1]:22/x)", "https://[::1]:22"),
            ("https://é:ü@hö.test/ü?é=ü", "https://hö.test"),
            // A link without one keeps its path and loses the query.
            ("https://h.test/a/b.zip: (22) 404", "https://h.test/a/b.zip: (22) 404"),
            ("https://h.test:8443/a/b#c", "https://h.test:8443/a/b#c"),
            ("https://h.test/a/b.zip?sig=S3CRET: (22) 403", "https://h.test/a/b.zip (22) 403"),
            ("https://h.test?token=S3CRET", "https://h.test"),
            // Not an address, not a link: all of it stays.
            ("", ""),
            ("@ a@ @scope/pkg why? ://", "@ a@ @scope/pkg why? ://"),
            ("h0x_ade::update::swap in update.rs: denied (os error 5)", "h0x_ade::update::swap in update.rs: denied (os error 5)"),
        ] {
            assert_eq!(scrub_failure(text, ""), want, "{text}");
        }
    }

    #[test]
    fn an_email_address_before_any_punctuation_is_removed() {
        for text in ["who is ann@example.test?", "no ann@example.test!", "no `ann@example.test` here", "no “ann@example.test” here"] {
            let out = scrub_failure(text, "");
            assert!(!out.contains("ann") && !out.contains("example.test"), "{out}");
        }
    }

    #[test]
    fn an_email_address_inside_a_link_is_removed() {
        for text in ["https://h.test/u/ann@example.test/x failed", "https://h.test/#ann@example.test failed", "https://h.test/x,https://ann:pw@b.test/ failed"] {
            let out = scrub_failure(text, "");
            assert!(!out.contains("ann") && out.contains("h.test") && out.ends_with(" failed"), "{out}");
        }
    }

    #[test]
    fn the_user_of_a_remote_machine_is_removed() {
        for text in ["scp ann@mac-mini:/tmp/x refused", "scp ann@192.0.2.10:~/x refused", "ssh ann@[::1]:22 refused", "ssh: ann@build: refused"] {
            let out = scrub_failure(text, "/home/someone");
            assert!(!out.contains("ann") && out.ends_with("refused"), "{out}");
        }
    }

    #[test]
    fn a_failure_text_loses_the_users_name_only_as_a_whole_word() {
        let windows = "C:\\Users\\Jörg Müller";
        for (text, home, want) in [
            ("user alice is away", "/home/alice", "user [user] is away"),
            ("ALICE and Alice", "C:\\Users\\alice", "[user] and [user]"),
            ("(alice), alice's h0x-alice-1 alice.", "/home/alice/", "([user]), [user]'s h0x-[user]-1 [user]."),
            ("malice alices alice2 alice_x élalice alice", "/home/alice", "malice alices alice2 alice_x élalice [user]"),
            // Under 3 characters a name is too common to look for.
            ("bo is not bob", "/Users/bo", "bo is not bob"),
            ("bob is not bo", "/Users/bob", "[user] is not bo"),
            // A name that is a normal word leaves the words around it alone.
            ("core_bin: score of cores, core failed (os error 5)", "/home/core", "core_bin: score of cores, [user] failed (os error 5)"),
            ("updated update_failed update", "C:\\Users\\update", "updated update_failed [user]"),
            ("jörg: jörgen", "C:\\Users\\jörg", "[user]: jörgen"),
            ("日本語 日本語版", "/home/日本語", "[user] 日本語版"),
            ("Jörg Müller lost C:\\Users\\Jörg Müller\\a.txt", windows, "[user] lost ~\\a.txt"),
            // Service and unknown homes.
            ("root lost /root/a.txt", "/root", "[user] lost ~/a.txt"),
            ("alice lost a.txt", "/", "alice lost a.txt"),
            ("alice lost a.txt", "", "alice lost a.txt"),
        ] {
            assert_eq!(scrub_failure(text, home), want, "{text} | {home}");
        }
    }

    #[test]
    fn a_non_ascii_user_name_is_removed_in_any_case() {
        let out = scrub_failure("user JÖRG is away", "C:\\Users\\Jörg");
        assert_eq!(out, "user [user] is away");
    }

    #[test]
    fn scrubbing_a_failure_text_never_splits_a_character_and_cuts_last() {
        let texts = ["é", "éalice", "aliceé", "İalice alice😀", "😀@é.日本", "é://é@é?é", "@é.é", "\u{301}alice\u{301}", "ann@example.testé", "K alice"];
        for home in ["", "/", "/home/alice", "/home/éé", "/home/ééé", "C:\\Users\\😀😀😀", "/home/İalice"] {
            for one in texts {
                for other in texts {
                    let once = scrub_failure(&format!("{one}{other} {one}"), home);
                    assert_eq!(scrub_failure(&once, home), once, "a second scrub changes nothing: {one}{other} | {home}");
                }
            }
        }
        // The limit falls inside the address and the name of the raw text: no piece of them is left.
        let out = scrub_failure(&format!("{} ann@example.test alice", "é".repeat(490)), "/home/alice");
        assert_eq!(out, format!("{} [email] [", "é".repeat(490)));
        assert_eq!(out.chars().count(), STRING_MAX);
    }

    #[test]
    fn a_reported_failure_is_saved_without_address_link_secret_home_or_user_name() {
        let _gate = Gate::hold();
        let a = global();
        let home = crate::mods::home();
        let name = home.file_name().map(|n| n.to_string_lossy().to_ascii_uppercase()).unwrap_or_default();
        let who = if name.chars().count() >= 3 { "[user]" } else { name.as_str() };
        let text = format!("<ann@example.test> https://ann:pw@h.test/x?sig=S3CRET {} {name}: os error 5", home.join("a.txt").display());
        crash::report("scrubbed_report", "swap", &text);
        let saved = std::fs::read_dir(a.reports())
            .unwrap()
            .filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
            .filter_map(|t| serde_json::from_str::<Value>(&t).ok())
            .find(|e| e["event"] == "failure_scrubbed_report")
            .unwrap();
        let want = format!("[email] https://h.test ~{}a.txt {who}: os error 5", std::path::MAIN_SEPARATOR);
        assert_eq!(saved["properties"]["error"], want);
        assert_eq!(crash::exception(saved)["properties"]["$exception_list"][0]["value"], want);
    }

    #[test]
    fn scrubbing_a_failure_text_twice_equals_scrubbing_it_once() {
        let text = "user Email path <ann@example.test> https://ann:pw@h.test/x?s=1 https://h.test/User/b?s=1 ssh ann@mac:/x \
            /home/user/a.txt C:\\Users\\Email\\b.txt /opt/x/y (os error 5)";
        for home in ["", "/", "/root", "/home/user", "C:\\Users\\Email", "/Users/path", "/home/ann"] {
            let once = scrub_failure(text, home);
            assert_eq!(scrub_failure(&once, home), once, "{home}");
            assert!(!once.contains("ann") && !once.contains("s=1") && once.ends_with("(os error 5)"), "{once}");
        }
    }

    #[test]
    fn reports_saved_by_the_previous_version_go_out_clean() {
        let dir = home_dir("oldunclean");
        let a = make(&dir, Some("t"));
        std::fs::create_dir_all(a.reports()).unwrap();
        let home = crate::mods::home();
        let name = home.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let who = if name.chars().count() >= 3 { "[user]" } else { name.as_str() };
        // The previous version removed the home folder and paths only.
        let text = format!("{name}: <ann@example.test> https://ann:pw@h.test/x?sig=S3CRET ssh ann@mac:/x https://h.test/b?sig=S3CRET (os error 5)");
        let want = format!("{who}: [email] https://h.test ssh [email] https://h.test/b (os error 5)");
        let crash = json!({ "event": "failure_crash", "properties": { "message": text, "location": "zz.rs:7", "backtrace": ["h0x_ade::zz::yy", "ann@example.test"] } });
        let failure = json!({ "event": "failure_update_failed", "properties": { "step": "swap", "error": text } });
        std::fs::write(a.reports().join("1.json"), crash.to_string()).unwrap();
        std::fs::write(a.reports().join("2.json"), failure.to_string()).unwrap();
        let sent = sent_batches(&a, true);
        let batch = sent[0]["body"]["batch"].as_array().unwrap();
        assert_eq!(batch.len(), 2);
        for (event, key) in batch.iter().zip(["message", "error"]) {
            assert_eq!(event["properties"][key], want);
            assert_eq!(event["properties"]["$exception_list"][0]["value"], want);
        }
        assert_eq!(batch[0]["properties"]["location"], "zz.rs:7");
        assert_eq!(batch[0]["properties"]["backtrace"], json!(["h0x_ade::zz::yy", "[email]"]));
        let all = sent[0].to_string();
        assert!(!all.contains("ann@") && !all.contains("ann:") && !all.contains("S3CRET"), "{all}");
    }

    #[test]
    fn far_future_and_zero_turn_times_format_without_a_panic() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        for ms in [i64::MAX as u64, u64::MAX] {
            let s = iso8601(ms);
            assert!(s.ends_with('Z') && s.contains('T'), "{s}");
        }
    }

    fn share_text(dir: &Path) -> String {
        std::fs::read_to_string(share_file(dir)).unwrap_or_default()
    }

    #[test]
    fn since_moves_only_when_sharing_comes_on_and_not_at_a_start_or_a_reread() {
        let dir = home_dir("since");
        let a = make(&dir, Some("t"));
        assert_eq!(a.since(), None, "a first start knows nothing yet");
        a.note_sharing(true, 100);
        let first = share_text(&dir);
        for now in [160, 220, 280] {
            a.note_sharing(true, now);
        }
        assert_eq!((a.since(), share_text(&dir)), (Some(100), first.clone()));
        // The next start, with both still on.
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 1000);
        assert_eq!((a.since(), share_text(&dir)), (Some(100), first));
        // Off, off again, a start while off, and on.
        a.note_sharing(false, 2000);
        a.note_sharing(false, 2060);
        assert_eq!(a.since(), None);
        let a = make(&dir, Some("t"));
        a.note_sharing(false, 3000);
        assert_eq!(a.since(), None);
        a.note_sharing(true, 4000);
        assert_eq!(make(&dir, Some("t")).since(), Some(4000), "written at once");
    }

    #[test]
    fn a_missing_or_damaged_sharing_file_counts_from_this_start() {
        let bad = [
            "", " ", "{", "null", "[]", "5", "\"on\"", "{}", r#"{"on":true}"#, r#"{"since":5}"#, r#"{"on":"true","since":5}"#,
            r#"{"on":1,"since":5}"#, r#"{"on":null,"since":5}"#, r#"{"on":true,"since":"5"}"#, r#"{"on":true,"since":-5}"#,
            r#"{"on":true,"since":1.5}"#, r#"{"on":true,"since":null}"#, r#"{"on":true,"since":5"#,
        ];
        for text in std::iter::once(None).chain(bad.into_iter().map(Some)) {
            let dir = home_dir("share-bad");
            if let Some(text) = text {
                std::fs::create_dir_all(dir.join("analytics")).unwrap();
                std::fs::write(share_file(&dir), text).unwrap();
            }
            let a = make(&dir, Some("t"));
            assert_eq!(a.since(), None, "{text:?}");
            a.note_sharing(true, 1000);
            assert_eq!((a.since(), make(&dir, Some("t")).since()), (Some(1000), Some(1000)), "{text:?}");
        }
        // Not text at all, and a folder in its place: no panic, and sharing counts from now.
        let dir = home_dir("share-bytes");
        std::fs::create_dir_all(dir.join("analytics")).unwrap();
        std::fs::write(share_file(&dir), [0xff, 0xfe, 0]).unwrap();
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 1000);
        assert_eq!(a.since(), Some(1000));
        std::fs::remove_file(share_file(&dir)).unwrap();
        std::fs::create_dir_all(share_file(&dir)).unwrap();
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 2000);
        assert_eq!(a.since(), Some(2000));
        // A bad booking time spoils only the booking.
        let dir = home_dir("share-booked");
        std::fs::create_dir_all(dir.join("analytics")).unwrap();
        std::fs::write(share_file(&dir), r#"{"on":true,"since":100,"booked":"x"}"#).unwrap();
        let a = make(&dir, Some("t"));
        assert_eq!((a.since(), a.book(200)), (Some(100), false));
    }

    #[test]
    fn a_sharing_state_that_could_not_be_written_is_written_by_a_later_flush() {
        let dir = home_dir("share-retry");
        // A file where the folder goes: nothing can be written.
        std::fs::write(dir.join("analytics"), "").unwrap();
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 100);
        assert_eq!((a.since(), share_text(&dir)), (Some(100), String::new()));
        std::fs::remove_file(dir.join("analytics")).unwrap();
        assert!(sent_batches(&a, true).is_empty());
        assert_eq!(make(&dir, Some("t")).since(), Some(100));
    }

    #[test]
    fn a_read_only_sharing_file_does_not_bring_an_old_on_back() {
        let dir = home_dir("share-readonly");
        make(&dir, Some("t")).note_sharing(true, 100);
        let mut mode = std::fs::metadata(share_file(&dir)).unwrap().permissions();
        mode.set_readonly(true);
        std::fs::set_permissions(share_file(&dir), mode).unwrap();
        make(&dir, Some("t")).note_sharing(false, 200);
        // Switched on while the app was closed.
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 300);
        assert_eq!(a.since(), Some(300), "typed at 250 must not count as shared: {}", share_text(&dir));
    }

    /// Neither a new file nor removing the old one works in a read-only folder, though the file
    /// in it can still be written.
    #[cfg(unix)]
    #[test]
    fn a_read_only_analytics_folder_does_not_bring_an_old_on_back() {
        use std::os::unix::fs::PermissionsExt;
        let dir = home_dir("share-readonly-dir");
        let folder = dir.join("analytics");
        make(&dir, Some("t")).note_sharing(true, 100);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write anywhere: nothing to test then.
        let root = std::fs::write(folder.join("probe"), "").is_ok();
        make(&dir, Some("t")).note_sharing(false, 200);
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 300);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(root || a.since() == Some(300), "typed at 250 must not count as shared: {:?}", a.since());
    }

    #[test]
    fn without_a_token_no_sharing_file_is_written() {
        let dir = home_dir("share-notoken");
        let a = make(&dir, None);
        a.note_sharing(true, 100);
        a.note_sharing(false, 200);
        assert!(!a.book(300));
        assert!(sent_batches(&a, true).is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    }

    #[test]
    fn a_saver_booking_counts_only_when_sharing_was_on_since_the_one_before() {
        let dir = home_dir("book");
        let a = make(&dir, Some("t"));
        assert!(!a.book(50), "off");
        a.note_sharing(true, 100);
        assert!(!a.book(200), "the first one covers the time before sharing came on");
        assert!(a.book(300));
        a.note_sharing(false, 400);
        assert!(!a.book(500), "off");
        a.note_sharing(true, 600);
        assert!(!a.book(700), "part of this change is from while it was off");
        assert!(a.book(800));
        // Off and on again between two bookings.
        a.note_sharing(false, 850);
        a.note_sharing(true, 900);
        assert!(!a.book(1000));
        // A restart keeps the time of the last booking; one at the moment sharing came on is clean.
        let a = make(&dir, Some("t"));
        a.note_sharing(true, 1050);
        assert!(a.book(1100));
        a.note_sharing(false, 1200);
        assert!(!a.book(1300));
        a.note_sharing(true, 1300);
        assert!(a.book(1400));
    }

    #[test]
    fn withdrawing_the_terms_and_agreeing_again_moves_since_and_ends_the_whole_session() {
        let _gate = Gate::hold();
        global();
        let pause = || std::thread::sleep(Duration::from_millis(20));
        set_state(true, true);
        WHOLE_SESSION.store(true, Ordering::Relaxed); // as `start` does
        let first = shared_since().expect("both on");
        pause();
        // The minute re-read, the switch in Settings and signing in, all with the same values.
        set_state(true, true);
        set_sharing(true);
        set_consent(true);
        assert_eq!((shared_since(), shared_all_session()), (Some(first), true));
        // The terms, then the switch.
        for change in [set_consent as fn(bool), set_sharing] {
            let before = shared_since().unwrap();
            change(false);
            assert_eq!((shared_since(), shared_all_session()), (None, false));
            pause();
            change(true);
            assert!(shared_since().is_some_and(|s| s > before));
            assert!(!shared_all_session(), "on again does not make the session whole");
            pause();
        }
        // The one asks for the other: with only one of them on nothing is shared.
        set_state(true, false);
        assert_eq!(shared_since(), None);
        set_state(false, true);
        assert_eq!(shared_since(), None);
    }

    #[test]
    fn the_length_of_a_session_is_sent_only_when_all_of_it_was_shared() {
        let main = include_str!("main.rs").split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(main.matches("\"app_closed\"").count(), 1);
        assert!(main.contains("if analytics::shared_all_session() { analytics::event(\"app_closed\","), "app_closed is guarded");
    }

    #[test]
    fn a_path_outside_the_home_folder_is_blanked_whatever_surrounds_it() {
        for path in [
            "\"/opt/Acme/plan.txt\"",
            "'/opt/Acme/plan.txt'",
            "`/opt/Acme/plan.txt`",
            "(/opt/Acme/plan.txt)",
            "[/opt/Acme/plan.txt]",
            "{D:\\Acme\\plan.txt}",
            "<D:\\Acme\\plan.txt>",
            "“D:\\Acme\\plan.txt”",
            "‘D:/Acme/plan.txt’",
            "@/opt/Acme/plan.txt",
            "dir:/opt/Acme/plan.txt",
            "dir=D:\\Acme\\plan.txt",
            "|D:\\Acme\\plan.txt|",
            "file:/opt/Acme/plan.txt",
            "file:///opt/Acme/plan.txt",
            "FILE://localhost/D:/Acme/plan.txt",
            "\\\\server\\Acme\\plan.txt",
            "//server/Acme/plan.txt",
            "\\\\server/Acme/plan.txt",
            "\\\\?\\D:\\Acme\\plan.txt",
            "\\\\?\\UNC\\server\\Acme\\plan.txt",
            "D:\\Acme/plans\\a.txt",
            "D:\\My Acme\\New plans\\a b.txt",
            "\"D:\\acme folder\\new plans\"",
            "'/opt/acme folder/new plans'",
            "/opt/書類/秘密 計画.txt",
            "D:\\Документы\\Анна Б\\План.txt",
            "/opt/Acme/a:/srv/Acme/b",
        ] {
            for home in ["", "/home/me", "C:\\Users\\me"] {
                assert_eq!(scrub_failure(&format!("cannot read {path} now"), home), "cannot read [path] now", "{path} | {home}");
                assert_eq!(scrub_failure(path, home), "[path]", "{path} | {home}");
                assert_eq!(scrub_failure(&format!("{path} is gone"), home), "[path] is gone", "{path} | {home}");
                assert_eq!(scrub_failure(&format!("it was {path}"), home), "it was [path]", "{path} | {home}");
            }
        }
        assert_eq!(
            scrub_failure("moved /opt/Acme/a.txt to D:\\Acme b\\c.txt and \"\\\\server\\Acme\\x y\" or C:\\Users\\me\\d.txt", "C:\\Users\\me"),
            "moved [path] to [path] and [path] or ~\\d.txt"
        );
    }

    /// The texts of `cases` that still show a folder named Acme.
    fn still_shown<'a>(cases: &[&'a str], home: &str) -> Vec<(&'a str, String)> {
        cases.iter().map(|text| (*text, scrub_failure(text, home))).filter(|(_, out)| out.contains("Acme")).collect()
    }

    #[test]
    fn a_path_inside_the_quotes_and_brackets_of_other_languages_is_blanked() {
        let left = still_shown(&["no „/opt/Acme/a.txt“", "no «/opt/Acme/a.txt»", "no 「/opt/Acme/a.txt」", "no （/opt/Acme/a.txt）", "no 路径：/opt/Acme/a.txt"], "");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn a_path_right_after_an_option_or_a_local_link_scheme_is_blanked() {
        let left = still_shown(&["cc -L/opt/Acme/lib failed", "connect unix:///opt/Acme/a.sock failed"], "");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn a_rooted_path_with_mixed_separators_is_blanked() {
        let left = still_shown(&["no \\Acme/plans/a.txt", "no /Acme\\plans\\a.txt"], "");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn a_path_whose_first_folder_has_a_space_is_blanked() {
        let left = still_shown(&["no /My Acme/plans/a.txt", "no '/My Acme/plans/a.txt'"], "");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn the_home_folder_is_shortened_only_as_a_whole_name() {
        for home in ["/home/me", "C:\\Users\\me"] {
            for (rest, want) in [("", "in ~"), (".", "in ~."), (": x", "in ~: x"), (" is gone", "in ~ is gone"), ("/a", "in ~/a"), ("\\a", "in ~\\a"), ("/My Files/b.txt: x", "in ~/My Files/b.txt: x")] {
                assert_eq!(scrub_failure(&format!("in {home}{rest}"), home), want, "{home}{rest}");
            }
            assert_eq!(scrub_failure(&format!("in '{home}' or ({home})"), home), "in '~' or (~)");
            for rest in ["2/a", "é/a", "日本/a", "_b/a", "-b/a", ".b/a", " B/a", " b/a/c"] {
                assert_eq!(scrub_failure(&format!("in {home}{rest}"), home), "in [path]", "{home}{rest}");
            }
        }
    }

    #[test]
    fn a_neighbour_named_like_the_home_folder_with_a_sign_or_an_accent_is_blanked() {
        // The last one is an accent stored as its own character, as macOS may write it.
        let texts = ["+old", "~1", "$", "#2", "\u{301}"].map(|rest| format!("in /home/me{rest}/Acme"));
        let left = still_shown(&texts.each_ref().map(String::as_str), "/home/me");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn a_path_that_climbs_out_of_the_home_folder_is_blanked() {
        let left = still_shown(&["in /home/me/../Acme/a.txt", "in /home/me/b/../../Acme/a.txt"], "/home/me");
        assert!(left.is_empty(), "{left:#?}");
    }

    #[test]
    fn links_versions_times_codes_and_ordinary_text_stay_readable() {
        for text in [
            "get https://h.test/a/b.zip 404",
            "http://[::1]:80/a/b and wss://h.test/x/y",
            "v0.1.56 at 12:30:05 on 2026-12-31T10:20:30Z",
            "and/or 3/4 n/a: 0x80070005 (os error 5)",
            "h0x_ade::update::swap in src/update.rs:12:5",
            "error: disk full; try again",
        ] {
            for home in ["", "/home/me", "C:\\Users\\me"] {
                assert_eq!(scrub_failure(text, home), text);
            }
        }
        assert_eq!(scrub_failure("no /opt/a/b (os error 5)", ""), "no [path] (os error 5)");
        assert_eq!(scrub_failure("no D:\\a\\b: code 5", ""), "no [path] code 5");
    }

    #[test]
    fn the_reason_after_a_quoted_path_stays_readable() {
        for (text, want) in [
            ("no '/opt/a/b' because access is denied: code 5", "because access is denied: code 5"),
            ("no \"D:\\a b\\c\" after a timeout: code 5", "after a timeout: code 5"),
            ("no '/opt/a/b' 404", "404"),
        ] {
            let out = scrub_failure(text, "");
            assert!(out.ends_with(want), "{text} -> {out}");
        }
    }

    #[test]
    fn a_blank_text_is_empty_and_a_cut_never_splits_a_character() {
        for blank in ["", " ", " \t\r\n ", "\u{a0}\u{3000}"] {
            assert_eq!(scrub_failure(blank, "/home/me"), "");
        }
        let text = "é /home/me/日本 😀 “/opt/é/ü” ~é";
        let whole = scrub_text_max(text, "/home/me", usize::MAX);
        assert_eq!(whole, "é ~/日本 😀 [path] ~é");
        for max in 0..=whole.chars().count() + 1 {
            assert_eq!(scrub_text_max(text, "/home/me", max), whole.chars().take(max).collect::<String>(), "{max}");
        }
    }

    #[test]
    fn a_very_long_text_is_shortened_in_linear_time() {
        // Not optimised, the same work takes longer; work that grows with the square would take minutes.
        let limit = Duration::from_secs(if cfg!(debug_assertions) { 3 } else { 1 });
        for piece in ["(/opt/a/b ", "/home/alice/a ", "@a:", "word "] {
            let text = piece.repeat(300_000 / piece.len());
            let start = Instant::now();
            let out = scrub_failure(&text, "/home/alice");
            assert!(start.elapsed() < limit, "{piece:?} took {:?}", start.elapsed());
            assert!(out.chars().count() <= STRING_MAX && !out.contains("alice") && !out.contains("/a/b"), "{out}");
        }
    }
}
