//! The app's own updates. An installed app (Linux: `~/.local/share/h0x-ade`,
//! macOS: `HyperOx.app`, Windows: `%LOCALAPPDATA%\Programs\h0x-ade`) checks
//! the latest GitHub release's `latest.json` a little
//! after it opens and every hour, downloads a newer build for this
//! machine, checks its sha256 and minisign signature and unpacks it next to
//! itself (`<install>.new`).
//! The frame then shows "Restart"; the swap happens on restart or the next
//! quit, or before opening the next window after a crash. The first start
//! after a swap runs `h0x-core update` for the core.
//!
//! A build from source never updates: only `scripts/package` (the release
//! builds) sets `H0X_ADE_RELEASE`. `scripts/install-macos` makes a
//! HyperOx.app too, so the install's shape alone can't tell.
//!
//! Each part reads its own signed `latest.json` (app, core and runtime each have a releases
//! repo). The core is
//! checked on the same clock: a newer core of the same generation is applied once no agent has
//! worked for two minutes (also after an app update), unless a package manager owns it. Within
//! a generation a newer core only adds. A runtime (`h0x` on PATH, not nix) updates itself the
//! same way with `h0x update --yes --json`; none installed, nothing happens.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const EVERY: Duration = Duration::from_secs(60 * 60);
/// After a failed check or download (offline, a damaged file).
const RETRY: Duration = Duration::from_secs(30 * 60);

/// Where this app is installed: the folder (Linux) or bundle (macOS) an
/// update replaces. Read once: after a swap this process's own file is gone.
fn root() -> Option<PathBuf> {
    static ROOT: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    ROOT.get_or_init(find_root).clone()
}

fn find_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let dir = exe.parent()?;
    if cfg!(target_os = "macos") {
        // HyperOx.app/Contents/MacOS/HyperOx
        let bundle = dir.parent()?.parent()?;
        (bundle.extension()? == "app").then(|| bundle.to_path_buf())
    } else {
        // The release folder holds the binary and its icon; cargo's target/ doesn't.
        dir.join("h0x-ade.svg").is_file().then(|| dir.to_path_buf())
    }
}

/// The folder or bundle name inside a release tarball.
const PACKED: &str = if cfg!(target_os = "macos") { "HyperOx.app" } else { "h0x-ade" };

fn beside(root: &Path, suffix: &str) -> PathBuf {
    let mut name = root.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    // macOS: Spotlight skips a folder ending in `.noindex`, so a staged
    // `HyperOx.app.new` never shows up in search under that name.
    if cfg!(target_os = "macos") {
        name.push(".noindex");
    }
    root.with_file_name(name)
}

fn target() -> String {
    let os = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// Environment overrides (release URLs, core dirs) count only in debug and
/// test builds: a release build reads its releases from GitHub alone.
pub(crate) const OVERRIDES: bool = cfg!(any(debug_assertions, test));

/// A releases base URL from the environment; empty counts as unset, a trailing `/` is dropped.
fn env_url(key: &str) -> Option<String> {
    overridden(OVERRIDES, std::env::var(key).ok())
}

fn overridden(honoured: bool, value: Option<String>) -> Option<String> {
    value.filter(|v| honoured && !v.trim().is_empty()).map(|v| v.trim().trim_end_matches('/').to_owned())
}

/// The only hosts the app downloads from: feeds, releases and release-note media.
const TRUSTED_HOSTS: [&str; 3] = ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];

/// curl may neither start nor be redirected anywhere but https.
pub(crate) const CURL_HTTPS: [&str; 4] = ["--proto", "=https", "--proto-redir", "=https"];

/// The curl flags for `url`: https only, except the unit tests' loopback stub.
pub(crate) fn curl_flags(url: &str) -> [&'static str; 4] {
    if loopback_stub(url) { ["--proto", "=https,http", "--proto-redir", "=https"] } else { CURL_HTTPS }
}

/// Unit tests, and debug builds whose `H0X_ADE_RELEASES_URL` is a loopback site: a
/// plain-http release server on `http://127.0.0.1|localhost|[::1]:<port>/…`.
#[cfg(any(test, debug_assertions))]
fn loopback_stub(url: &str) -> bool {
    loopback_allowed(url, cfg!(test), env_url("H0X_ADE_RELEASES_URL"))
}

/// `url` is a loopback site, and the build is a unit test or `releases_url` is a loopback site too.
#[cfg(any(test, debug_assertions))]
fn loopback_allowed(url: &str, unit_test: bool, releases_url: Option<String>) -> bool {
    /// 1-5 ASCII digits, no leading zero, 1..=65535.
    fn real_port(port: &str) -> bool {
        port.len() <= 5 && !port.starts_with('0') && port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok()
    }
    fn loopback(url: &str) -> bool {
        let Some(rest) = url.strip_prefix("http://") else { return false };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority.rsplit_once(':').is_some_and(|(host, port)| ["127.0.0.1", "localhost", "[::1]"].contains(&host) && real_port(port))
    }
    loopback(url) && (unit_test || releases_url.as_deref().is_some_and(loopback))
}

/// Release builds: GitHub over https, nothing else.
#[cfg(not(any(test, debug_assertions)))]
fn loopback_stub(_url: &str) -> bool {
    false
}

/// `https://<trusted host>/…`, the host exactly: no userinfo, no port.
pub(crate) fn trusted_url(url: &str) -> bool {
    if loopback_stub(url) {
        return true;
    }
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    TRUSTED_HOSTS.contains(&authority)
}

fn untrusted(url: &str) -> String {
    format!("{url}: not an https GitHub URL")
}

/// GitHub release files redirect to *.githubusercontent.com: curl follows at
/// most 5 redirects and prints the URL it landed on after the body (stdout).
pub(crate) const CURL_LANDED: [&str; 4] = ["--max-redirs", "5", "--write-out", r"\n%{url_effective}"];

/// Gives up when nothing arrives for a minute; a slow download that moves goes on.
const CURL_MOVES: [&str; 6] = ["--connect-timeout", "30", "--speed-limit", "1", "--speed-time", "60"];
/// The longest a release download may take, in seconds.
const DOWNLOAD_LIMIT: &str = "3600";

/// Splits curl's stdout (run with `CURL_LANDED`) at its last newline into the
/// body and the final URL; a final URL that is not trusted is refused.
pub(crate) fn landed(stdout: &[u8]) -> Result<&[u8], String> {
    let at = stdout.iter().rposition(|&b| b == b'\n').ok_or("curl did not report the final URL")?;
    let url = String::from_utf8_lossy(&stdout[at + 1..]);
    if !trusted_url(&url) {
        return Err(untrusted(&url));
    }
    Ok(&stdout[..at])
}

/// Downloads a trusted `url` into `file`, giving up after `max_time` seconds.
/// A download that was redirected off the trusted hosts, or that `<url>.minisig`
/// does not sign with the release key, is deleted. Ok: the bytes that were
/// checked; use these, not the file (it can be swapped after the check, see `seal`).
pub(crate) fn download(url: &str, file: &Path, max_time: &str) -> Result<Vec<u8>, String> {
    if !trusted_url(url) {
        return Err(untrusted(url));
    }
    let (Some(dir), Some(name)) = (file.parent(), file.file_name()) else { return Err(format!("{}: no file name", file.display())) };
    let mut curl = crate::spawn::command(system("curl"));
    // The file is named relative to its folder: a Windows curl may read its arguments in
    // the ANSI code page, which cannot spell every user name.
    curl.current_dir(dir).args(["-fsSL", "--max-time", max_time]).args(CURL_MOVES).args(curl_flags(url)).args(CURL_LANDED).arg("-o").arg(name).arg(url);
    let out = curl.stdin(Stdio::null()).output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    landed(&out.stdout)
        .and_then(|_| {
            let bytes = std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
            signed(url, &bytes)?;
            Ok(bytes)
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(file);
        })
}

/// Writes checked `bytes` to a new file in a new folder under `parent` (the
/// app home: private to this user), so what runs is exactly what was checked,
/// not a path someone could have swapped. Returns the folder (remove it when
/// done) and the file.
pub(crate) fn seal(parent: &Path, bytes: &[u8], name: &str) -> Result<(PathBuf, PathBuf), String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = parent.join(format!("sealed-{}-{nanos}", std::process::id()));
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    // Fails if the name exists, and never follows a planted link.
    builder.create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let file = dir.join(name);
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&file).and_then(|mut f| std::io::Write::write_all(&mut f, bytes));
    match written {
        Ok(()) => Ok((dir, file)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            Err(format!("{}: {e}", file.display()))
        }
    }
}

/// The public half of the key CI signs every app and core release file with (key id 29957E064EAB76C4).
const PUBLIC_KEY: &str = "RWTEdqtOBn6VKQ/x9x3qWk/gIWUb/I1OlZXsTlHyrkp9Yq30qBki+tdt";

/// Ok if `<url>.minisig` is the release key's signature of `bytes`. A test site
/// (the unit tests' loopback stub, or a releases URL override in debug and
/// test builds) is not signed.
fn signed(url: &str, bytes: &[u8]) -> Result<(), String> {
    let overrides = [env_url("H0X_ADE_RELEASES_URL"), env_url("H0X_CORE_RELEASES_URL")];
    let name = url.rsplit('/').next().unwrap_or(url);
    // Unit tests: the loopback stub is checked against the test key when it serves a
    // signature, so a wrongly signed release is refused; a stub that serves none is unsigned.
    #[cfg(test)]
    if loopback_stub(url) {
        return match fetch(&format!("{url}.minisig")).ok() {
            None => Ok(()),
            Some(sig) => verify(bytes, Some(&sig), tests::TEST_KEY, name).map_err(|why| format!("{url}: not signed by the test key: {why}")),
        };
    }
    if loopback_stub(url) || under_override(url, overrides) || under_override(url, [env_url("H0X_RUNTIME_RELEASES_URL"), None]) {
        return Ok(());
    }
    // A signature that does not download is refused below as missing.
    let got = fetch(&format!("{url}.minisig"));
    verify(bytes, got.as_deref().ok(), PUBLIC_KEY, name).map_err(|why| {
        // Kept in the text, so that `unreached` can tell these from a wrong signature.
        let cause = match &got {
            Err(e) if unreached(e) => format!(" ({e})"),
            _ if bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes).trim_ascii_start().starts_with(b"<") => WEB_PAGE.to_owned(),
            _ => String::new(),
        };
        format!("{url}: not signed by the Hyper-0x ADE release key: {why}{cause}")
    })
}

/// Added to a refusal when what came back is a web page (a captive portal), not the release file.
const WEB_PAGE: &str = " (a web page came back)";

/// Whether the server was not reached: a web page instead of the file, or curl's codes for no name, no
/// connection, a failed handshake or certificate, a timeout and a cut connection.
fn unreached(error: &str) -> bool {
    error.ends_with(WEB_PAGE) || [5, 6, 7, 16, 18, 28, 35, 51, 52, 55, 56, 60, 92].iter().any(|code| error.contains(&format!("curl: ({code})")))
}

/// A failure report from the updater: none when the server was not reached, and the same one once a day.
/// True when this one went out.
fn report_failure(kind: &str, step: &str, error: &str) -> bool {
    if unreached(error) {
        return false;
    }
    let due = State::change(|state| state.report_due(kind, step, error, unix_now()));
    if due {
        crate::analytics::report(kind, step, error);
    }
    due
}

/// `h0x-core update` and `h0x update` say in their own words what failed: whether their release list
/// can be had now tells if the server is the reason.
fn offline(releases: &[String]) -> bool {
    // A unit test asks a loopback stub or nothing: never the real site.
    if cfg!(test) && !releases.iter().all(|base| loopback_stub(base)) {
        return false;
    }
    first_ok(releases, |releases| curl_text(&format!("{releases}/latest/download/latest.json"))).is_err_and(|e| unreached(&e))
}

/// A notice's `text`, which says a report was sent only when one was.
fn told(text: String, sent: bool) -> String {
    if sent { text } else { text.replace(" A report was sent.", "") }
}

/// `url` is on one of the overridden releases sites.
fn under_override(url: &str, overrides: [Option<String>; 2]) -> bool {
    overrides.into_iter().flatten().any(|base| url.starts_with(&format!("{base}/")))
}

/// Checks `bytes` against the minisign signature `sig` by `key` (prehashed signatures only),
/// made for the release file `name` (its trusted comment's `file:`, so one signed file
/// cannot stand in for another).
fn verify(bytes: &[u8], sig: Option<&[u8]>, key: &str, name: &str) -> Result<(), String> {
    let key = minisign_verify::PublicKey::from_base64(key).map_err(|e| e.to_string())?;
    let text = sig.ok_or("it has no signature")?;
    let signature = std::str::from_utf8(text)
        .map_err(|e| e.to_string())
        .and_then(|text| minisign_verify::Signature::decode(text).map_err(|e| e.to_string()))
        .map_err(|e| format!("its signature is unreadable: {e}"))?;
    key.verify(bytes, &signature, false).map_err(|e| format!("its signature does not match: {e}"))?;
    let file_field = format!("file:{name}");
    if signature.trusted_comment().split('\t').any(|f| f == file_field) {
        Ok(())
    } else {
        Err(format!("its signature is for another file, not {name}"))
    }
}

/// Where a part's signed `latest.json` is read: its public releases repo, or a test site
/// (`env`) instead.
fn sources(env: Option<String>, public: &str) -> Vec<String> {
    vec![env.unwrap_or_else(|| public.to_owned())]
}

fn releases() -> Vec<String> {
    sources(env_url("H0X_ADE_RELEASES_URL"), "https://github.com/hyper-0x/h0x-ADE-Releases/releases")
}

fn core_sources() -> Vec<String> {
    sources(env_url("H0X_CORE_RELEASES_URL"), "https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases")
}

fn runtime_sources() -> Vec<String> {
    sources(env_url("H0X_RUNTIME_RELEASES_URL"), "https://github.com/hyper-0x/h0x-ADE-Runtime-Releases/releases")
}

/// `f` on each source until one works (a fetch or signature failure moves on); the first
/// error if none does.
fn first_ok<T>(sources: &[String], mut f: impl FnMut(&str) -> Result<T, String>) -> Result<T, String> {
    let mut first = None;
    for source in sources {
        match f(source) {
            Ok(v) => return Ok(v),
            Err(e) => {
                tracing::warn!("{source}: {e}");
                first.get_or_insert(e);
            }
        }
    }
    Err(first.unwrap_or_else(|| "no release source".into()))
}

pub(crate) fn core_releases() -> String {
    core_sources().remove(0)
}

/// What the 2-minute idle gate waits on: when an agent last worked (unix seconds; 0 = never).
static LAST_WORKING: AtomicU64 = AtomicU64::new(0);
/// Core and runtime updates wait until no agent has worked for this long.
const IDLE: u64 = 2 * 60;

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The window's tick: whether any agent is working now.
pub fn note_agents(working: bool) {
    if working {
        LAST_WORKING.store(unix_now(), Ordering::Relaxed);
    }
}

fn idle(last_working: u64, now: u64) -> bool {
    now.saturating_sub(last_working) >= IDLE
}

/// A line for the person about what an update did; the window shows each as a toast.
pub struct Notice {
    pub level: &'static str,
    pub text: String,
    /// The command a click on it runs.
    pub action: Option<serde_json::Value>,
}

static NOTICES: Mutex<Vec<Notice>> = Mutex::new(Vec::new());

fn notify(level: &'static str, text: String) {
    NOTICES.lock().unwrap().push(Notice { level, text, action: None });
}

pub fn take_notices() -> Vec<Notice> {
    std::mem::take(&mut *NOTICES.lock().unwrap())
}

/// The version downloaded and waiting for a restart.
static READY: Mutex<Option<String>> = Mutex::new(None);

pub fn ready() -> Option<String> {
    READY.lock().unwrap().clone()
}

/// Why the last app update check or download failed (one masked line); a later success clears it.
static APP_ERROR: Mutex<Option<(&'static str, String)>> = Mutex::new(None);

fn app_error() -> Option<String> {
    APP_ERROR.lock().unwrap().as_ref().map(|(_, text)| text.clone())
}

fn app_error_kind() -> Option<&'static str> {
    APP_ERROR.lock().unwrap().as_ref().map(|(kind, _)| *kind)
}

/// Longest note the frame shows.
const NOTE_MAX: usize = 160;

/// "check": the manifest couldn't be fetched or read (nothing downloaded); "download": anything after.
/// (`may_swap` sets a third, "paused".)
fn set_app_error_kind(kind: &'static str, result: &Result<Option<String>, String>) {
    *APP_ERROR.lock().unwrap() = result.as_ref().err().map(|e| (kind, crate::analytics::one_line(e, NOTE_MAX)));
}

#[cfg(test)]
fn set_app_error(result: &Result<Option<String>, String>) {
    set_app_error_kind("download", result);
}

/// For window tests: an app update waiting for a restart (`ready`) and what is known of the core.
#[cfg(test)]
pub(crate) fn set_for_test(ready: Option<String>, core: CoreInfo) {
    *READY.lock().unwrap() = ready;
    *CORE.lock().unwrap() = core;
}

/// The core the app runs, from its `server.status`, and a newer release waiting.
#[derive(Clone, Default, PartialEq, serde::Serialize)]
pub struct CoreInfo {
    pub version: Option<String>,
    /// A package manager that owns it (homebrew, nix, mise): never updated by the app.
    pub managed: Option<String>,
    pub ready: Option<String>,
    pub updating: bool,
    pub error: Option<String>,
}

static CORE: Mutex<CoreInfo> = Mutex::new(CoreInfo { version: None, managed: None, ready: None, updating: false, error: None });
/// When the last check succeeded (unix seconds); a failed check clears it.
static CHECKED: Mutex<Option<u64>> = Mutex::new(None);
/// A check has finished (well or not): before that the screen says "Not checked yet.".
static TRIED: AtomicBool = AtomicBool::new(false);
/// "Check now" wakes the checker early.
static WAKE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
/// The checker runs (a release, or pointed at a test server), and is looking right now.
static RUNNING: AtomicBool = AtomicBool::new(false);
static CHECKING: AtomicBool = AtomicBool::new(false);
/// "Check for updates automatically" (settings.json `check_updates`): when off,
/// only "Check now" looks.
static AUTO: AtomicBool = AtomicBool::new(true);

/// Whether updates are looked for, and the core's put in, without being asked.
pub fn automatic() -> bool {
    AUTO.load(Ordering::Relaxed)
}

/// On a first run the schedule waits until the welcome screen is dismissed, so
/// no check goes out before the person has seen the update setting. "Check now"
/// is never held.
static HELD: AtomicBool = AtomicBool::new(false);

pub fn hold_until_welcomed() {
    HELD.store(true, Ordering::Relaxed);
}

/// The welcome screen was dismissed (shared key `frame.welcomed`).
pub fn welcomed() {
    HELD.store(false, Ordering::Relaxed);
}

/// Whether the schedule may look: automatic checks are on and no welcome is pending.
fn scheduled(auto: bool, held: bool) -> bool {
    auto && !held
}

/// Turning automatic checks back on checks now, not at the next hour; setting
/// the value it already has does nothing.
pub fn set_auto(on: bool) {
    if !AUTO.swap(on, Ordering::Relaxed) && on {
        wake();
    }
}

fn wake() {
    *WAKE.0.lock().unwrap() = true;
    WAKE.1.notify_all();
}

/// Whether the background checker looks this round: on its schedule only when
/// automatic checks are on; always when the person asked.
fn due(auto: bool, asked: bool) -> bool {
    auto || asked
}

pub fn core() -> CoreInfo {
    CORE.lock().unwrap().clone()
}

/// What the connected core says about itself (on connect and every reconnect).
pub fn set_core(version: Option<String>, managed: Option<String>) {
    let mut c = CORE.lock().unwrap();
    if let (Some(have), Some(ready)) = (&version, &c.ready)
        && !newer(ready, have)
    {
        c.ready = None;
        c.error = None;
    }
    c.version = version;
    c.managed = managed;
    if c.managed.is_some() {
        c.error = None;
    }
}

fn checks_app() -> Option<PathBuf> {
    root().filter(|_| checks_core())
}

/// A release build checks the core; a source build only when pointed at a test release server.
fn checks_core() -> bool {
    option_env!("H0X_ADE_RELEASE").is_some() || env_url("H0X_ADE_RELEASES_URL").is_some()
}

/// Everything `status` reads that can change while the app runs: the poll
/// rebuilds the status only when this moves.
pub type StatusKey = (Option<String>, CoreInfo, Option<u64>, bool, bool, u64, Option<String>, Option<&'static str>);

pub fn status_key() -> StatusKey {
    (
        ready(),
        core(),
        *CHECKED.lock().unwrap(),
        RUNNING.load(Ordering::Relaxed),
        CHECKING.load(Ordering::Relaxed),
        crate::update_notes::generation(),
        app_error(),
        app_error_kind(),
    )
}

/// For the settings screen: both programs, what's waiting, when we last looked.
pub fn status() -> serde_json::Value {
    serde_json::json!({
        "app": { "version": env!("CARGO_PKG_VERSION"), "ready": ready(), "updates": checks_app().is_some(), "error": app_error(), "error_kind": app_error_kind() },
        "notes": crate::update_notes::notes(ready().as_deref()),
        "core": core(),
        "checked": *CHECKED.lock().unwrap(),
        "tried": TRIED.load(Ordering::Relaxed),
        "checks": RUNNING.load(Ordering::Relaxed),
        "checking": CHECKING.load(Ordering::Relaxed),
    })
}

pub fn check_now() {
    if RUNNING.load(Ordering::Relaxed) {
        CHECKING.store(true, Ordering::Relaxed);
    }
    wake();
}

/// Waits; true when "Check now" cut it short.
fn sleep(d: Duration) -> bool {
    let woken = WAKE.0.lock().unwrap();
    let (mut woken, _) = WAKE.1.wait_timeout_while(woken, d, |w| !*w).unwrap();
    std::mem::take(&mut *woken)
}

/// Starts checking in the background: the app if it's an installed release, the core too.
pub fn start() {
    let app = checks_app();
    let core = checks_core();
    if app.is_none() && !core {
        tracing::info!("a build from source: no updates");
        return;
    }
    RUNNING.store(true, Ordering::Relaxed);
    CHECKING.store(true, Ordering::Relaxed);
    if core {
        std::thread::spawn(apply_when_idle);
    }
    std::thread::spawn(move || {
        let mut asked = sleep(Duration::from_secs(10));
        loop {
            if !due(scheduled(AUTO.load(Ordering::Relaxed), HELD.load(Ordering::Relaxed)), asked) {
                CHECKING.store(false, Ordering::Relaxed);
                // Held for the welcome: look again soon, so the first check follows its dismissal.
                asked = sleep(if HELD.load(Ordering::Relaxed) { Duration::from_secs(5) } else { EVERY });
                continue;
            }
            CHECKING.store(true, Ordering::Relaxed);
            let mut wait = EVERY;
            let mut succeeded = true;
            if let Some(root) = &app
                && may_swap(root)
            {
                let (checked, kind) = check(root);
                set_app_error_kind(kind, &checked);
                match checked {
                    Ok(found) => {
                        crate::events::update_checked("app");
                        if let Some(version) = found {
                            if READY.lock().unwrap().as_deref() != Some(&version) {
                                crate::events::update_downloaded("app", &version);
                            }
                            *READY.lock().unwrap() = Some(version);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("update check: {e}");
                        report_failure("update_failed", "check", &e);
                        wait = RETRY;
                        succeeded = false;
                    }
                }
            }
            if core {
                match check_core() {
                    Ok(()) => crate::events::update_checked("core"),
                    Err(e) => {
                        tracing::warn!("core update check: {e}");
                        report_failure("core_update_failed", "check", &e);
                        wait = RETRY;
                        succeeded = false;
                    }
                }
                // Its problems are reported on their own; they never move the app and core status.
                let _ = check_runtime();
            }
            let now = unix_now();
            note_checked(succeeded, now);
            CHECKING.store(false, Ordering::Relaxed);
            asked = sleep(wait);
        }
    });
}

/// A newer core or runtime waits until no agent has worked for two minutes, then goes in.
/// Automatic checks off: nothing goes in on its own.
fn apply_when_idle() {
    loop {
        std::thread::sleep(Duration::from_secs(30));
        if !AUTO.load(Ordering::Relaxed) || !idle(LAST_WORKING.load(Ordering::Relaxed), unix_now()) {
            continue;
        }
        if core_waiting(&core()) {
            update_core();
        }
        update_runtime();
    }
}

/// A newer core is ready, nobody else owns it, none is going in and the last try didn't fail
/// (a failed one is tried again by hand).
fn core_waiting(core: &CoreInfo) -> bool {
    core.ready.is_some() && core.managed.is_none() && !core.updating && core.error.is_none()
}

fn checked_at(succeeded: bool, now: u64) -> Option<u64> {
    succeeded.then_some(now)
}

/// A check finished: when it succeeded (a failure clears that), and that one has run.
fn note_checked(succeeded: bool, now: u64) {
    *CHECKED.lock().unwrap() = checked_at(succeeded, now);
    TRIED.store(true, Ordering::Relaxed);
}

/// Looks for a newer core of this app's generation.
fn check_core() -> Result<(), String> {
    let have = CORE.lock().unwrap().version.clone();
    let Some(have) = have else { return Ok(()) };
    let latest = latest_core()?;
    let same = latest.generation == Some(crate::core_link::GENERATION);
    let ready = (same && newer(&latest.version, &have)).then_some(latest.version);
    let mut c = CORE.lock().unwrap();
    // A failure belongs to the version it was for: another one is tried.
    if c.ready != ready {
        c.ready = ready;
        c.error = None;
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct CoreRelease {
    version: String,
    generation: Option<u64>,
}

fn latest_core() -> Result<CoreRelease, String> {
    first_ok(&core_sources(), |releases| {
        let text = curl_text(&format!("{releases}/latest/download/latest.json"))?;
        serde_json::from_str(&text).map_err(|e| format!("core latest.json: {e}"))
    })
}

/// The runtime (`h0x` on PATH) and its newer release, waiting for the idle gate.
struct RuntimeInfo {
    ready: Option<String>,
    /// The `h0x` that was checked: the one an update runs.
    bin: Option<PathBuf>,
    /// A version whose update failed: not tried again until a newer one is out.
    failed: Option<String>,
    updating: bool,
}

static RUNTIME: Mutex<RuntimeInfo> = Mutex::new(RuntimeInfo { ready: None, bin: None, failed: None, updating: false });

/// What the runtime's own `h0x update --yes --json` prints, and how to find it. Not installed,
/// or owned by a package manager: left alone.
mod runtime {
    use std::ffi::OsStr;
    use crate::core_bin::{CORE_LIMIT, KEEP, VERSION_LIMIT, took_too_long};
    use std::path::{Path, PathBuf};

    /// The one JSON line `h0x update --yes --json` prints.
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    pub struct Update {
        pub updated: bool,
        pub to: Option<String>,
        pub rolled_back: bool,
        pub error: Option<serde_json::Value>,
    }

    impl Update {
        /// Whether it failed, and whether the old runtime was put back.
        pub fn failure(&self) -> Option<(bool, String)> {
            let text = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), str::to_owned);
            match (&self.error, self.rolled_back) {
                (Some(e), rolled_back) => Some((rolled_back, text(e))),
                (None, true) => Some((true, "rolled back".into())),
                (None, false) => None,
            }
        }
    }

    /// The last stdout line that is a JSON object (lines after it, such as warnings, are skipped).
    pub fn parse(stdout: &[u8]) -> Result<Update, String> {
        let text = String::from_utf8_lossy(stdout);
        if text.trim().is_empty() {
            return Err("h0x update printed nothing".into());
        }
        text.lines()
            .rev()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok().filter(serde_json::Value::is_object))
            .find_map(|value| serde_json::from_value(value).ok())
            .ok_or_else(|| "h0x update: unreadable reply".to_owned())
    }

    pub fn run(bin: &Path) -> Result<Update, String> {
        let mut command = crate::spawn::command(bin);
        // Started from an h0x pane, the app inherits H0X_ENV and h0x would refuse the update.
        command.args(["update", "--yes", "--json"]).env_remove("H0X_ENV");
        let out = crate::spawn::output_within(&mut command, CORE_LIMIT, KEEP)
            .map_err(|e| format!("cannot run h0x update: {e}"))?
            .ok_or_else(|| took_too_long("The runtime update"))?;
        // A failure keeps the end of what h0x said, as one line.
        let said = crate::analytics::one_line(&String::from_utf8_lossy(&out.stderr), usize::MAX);
        // unmanaged() reads this text, so that refusal is kept whole.
        let kept = if unmanaged(&said) { usize::MAX } else { 300 };
        let tail: String = said.chars().skip(said.chars().count().saturating_sub(kept)).collect();
        let mut update = parse(&out.stdout).map_err(|e| format!("{e} {tail}").trim().to_owned())?;
        if let Some((_, error)) = update.failure()
            && !tail.is_empty()
        {
            update.error = Some(format!("{error}: {tail}").into());
        }
        Ok(update)
    }

    pub fn program() -> &'static str {
        if cfg!(windows) { "h0x.exe" } else { "h0x" }
    }

    /// The install folders a runtime may sit beside: the app's, the core's.
    fn installs() -> Vec<PathBuf> {
        super::root().into_iter().chain(crate::core_bin::path().parent().map(Path::to_path_buf)).collect()
    }

    /// `bin` is the `runtime/h0x` beside one of `installs`: hand-placed with the app, so the app
    /// keeps it up to date (a runtime under `~/.h0x/packages` or on another PATH entry is not).
    pub fn sibling(bin: &Path, installs: &[&Path]) -> bool {
        installs.iter().filter_map(|dir| dir.parent()).any(|parent| same_key(&parent.join("runtime").join(program())) == same_key(bin))
    }

    /// `bin` is beside this app or its core.
    pub fn beside_app(bin: &Path) -> bool {
        let installs = installs();
        sibling(bin, &installs.iter().map(PathBuf::as_path).collect::<Vec<_>>())
    }

    /// Where the replaced runtime is kept: `h0x.previous(.exe)` beside `bin`.
    pub fn previous(bin: &Path) -> PathBuf {
        bin.with_file_name(format!("h0x.previous{}", std::env::consts::EXE_SUFFIX))
    }

    /// A file held by a running program: Windows sharing or lock violation, Unix busy. No other
    /// error means "in use".
    pub fn in_use(e: &std::io::Error) -> bool {
        if cfg!(windows) { matches!(e.raw_os_error(), Some(32 | 33)) } else { matches!(e.raw_os_error(), Some(16 | 26)) }
    }

    /// The runtime's refusal to update a copy its installer did not put there.
    pub fn unmanaged(error: &str) -> bool {
        error.contains("is not managed by the h0x installer")
    }

    /// The latest release in a runtime `latest.json`: its version, the asset for `target`
    /// (`windows-x86_64`) and that asset's checksum.
    pub struct Asset {
        pub version: String,
        pub url: String,
        pub sha: String,
    }

    pub fn asset(manifest: &str, target: &str) -> Result<Asset, String> {
        let value: serde_json::Value = serde_json::from_str(manifest).map_err(|e| format!("runtime latest.json: {e}"))?;
        let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
        match (text(&value["version"]), text(&value["assets"][target]), text(&value["sha256"][target])) {
            (Some(version), Some(url), Some(sha)) => Ok(Asset { version, url, sha }),
            _ => Err(format!("runtime latest.json: no {target} release")),
        }
    }

    /// Where a runtime may be, best first: `runtime/h0x` beside each given install folder (the
    /// app's, the core's) unless another account made it, then every absolute PATH entry holding
    /// `h0x`. Files only.
    pub fn candidates(path: &OsStr, installs: &[&Path]) -> Vec<PathBuf> {
        let beside = installs.iter().filter(|dir| dir.is_absolute()).filter_map(|dir| Some(dir.parent()?.join("runtime")))
            .filter(|dir| super::ours(dir) && super::ours(&dir.join(program())));
        let on_path = std::env::split_paths(path).filter(|dir| dir.is_absolute());
        let mut found: Vec<PathBuf> = Vec::new();
        for bin in beside.chain(on_path).map(|dir| dir.join(program())).filter(|bin| bin.is_file()) {
            if !found.iter().any(|seen| same_key(seen) == same_key(&bin)) {
                found.push(bin);
            }
        }
        found
    }

    /// The first candidate that is a HyperOx runtime (`--version` says `h0x X.Y.Z`); a foreign
    /// `h0x` earlier on PATH is skipped without a word.
    pub fn find() -> Option<PathBuf> {
        let installs = installs();
        let installs: Vec<&Path> = installs.iter().map(PathBuf::as_path).collect();
        candidates(&std::env::var_os("PATH").unwrap_or_default(), &installs).into_iter().find(|bin| version(bin).is_some())
    }

    /// A nix profile or store path: nix owns that runtime.
    pub fn managed(bin: &Path) -> bool {
        let nix = |p: &Path| {
            let p = p.to_string_lossy().replace('\\', "/");
            ["/nix/store/", "/.nix-profile/", "/etc/profiles/", "/run/current-system/"].iter().any(|marker| p.contains(marker))
        };
        nix(bin) || std::fs::canonicalize(bin).is_ok_and(|real| nix(&real))
    }

    /// `X.Y.Z` from `h0x X.Y.Z`.
    pub fn version_in(text: &str) -> Option<String> {
        let word = text.trim().strip_prefix("h0x ")?.split_whitespace().next()?;
        let (core, _) = word.split_once(['-', '+']).unwrap_or((word, ""));
        let numbers: Vec<&str> = core.split('.').collect();
        let digits = |n: &&str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        (numbers.len() == 3 && numbers.iter().all(digits)).then(|| word.to_owned())
    }

    /// A path as a comparison key: no `\\?\` prefix, and no case on Windows.
    pub fn same_key(path: &Path) -> String {
        let (text, _) = super::unverbatim(path);
        if cfg!(windows) { text.replace('/', "\\").to_lowercase() } else { text }
    }

    pub fn version(bin: &Path) -> Option<String> {
        let out = crate::spawn::output_within(crate::spawn::command(bin).arg("--version"), VERSION_LIMIT, KEEP).ok()??;
        out.status.success().then(|| version_in(&String::from_utf8_lossy(&out.stdout))).flatten()
    }

    pub fn latest_version(manifest: &str) -> Result<String, String> {
        let value: serde_json::Value = serde_json::from_str(manifest).map_err(|e| format!("runtime latest.json: {e}"))?;
        value["version"].as_str().map(str::to_owned).ok_or_else(|| "runtime latest.json: no version".into())
    }
}

/// Looks for a newer runtime; nothing to do when none is installed.
fn check_runtime() -> Result<(), String> {
    check_runtime_of(runtime::find())
}

/// Problems already reported in this run (runtime path and error text): each is reported once,
/// not at every hourly check.
static RUNTIME_REPORTED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn first_report(key: String) -> bool {
    let mut seen = RUNTIME_REPORTED.lock().unwrap();
    if seen.contains(&key) {
        return false;
    }
    if seen.len() >= 20 {
        seen.clear();
    }
    seen.push(key);
    true
}

/// Never an error for the caller: a runtime problem is reported (once) and logged, and leaves
/// the app and core check status alone.
fn check_runtime_of(bin: Option<PathBuf>) -> Result<(), String> {
    let Some(bin) = bin.filter(|bin| !runtime::managed(bin)) else {
        let mut r = RUNTIME.lock().unwrap();
        r.ready = None;
        r.bin = None;
        return Ok(());
    };
    match latest_runtime_for(&bin) {
        Ok(latest) => {
            crate::events::update_checked("runtime");
            let mut r = RUNTIME.lock().unwrap();
            r.ready = latest.filter(|v| r.failed.as_deref() != Some(v.as_str()));
            r.bin = r.ready.is_some().then_some(bin);
        }
        Err(e) => {
            tracing::warn!("runtime update check: {e}");
            if first_report(format!("{}: {e}", bin.display())) {
                report_failure("runtime_update_failed", "check", &e);
            }
        }
    }
    Ok(())
}

/// The release version of the runtime at `bin`, when it is newer than the one installed.
fn latest_runtime_for(bin: &Path) -> Result<Option<String>, String> {
    let have = runtime::version(bin).ok_or("h0x --version doesn't run")?;
    let latest = first_ok(&runtime_sources(), |releases| runtime::latest_version(&curl_text(&format!("{releases}/latest/download/latest.json"))?))?;
    Ok(newer(&latest, &have).then_some(latest))
}

/// How a runtime update ended.
#[derive(Debug, PartialEq)]
enum Ended {
    /// Now at this version (`None`: the runtime did not say).
    Updated(Option<String>),
    /// Nothing to do: already current, deferred, or not ours to update.
    Current,
    /// The runtime is in use: nothing changed, try again on the next idle round.
    Busy,
    Failed(String),
    /// The new runtime failed, the old one was put back.
    RolledBack(String),
}

/// What `h0x update --yes --json` came to. A runtime its installer does not manage (a hand-placed
/// copy) refuses, and is left to the app's own update beside it: no failure.
fn ended(result: Result<runtime::Update, String>) -> Ended {
    match result {
        Err(e) if runtime::unmanaged(&e) => Ended::Current,
        Err(e) => Ended::Failed(e),
        Ok(update) => match update.failure() {
            Some((_, e)) if runtime::unmanaged(&e) => Ended::Current,
            Some((true, e)) => Ended::RolledBack(e),
            Some((false, e)) => Ended::Failed(e),
            None if update.updated => Ended::Updated(update.to),
            None => Ended::Current,
        },
    }
}

/// Where a runtime download is written: a fixed name in `work`, never one taken from the URL.
fn asset_file(work: &Path) -> PathBuf {
    work.join("asset.bin")
}

/// Downloads the runtime release `asset` (checked: checksum and release signature) into `work`
/// and returns the `h0x` executable in it (on Windows `COMPANIONS` are beside it).
fn unpack_runtime(asset: &runtime::Asset, work: &Path) -> Result<PathBuf, String> {
    let bytes = download(&asset.url, &asset_file(work), DOWNLOAD_LIMIT)?;
    if sha256(&bytes) != asset.sha.to_ascii_lowercase() {
        return Err("the download is damaged (checksum mismatch)".into());
    }
    let exe = work.join(runtime::program());
    if cfg!(windows) {
        // A zip with h0x.exe, conpty/ and THIRD-PARTY-NOTICES/.
        let home = crate::mods::ensure_app_dir().map_err(|e| format!("{}: {e}", crate::mods::app_dir().display()))?;
        let (sealed_dir, sealed) = seal(&home, &bytes, "h0x.zip")?;
        // No path goes to tar: Windows' reads its arguments in the ANSI code page, which
        // may lack letters of the user's name. The file itself is its input (a zip is
        // read by seeking, so not through a pipe).
        let extracted = std::fs::File::open(&sealed)
            .map_err(|e| format!("{}: {e}", sealed.display()))
            .and_then(|zip| run_reading(crate::spawn::command(system("tar")).current_dir(work).args(["-xf", "-"]), zip.into()));
        let _ = std::fs::remove_dir_all(&sealed_dir);
        extracted?;
    } else {
        std::fs::write(&exe, &bytes).map_err(|e| format!("{}: {e}", exe.display()))?;
        #[cfg(unix)]
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
    }
    exe.is_file().then_some(exe).ok_or_else(|| "the download holds no h0x".to_owned())
}

/// What ships beside `h0x.exe` in the Windows release zip: the ConPTY files a runtime is built
/// against and the notices. They are replaced together with it.
const COMPANIONS: [&str; 2] = ["conpty", "THIRD-PARTY-NOTICES"];

/// Puts `staged` in place of `bin`, and the `COMPANIONS` found beside `staged` in place of
/// those beside `bin` (added if missing), keeping each replaced one as `<name>.previous`.
/// `version_of` is what the new `bin` then reports; anything but `version` puts everything back.
/// `mv` renames (it fails while a running h0x or terminal holds the file: then nothing has
/// changed and it is `Busy`).
fn swap_runtime(bin: &Path, staged: &Path, version: &str, version_of: impl Fn(&Path) -> Option<String>, mv: impl Fn(&Path, &Path) -> std::io::Result<()>) -> Ended {
    let (from, to) = (staged.parent().unwrap_or(Path::new("")), bin.parent().unwrap_or(Path::new("")));
    let moving: Vec<&str> = COMPANIONS.iter().copied().filter(|name| from.join(name).is_dir()).collect();
    let old = |name: &str| to.join(format!("{name}.previous"));
    let previous = runtime::previous(bin);
    let remove = |path: &Path| match if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) } {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    // Puts back what `asided` moved away and takes out what `placed` brought in.
    let restore = |asided: &[&str], placed: &[&str]| {
        for name in placed {
            let _ = std::fs::remove_dir_all(to.join(name));
        }
        for name in asided {
            let _ = mv(&old(name), &to.join(name));
        }
        let _ = std::fs::remove_file(bin);
        mv(&previous, bin)
    };
    // A copy in use (Windows: sharing or lock violation) cannot be removed or moved: wait. Any
    // other error is a failure.
    let stuck = |e: std::io::Error, what: &Path| if runtime::in_use(&e) { Ended::Busy } else { Ended::Failed(format!("{}: {e}", what.display())) };
    for path in moving.iter().map(|name| old(name)).chain([previous.clone()]) {
        if let Err(e) = remove(&path) {
            return stuck(e, &path);
        }
    }
    if let Err(e) = mv(bin, &previous) {
        return stuck(e, bin);
    }
    let mut asided = Vec::new();
    for name in &moving {
        if to.join(name).exists() {
            if let Err(e) = mv(&to.join(name), &old(name)) {
                let _ = restore(&asided, &[]);
                return stuck(e, &to.join(name));
            }
            asided.push(*name);
        }
    }
    let mut placed = Vec::new();
    let put = mv(staged, bin).and_then(|()| moving.iter().try_for_each(|name| mv(&from.join(name), &to.join(name)).map(|()| placed.push(*name))));
    if let Err(e) = put {
        let _ = restore(&asided, &placed);
        return Ended::Failed(format!("cannot put the new runtime in place: {e}"));
    }
    if version_of(bin).as_deref().map(bare) == Some(bare(version)) {
        return Ended::Updated(Some(version.to_owned()));
    }
    match restore(&asided, &placed) {
        Ok(()) => Ended::RolledBack(format!("the new runtime doesn't run as {version}")),
        Err(e) => Ended::Failed(format!("the new runtime doesn't run as {version}, and the previous one is not back: {e}")),
    }
}

/// Updates the runtime beside the app itself: the newest signed release for this OS, kept
/// only if it runs as that version.
fn update_beside(bin: &Path) -> Ended {
    let asset = match first_ok(&runtime_sources(), |releases| runtime::asset(&curl_text(&format!("{releases}/latest/download/latest.json"))?, &target())) {
        Ok(asset) => asset,
        Err(e) => return Ended::Failed(e),
    };
    let Some(have) = runtime::version(bin) else { return Ended::Failed("h0x --version doesn't run".into()) };
    if !newer(&asset.version, &have) {
        return Ended::Current;
    }
    let work = bin.with_file_name("h0x.download");
    // A leftover of a crashed run: a folder, or a file.
    let cleared = if work.is_dir() { std::fs::remove_dir_all(&work) } else { std::fs::remove_file(&work) };
    if let Err(e) = cleared.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
        return Ended::Failed(format!("{}: {e}", work.display()));
    }
    let ended = std::fs::create_dir_all(&work)
        .map_err(|e| format!("{}: {e}", work.display()))
        .and_then(|()| unpack_runtime(&asset, &work))
        .and_then(|staged| match runtime::version(&staged) {
            Some(v) if bare(&v) == bare(&asset.version) => Ok(staged),
            _ => Err(format!("the download doesn't run as {}", asset.version)),
        });
    let ended = match ended {
        Ok(staged) => swap_runtime(bin, &staged, &asset.version, runtime::version, |a, b| std::fs::rename(a, b)),
        Err(e) => Ended::Failed(e),
    };
    let _ = std::fs::remove_dir_all(&work);
    ended
}

/// The runtime update, in the background, for a newer runtime found by the check: the app's
/// own for a runtime beside it, else `h0x update --yes --json`.
fn update_runtime() {
    let (version, bin) = {
        let mut r = RUNTIME.lock().unwrap();
        if r.updating {
            return;
        }
        let (Some(version), Some(bin)) = (r.ready.take(), r.bin.take()) else { return };
        // A package manager may have taken it over since the check.
        if runtime::managed(&bin) {
            return;
        }
        r.updating = true;
        (version, bin)
    };
    std::thread::spawn(move || {
        let from = runtime::version(&bin).unwrap_or_default();
        let started = unix_now();
        let result = if runtime::beside_app(&bin) { update_beside(&bin) } else { ended(runtime::run(&bin)) };
        // Asked before the lock: it can take as long as a download's time limit.
        let unheard = matches!(result, Ended::Failed(_)) && offline(&runtime_sources());
        let mut r = RUNTIME.lock().unwrap();
        r.updating = false;
        match result {
            Ended::Busy => {
                r.ready = Some(version);
                r.bin = Some(bin);
            }
            Ended::Failed(error) => {
                r.failed = Some(version);
                let sent = !unheard && report_failure("runtime_update_failed", "update", &error);
                notify("error", told("Runtime update failed. A report was sent.".into(), sent));
            }
            Ended::RolledBack(error) => {
                r.failed = Some(version.clone());
                let sent = report_failure("runtime_update_failed", "rollback", &error);
                crate::events::update_rolled_back("runtime", known(Some(from.as_str())), &version);
                notify("error", told(rolled_back_text("Runtime", &version, &from), sent));
            }
            Ended::Updated(to) => {
                let to = to.unwrap_or(version);
                crate::events::update_applied("runtime", known(Some(from.as_str())), &to, unix_now().saturating_sub(started));
                notify("success", format!("Runtime updated to {to}"));
            }
            // Deferred, or nothing to do: the next check looks again.
            Ended::Current => {}
        }
    });
}

fn after_update_target<'a>(have: &str, latest: Option<&'a CoreRelease>, generation: u64, core_min: &'a str) -> &'a str {
    match latest {
        Some(latest) if latest.generation == Some(generation) && newer(&latest.version, have) => &latest.version,
        _ => core_min,
    }
}

/// Once per core version.
pub(crate) fn phone_is_old(version: &str) {
    if State::change(|state| state.old_told.replace(version.into()).as_deref() != Some(version)) {
        let action = serde_json::json!({ "name": "app.settings", "args": { "section": "remote" } });
        NOTICES.lock().unwrap().push(Notice { level: "info", text: "Phone access still runs the old version. Restart it.".into(), action: Some(action) });
    }
}

/// `h0x-core update` (terminals keep running; the app reconnects when the core restarts).
pub fn update_core() {
    {
        let mut c = CORE.lock().unwrap();
        if c.updating || c.managed.is_some() {
            return;
        }
        c.updating = true;
        c.error = None;
    }
    std::thread::spawn(|| {
        let (from, target) = {
            let c = CORE.lock().unwrap();
            (c.version.clone(), c.ready.clone())
        };
        let started = unix_now();
        let result = crate::core_bin::update_detailed(None);
        let unheard = matches!(&result, Err(e) if !e.rolled_back) && offline(&core_sources());
        // Asked before the lock: the window reads it while it draws.
        let said = result.is_ok().then(|| crate::core_bin::version(&crate::core_bin::path())).flatten();
        let mut c = CORE.lock().unwrap();
        c.updating = false;
        match result {
            Ok(_) => {
                // The core that runs now, else the release it was offered; else unknown.
                let now = said.map(|v| v.trim_start_matches("h0x-core ").to_owned()).or(target);
                crate::events::update_applied("core", known(from.as_deref()), known(now.as_deref()), unix_now().saturating_sub(started));
                notify("success", now.as_deref().map_or_else(|| "Core updated".to_owned(), |v| format!("Core updated to {v}")));
                if now.is_some() {
                    c.version = now;
                }
                c.ready = None;
                // A new link: the old one died with the old core.
                std::thread::spawn(|| crate::core_link::Core::connect().map(crate::phone::tell_old));
            }
            Err(e) => {
                if e.rolled_back {
                    let sent = report_failure("core_update_failed", "rollback", &e.message);
                    crate::events::update_rolled_back("core", known(from.as_deref()), known(target.as_deref()));
                    notify("error", told(rolled_back_text("Core", target.as_deref().unwrap_or(""), from.as_deref().unwrap_or("")), sent));
                } else if !unheard {
                    report_failure("core_update_failed", "update", &e.message);
                }
                c.error = Some(e.message);
            }
        }
    });
}

/// `h0x-core update` for the setup screen, on the caller's thread, holding the background updater off
/// (`update_core`, and its retry after a failure). One already running is waited for, not doubled.
pub fn update_core_now() -> Result<(), String> {
    let mut c = CORE.lock().unwrap();
    if c.updating {
        drop(c);
        while core().updating {
            std::thread::sleep(Duration::from_millis(200));
        }
        core().error.map_or(Ok(()), Err)?;
    } else {
        c.updating = true;
        c.error = None;
        drop(c);
        let result = crate::core_bin::update();
        let now = result.is_ok().then(|| crate::core_bin::version(&crate::core_bin::path())).flatten();
        let mut c = CORE.lock().unwrap();
        c.updating = false;
        if let Err(e) = result {
            crate::analytics::report("core_update_failed", "update", &e);
            c.error = Some(e.clone());
            return Err(e);
        }
        if let Some(now) = now {
            c.version = Some(now.trim_start_matches("h0x-core ").to_owned());
        }
        c.ready = None;
    }
    core_brought_up_to_date();
    Ok(())
}

/// An empty `to` or `from` (not known) is left out of the text.
fn rolled_back_text(part: &str, to: &str, from: &str) -> String {
    let to = if to.is_empty() { String::new() } else { format!(" to {to}") };
    let from = if from.is_empty() { String::new() } else { format!(" to {from}") };
    format!("{part} update{to} failed, Hyper-0x ADE went back{from}. A report was sent.")
}

/// A version for an event: `unknown` when it isn't.
fn known(version: Option<&str>) -> &str {
    version.filter(|v| !v.is_empty()).unwrap_or("unknown")
}

/// Downloads the latest release if it's newer. Ok(Some): a version is ready.
/// With the kind of the error that is returned ("check" or "download", see `check_inner`).
fn check(root: &Path) -> (Result<Option<String>, String>, &'static str) {
    let mut first_kind = None;
    let result = first_ok(&releases(), |source| {
        check_inner(root, source).map_err(|(kind, e)| {
            first_kind.get_or_insert(kind);
            e
        })
    });
    (result, first_kind.unwrap_or("download"))
}

#[cfg(test)]
fn check_from(root: &Path, releases: &str) -> Result<Option<String>, String> {
    check_inner(root, releases).map_err(|(_, e)| e)
}

/// The download from one release site, with the error's kind: "check" when the manifest couldn't be fetched or read
/// (nothing was downloaded), "download" for anything after.
fn check_inner(root: &Path, releases: &str) -> Result<Option<String>, (&'static str, String)> {
    let path = "latest/download/latest.json";
    let manifest = curl_text(&format!("{releases}/{path}"))
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).map_err(|e| format!("{path}: {e}")))
        .and_then(|manifest| if manifest["version"].is_string() { Ok(manifest) } else { Err(format!("{path}: no version")) })
        .map_err(|e| ("check", e))?;
    download_update(root, releases, &manifest).map_err(|e| ("download", e))
}

fn download_update(root: &Path, releases: &str, manifest: &serde_json::Value) -> Result<Option<String>, String> {
    let version = manifest["version"].as_str().unwrap_or_default();
    if !newer(version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    if State::load().skips(version) {
        tracing::info!("update: {version} failed to start twice here; waiting for a newer release");
        return Ok(None);
    }
    // Notes are optional: a missing feed must never hold up the update.
    if !crate::update_notes::has(version)
        && let Ok(text) = curl_text(&format!("{releases}/download/v{version}/changelog.md"))
    {
        crate::update_notes::cache(&text);
    }
    let staged = beside(root, ".new");
    if staged_version(root).as_deref() == Some(version) {
        return Ok(Some(version.to_owned()));
    }
    let entry = &manifest["targets"][target()];
    let (Some(url), Some(sha)) = (entry["url"].as_str(), entry["sha256"].as_str()) else {
        return Ok(None);
    };
    tracing::info!("downloading Hyper-0x ADE {version}");
    let work = beside(root, ".download");
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    // One that was there and could not be removed.
    if !ours(&work) {
        return Err(format!("{}: another account made this folder", work.display()));
    }
    let result = ensure_space(&work, version).and_then(|()| unpack(url, sha, &work)).and_then(|unpacked| {
        if version_of(&unpacked).as_deref() != Some(version) {
            return Err(format!("the download doesn't run as {version}"));
        }
        let _ = std::fs::remove_file(beside(root, ".new.json"));
        let _ = std::fs::remove_dir_all(&staged);
        std::fs::rename(&unpacked, &staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        // Outside the bundle: writing a receipt must not change its signature.
        std::fs::write(beside(root, ".new.json"), serde_json::json!({ "version": version }).to_string()).map_err(|e| e.to_string())
    });
    let _ = std::fs::remove_dir_all(&work);
    result.map(|()| Some(version.to_owned()))
}

/// What a download needs on its volume when the release doesn't say how big it is. The packed
/// app is a few hundred MB at most, and the tarball and the unpacked app are on disk
/// at once; 600 MB covers that with room to spare.
const SPACE_FLOOR: u64 = 600 * 1024 * 1024;

/// Free bytes for this user on the volume holding `dir` (an existing folder); None if unknown.
#[cfg(windows)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free = 0u64;
    // SAFETY: `wide` is NUL-terminated and outlives the call; the other two outputs may be null.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
pub(crate) fn free_space(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `stat` is a valid out value.
    let ok = unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0;
    ok.then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// How the volume of `dir` reads in a message: the drive ("G:") on Windows, else the top folder
/// ("/home"), which names the mount well enough without reading the mount table.
pub(crate) fn volume_label(dir: &Path) -> String {
    // The install root is canonical, so on Windows it starts `\\?\`.
    let (text, _) = unverbatim(dir);
    let b = text.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return text[..2].to_ascii_uppercase();
    }
    if let Some(rest) = text.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|p| !p.is_empty());
        if let (Some(server), Some(share)) = (parts.next(), parts.next()) {
            return format!(r"\\{server}\{share}");
        }
    }
    let top = text.trim_start_matches(['/', '\\']).split(['/', '\\']).next().unwrap_or("");
    format!("/{top}")
}

/// Whether `need` bytes fit in `free`; unknown free space never blocks.
fn space_ok(free: Option<u64>, need: u64) -> bool {
    free.is_none_or(|free| free >= need)
}

/// Err with a plain message when `free` is known and under `need`.
fn space_decision(free: Option<u64>, need: u64, volume: &str, version: &str) -> Result<(), String> {
    match free {
        Some(free) if !space_ok(Some(free), need) => {
            let mb = |n: u64| n / (1024 * 1024);
            Err(format!("not enough space on {volume} to download Hyper-0x ADE {version}: needs about {} MB, {} MB free", mb(need), mb(free)))
        }
        _ => Ok(()),
    }
}

fn ensure_space(work: &Path, version: &str) -> Result<(), String> {
    ensure_space_with(free_space(work), work, version)
}

fn ensure_space_with(free: Option<u64>, work: &Path, version: &str) -> Result<(), String> {
    space_decision(free, SPACE_FLOOR, &volume_label(work), version)
}

/// Downloads, checks and unpacks a release into `work`; returns the app inside.
fn unpack(url: &str, sha: &str, work: &Path) -> Result<PathBuf, String> {
    let tarball = work.join("app.tar.gz");
    let bytes = download(url, &tarball, DOWNLOAD_LIMIT)?;
    if sha256(&bytes) != sha.to_ascii_lowercase() {
        return Err("the download is damaged (checksum mismatch)".into());
    }
    // The checked bytes themselves go to tar, not a file it would open again. It runs
    // inside `work`: Windows' tar fails on a path with letters outside the ANSI code page.
    run_fed(crate::spawn::command(system("tar")).current_dir(work).args(["-xzf", "-"]), &bytes)?;
    let app = work.join(PACKED);
    if cfg!(target_os = "macos") {
        // Authority is absent at -dv, even for a Developer ID release.
        let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().map_err(|e| format!("codesign: {e}"))?;
        prepare_macos_bundle(&app, &signature)?;
    }
    Ok(app)
}

fn prepare_macos_bundle(app: &Path, signature: &std::process::Output) -> Result<(), String> {
    if release_signature(signature.status.success(), &String::from_utf8_lossy(&signature.stderr))? {
        run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(app))?;
    } else {
        // Only known dev builds may change the plist and lose their signature.
        let home = std::env::var("HOME").unwrap_or_default();
        let path = format!("{home}/.local/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin");
        let plist = app.join("Contents/Info.plist");
        run(Command::new("/usr/libexec/PlistBuddy").arg("-c").arg(format!("Add :LSEnvironment:PATH string {path}")).arg(&plist))?;
        run(Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(app))?;
    }
    Ok(())
}

fn release_signature(success: bool, signature: &str) -> Result<bool, String> {
    if success && signature.lines().any(|line| line.starts_with("Authority=Developer ID Application:")) {
        Ok(true)
    } else if (success && signature.lines().any(|line| line == "Signature=adhoc"))
        || (!success && signature.lines().any(|line| line.ends_with(": code object is not signed at all")))
    {
        Ok(false)
    } else {
        Err(format!("cannot determine app signature: {}", signature.trim()))
    }
}

/// curl and tar: on Windows its own (System32), since Git's tar, often first
/// on PATH, takes `C:\...` for a remote host.
pub fn system(name: &str) -> PathBuf {
    match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
        Some(root) => PathBuf::from(root).join("System32").join(format!("{name}.exe")),
        None => PathBuf::from(name),
    }
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for b in sha2::Sha256::digest(bytes) {
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

/// A release file's text, refused unless it is signed (see `signed`).
fn curl_text(url: &str) -> Result<String, String> {
    let bytes = fetch(url)?;
    signed(url, &bytes)?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// A trusted `url`'s body, giving up after 30 seconds.
fn fetch(url: &str) -> Result<Vec<u8>, String> {
    if !trusted_url(url) {
        return Err(untrusted(url));
    }
    let mut curl = crate::spawn::command(system("curl"));
    curl.args(["-fsSL", "--max-time", "30"]).args(curl_flags(url)).args(CURL_LANDED).arg(url);
    let out = curl.stdin(Stdio::null()).output().map_err(|e| format!("curl: {e}"))?;
    if !out.status.success() {
        return Err(format!("{url}: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(landed(&out.stdout)?.to_vec())
}

fn run(cmd: &mut Command) -> Result<(), String> {
    run_reading(cmd, Stdio::null())
}

/// `run`, with `input` as the program's standard input.
fn run_reading(cmd: &mut Command, input: Stdio) -> Result<(), String> {
    let out = cmd.stdin(input).output().map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{:?}: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// `run`, with `input` as the program's standard input.
fn run_fed(cmd: &mut Command, input: &[u8]) -> Result<(), String> {
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    let mut stdin = child.stdin.take();
    // Written beside the wait, so a program that says a lot cannot block the writer.
    let (fed, out) = std::thread::scope(|s| {
        let fed = s.spawn(move || stdin.as_mut().map_or(Ok(()), |pipe| std::io::Write::write_all(pipe, input)));
        let out = child.wait_with_output();
        (fed.join(), out)
    });
    let out = out.map_err(|e| format!("{:?}: {e}", cmd.get_program()))?;
    if !out.status.success() {
        return Err(format!("{:?}: {}", cmd.get_program(), String::from_utf8_lossy(&out.stderr).trim()));
    }
    // tar stops reading at the archive's end: a pipe it closed early is no fault of a run that succeeded.
    match fed {
        Ok(Err(e)) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(format!("{:?}: {e}", cmd.get_program())),
        _ => Ok(()),
    }
}

fn exe_in(app: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        app.join("Contents/MacOS/HyperOx")
    } else {
        app.join(format!("h0x-ade{}", std::env::consts::EXE_SUFFIX))
    }
}

/// What `h0x-ade --version` says in this folder or bundle (`0.2.0`).
fn version_of(app: &Path) -> Option<String> {
    let out = crate::spawn::output_within(crate::spawn::command(exe_in(app)).arg("--version"), crate::core_bin::VERSION_LIMIT, crate::core_bin::KEEP).ok()??;
    let text = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        return None;
    }
    text.trim().strip_prefix("h0x-ade ").map(str::to_owned)
}

/// `a` is a later version than `b` (semver: a release comes after its pre-releases,
/// pre-release parts compare one by one, numbers numerically and before words;
/// `+build` is ignored).
/// A version without its leading `v`.
fn bare(version: &str) -> &str {
    version.trim_start_matches('v')
}

pub(crate) fn newer(a: &str, b: &str) -> bool {
    use std::cmp::Ordering::{Equal, Greater, Less};
    fn parts(v: &str) -> (Vec<u64>, Option<&str>) {
        let v = bare(v);
        let v = v.split_once('+').map_or(v, |(v, _)| v);
        let (core, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        (core.split('.').map(|n| n.parse().unwrap_or(0)).collect(), pre)
    }
    fn pre_order(a: &str, b: &str) -> std::cmp::Ordering {
        let (mut x, mut y) = (a.split('.'), b.split('.'));
        loop {
            let order = match (x.next(), y.next()) {
                (None, None) => return Equal,
                (None, Some(_)) => return Less,
                (Some(_), None) => return Greater,
                (Some(p), Some(q)) => match (p.parse::<u64>(), q.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Less,
                    (Err(_), Ok(_)) => Greater,
                    (Err(_), Err(_)) => p.cmp(q),
                },
            };
            if order != Equal {
                return order;
            }
        }
    }
    let ((ca, pa), (cb, pb)) = (parts(a), parts(b));
    match ca.cmp(&cb) {
        Equal => match (pa, pb) {
            (None, Some(_)) => true,
            (Some(x), Some(y)) => pre_order(x, y) == Greater,
            _ => false,
        },
        o => o == Greater,
    }
}

/// Whether this account or an administrator made `path`. An update is not run, nor a runtime
/// beside the install, that another account could have put there.
#[cfg(unix)]
fn ours(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.uid() == 0 || meta.uid() == unsafe { libc::geteuid() })
}

#[cfg(windows)]
fn ours(path: &Path) -> bool {
    use windows_sys::Win32::Security::{IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid};
    let Some(mut sid) = owner(path) else { return false };
    let admin = |kind| !sid.is_empty() && unsafe { IsWellKnownSid(sid.as_mut_ptr().cast(), kind) } != 0;
    // This account is whoever owns the running program or the app home. That also holds on a
    // volume that stores no owners (all empty).
    [WinBuiltinAdministratorsSid, WinLocalSystemSid].into_iter().any(admin)
        || std::env::current_exe().ok().into_iter().chain([crate::mods::app_dir()]).any(|mine| owner(&mine).as_ref() == Some(&sid))
}

/// The owner's SID; empty where the volume stores none.
#[cfg(windows)]
fn owner(path: &Path) -> Option<Vec<u8>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::{GetFileSecurityW, GetLengthSid, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // Aligned, and room for a descriptor that holds only the largest SID.
    let mut descriptor = [0u64; 32];
    let (mut needed, mut sid, mut defaulted) = (0, std::ptr::null_mut(), 0);
    // SAFETY: `wide` is NUL-terminated, the size is that of `descriptor`, and `sid` points into it.
    unsafe {
        let pointer = descriptor.as_mut_ptr().cast();
        if GetFileSecurityW(wide.as_ptr(), OWNER_SECURITY_INFORMATION, pointer, size_of_val(&descriptor) as u32, &mut needed) == 0 || GetSecurityDescriptorOwner(pointer, &mut sid, &mut defaulted) == 0 {
            return None;
        }
        Some(if sid.is_null() { Vec::new() } else { std::slice::from_raw_parts(sid.cast::<u8>(), GetLengthSid(sid) as usize).to_vec() })
    }
}

/// A receipt is published only after the archive and its executable were verified.
/// Legacy stages without one are left for the normal checker to download again.
fn staged_version(root: &Path) -> Option<String> {
    let staged = beside(root, ".new");
    let receipt = beside(root, ".new.json");
    // Another account's stage is left as it is, and never run.
    if [&staged, &receipt, &exe_in(&staged)].into_iter().any(|path| path.symlink_metadata().is_ok() && !ours(path)) {
        tracing::warn!("update: another account made the staged update; not using it");
        return None;
    }
    let version = std::fs::read(&receipt).ok().and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value["version"].as_str().map(str::to_owned));
    let version = version?;
    if version_of(&staged).as_deref() != Some(&version) {
        tracing::warn!("update: staged executable does not match its verified manifest; discarding it");
        let _ = std::fs::remove_file(receipt);
        let _ = std::fs::remove_dir_all(staged);
        return None;
    }
    Some(version)
}

fn startup_target<'a>(running: &str, staged: Option<&'a str>, relaunched: Option<&str>) -> Option<&'a str> {
    if relaunched.is_some() {
        return None;
    }
    staged.filter(|version| newer(version, running))
}

/// Whether `path` is the folder the updater swaps or inside it (that folder is
/// `root()`, else this exe's own folder). A shell there blocks the swap on Windows.
pub(crate) fn inside_install(path: &Path) -> bool {
    let install = root().or_else(|| std::env::current_exe().ok()?.parent().map(Path::to_path_buf));
    install.is_some_and(|install| within(path, &install))
}

/// Drops the verbatim prefix (`\\?\C:\x` is `C:\x`, `\\?\UNC\s\x` is `\\s\x`);
/// true when the result is a network path.
fn unverbatim(p: &Path) -> (String, bool) {
    let s = p.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned(),
    };
    let unc = cfg!(windows) && (s.starts_with(r"\\") || s.starts_with("//"));
    (s, unc)
}

fn within(path: &Path, install: &Path) -> bool {
    /// The nearest existing ancestor resolved, the rest appended as written.
    fn resolved(p: &Path) -> PathBuf {
        let mut tail = Vec::new();
        let mut cur = p;
        loop {
            if let Ok(done) = cur.canonicalize() {
                return tail.iter().rev().fold(done, |acc, name| acc.join(name));
            }
            match (cur.parent(), cur.file_name()) {
                (Some(parent), Some(name)) => {
                    tail.push(name);
                    cur = parent;
                }
                _ => return p.to_path_buf(),
            }
        }
    }
    fn plain(p: &Path) -> PathBuf {
        let (s, unc) = unverbatim(p);
        // A network path is compared as written: resolving it can stall on a dead share.
        let s = if unc { s } else { unverbatim(&resolved(Path::new(&s))).0 };
        PathBuf::from(if cfg!(windows) { s.to_lowercase() } else { s })
    }
    !path.as_os_str().is_empty() && !install.as_os_str().is_empty() && plain(path).starts_with(plain(install))
}

/// Windows can't rename a folder that is a process's working directory, and a
/// launcher or shortcut may start the app in its own folder. Leave it before
/// the core and terminals inherit it, or no update could ever be put in place.
pub fn leave_install_folder() {
    if !cfg!(windows) {
        return;
    }
    let Ok(cwd) = std::env::current_dir() else { return };
    if inside_install(&cwd)
        && let Some(home) = std::env::home_dir()
        && let Err(e) = std::env::set_current_dir(&home)
    {
        tracing::warn!("update: cannot leave the install folder for {}: {e}", home.display());
    }
}

/// Set on the relaunch helper, so the app it starts does not take the helper's shell for a person's.
const RELAUNCHED: &str = "H0X_ADE_RELAUNCHED";

/// True when the relaunch helper started this process. Call once, first thing.
pub fn take_relaunched() -> bool {
    let relaunched = std::env::var_os(RELAUNCHED).is_some();
    if relaunched {
        // SAFETY: startup runs before any app threads. Do not leak the guard
        // into the core's environment and every terminal it later starts.
        unsafe { std::env::remove_var(RELAUNCHED) };
    }
    relaunched
}

/// An update swaps the whole install folder, which loses the Windows installer's
/// uninstaller (`unins*`): copy it back from `<install>.previous`. Before any
/// swap and before `started_ok`, which both delete that folder.
pub fn restore_uninstaller() {
    if cfg!(windows)
        && let Some(root) = root()
        && let Err(e) = copy_uninstaller(&beside(&root, ".previous"), &root)
    {
        tracing::warn!("update: cannot restore the uninstaller: {e}");
    }
}

/// Setup's own uninstaller files: `unins`, three digits, `.exe`, `.dat` or `.msg`.
fn uninstaller_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.strip_prefix("unins").and_then(|rest| rest.split_once('.')).is_some_and(|(number, end)| number.len() == 3 && number.bytes().all(|b| b.is_ascii_digit()) && ["exe", "dat", "msg"].contains(&end))
}

/// Copies Setup's uninstaller (`unins*.{dat,msg,exe}`) from `previous` into an `install` with no
/// `unins*.exe`. The exe goes last, so a copy that stops half way is tried again.
fn copy_uninstaller(previous: &Path, install: &Path) -> std::io::Result<()> {
    fn uninstaller(dir: &Path) -> std::io::Result<Vec<String>> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let Ok(name) = entry?.file_name().into_string() else { continue };
            if uninstaller_name(&name) {
                found.push(name);
            }
        }
        Ok(found)
    }
    let exe = |name: &String| name.to_ascii_lowercase().ends_with(".exe");
    if !previous.is_dir() || uninstaller(install)?.iter().any(exe) {
        return Ok(());
    }
    let mut names = uninstaller(previous)?;
    if !names.iter().any(exe) {
        return Ok(());
    }
    names.sort_by_key(exe);
    for name in names {
        let temp = install.join(format!("{name}.tmp"));
        std::fs::copy(previous.join(&name), &temp)?;
        std::fs::rename(&temp, install.join(&name))?;
    }
    Ok(())
}

/// Recover a staged hotfix even when the previous window never quit cleanly.
/// The inherited expected version allows only one automatic relaunch.
pub fn apply_on_startup() -> bool {
    let expected = std::env::var("H0X_ADE_UPDATE_EXPECTED").ok();
    if let Some(expected) = &expected {
        // SAFETY: startup runs before any app threads. Do not leak the guard
        // into the core's environment and every terminal it later starts.
        unsafe { std::env::remove_var("H0X_ADE_UPDATE_EXPECTED") };
        if expected != env!("CARGO_PKG_VERSION") {
            tracing::warn!("update: relaunched as {}, expected {expected}; not retrying", env!("CARGO_PKG_VERSION"));
        }
        return false;
    }
    let Some(root) = checks_app() else { return false };
    let staged = staged_version(&root);
    let Some(version) = startup_target(env!("CARGO_PKG_VERSION"), staged.as_deref(), expected.as_deref()) else { return false };
    if swap(&root, version).is_err() {
        return false;
    }
    relaunch_expected(Some(version))
}

/// First thing in a start. Notes that this version is launching; a version that was
/// launched before, never started OK and did not quit cleanly (a crash, a kill) is put
/// back to `<install>.previous` here, for installs updated without the relaunch helper
/// (applied on quit). True if it did: the old version is opening, this one must exit.
pub fn begin_start() -> bool {
    let Some(root) = root() else { return false };
    let version = env!("CARGO_PKG_VERSION");
    let mut state = State::load();
    let crashed = state.launch(version);
    state.save();
    if !crashed {
        return false;
    }
    tracing::warn!("update: {version} never started OK and its last start did not end cleanly; going back");
    // Empty when not known: the notice then says "the previous version".
    let to = last_good().unwrap_or_default();
    if let Err(e) = roll_back(&root) {
        tracing::warn!("update: cannot go back to the previous version: {e}");
        notify("error", format!("Hyper-0x ADE couldn't go back to the previous version: {e}"));
        // Not tried again on every start.
        state.trying = None;
        state.launching = None;
        state.save();
        return false;
    }
    write_pending(&pending_path(), version, &to, "the new version crashed before it started OK");
    state.trying = None;
    state.launching = None;
    state.save();
    relaunch_expected(None)
}

/// Window shown and core connected: this version started OK. Writes the marker the
/// relaunch helper waits for and `last-good.json`, counts the start, and drops
/// `<install>.previous` after the 3rd.
pub fn started_ok() {
    static DONE: AtomicBool = AtomicBool::new(false);
    let Some(root) = root() else { return };
    if DONE.swap(true, Ordering::Relaxed) {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let old_can_go = State::change(|state| state.started(version));
    let _ = std::fs::write(started_marker(version), "");
    let _ = std::fs::write(crate::mods::app_dir().join("last-good.json"), serde_json::json!({ "version": version }).to_string());
    if old_can_go {
        drop_previous(&root);
    }
}

/// The core update this version needs before it can open has begun. It may take longer than the relaunch
/// helper waits, so the helper is told the version is up, and a start that ends now was no crash. Not yet
/// a good start: `last-good.json`, the count and `<install>.previous` stay with `started_ok`.
pub fn core_update_began() {
    if root().is_none() {
        return;
    }
    let mut state = State::load();
    state.launching = None;
    state.save();
    let _ = std::fs::write(started_marker(env!("CARGO_PKG_VERSION")), "");
}

/// The setup screen updated the core: `after_update` has nothing left to do.
pub fn core_brought_up_to_date() {
    let _ = std::fs::remove_file(marker());
}

/// The app is quitting on purpose: a start that ends like this was not a failure, even if
/// it never started OK (the setup screen, a quick quit). `swap` clears the marker.
pub fn clean_exit() {
    State::change(|state| state.launching = None);
    mark_quit();
}

/// Tells the relaunch helper that this version ended on purpose.
pub fn mark_quit() {
    if root().is_some() {
        let _ = std::fs::write(quit_marker(env!("CARGO_PKG_VERSION")), "");
    }
}

/// After analytics has started: a rollback the relaunch helper (or `begin_start`) left
/// is reported, counted, and shown once.
pub fn after_start() {
    let Some(pending) = take_pending(&pending_path()) else { return };
    let failures = State::change(|state| state.rolled_back(&pending.from));
    tracing::warn!("update: {} failed ({}), went back to {}; failure {failures}", pending.from, pending.reason, pending.to);
    let back = if pending.to.is_empty() { "the previous version" } else { pending.to.as_str() };
    let sent = report_failure("app_update_failed", "rollback", &format!("{back} to {}: {}", pending.from, pending.reason));
    crate::events::update_rolled_back("app", known(Some(&pending.to)), known(Some(&pending.from)));
    notify("error", told(rolled_back_text("App", &pending.from, back), sent));
}

/// Puts the downloaded version in place of this one. The running app keeps
/// its files open, so it can go on until it quits. Ok(false) means nothing is ready.
/// Windows lets a running program's folder be renamed, not deleted: the old
/// one is kept as `<install>.previous` (see `swap`).
pub fn apply() -> std::io::Result<bool> {
    let Some(root) = root() else { return Ok(false) };
    let staged = staged_version(&root);
    let Some(version) = staged.as_deref().filter(|version| newer(version, env!("CARGO_PKG_VERSION"))) else { return Ok(false) };
    if ready().as_deref() != Some(version) {
        return Ok(false);
    }
    swap(&root, version).map(|()| true)
}

/// What a release puts in the install folder: the Windows installer's [Files] (distribution/windows/h0x-ade.iss),
/// and what scripts/package packs for Linux.
// A name we stop shipping stays here: older installs still hold it.
const WINDOWS_FILES: [&str; 7] = ["h0x-ade.exe", "h0x-voice.exe", "h0x-ade.svg", "h0x-ade.ico", "h0x-ade-notify.png", "LICENSE", "THIRD-PARTY-NOTICES"];
const LINUX_FILES: [&str; 5] = ["h0x-ade", "h0x-voice", "h0x-ade.svg", "LICENSE", "THIRD-PARTY-NOTICES"];

/// A file we installed. A link or a folder is not one.
fn installed(entry: &std::fs::DirEntry) -> bool {
    let Ok(name) = entry.file_name().into_string() else { return false };
    if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
        return false;
    }
    if !cfg!(windows) {
        return LINUX_FILES.contains(&name.as_str());
    }
    let lower = name.to_ascii_lowercase();
    // Setup, killed, leaves `is-XXXXX.tmp`: five of 0-9 and A-V, in upper case.
    let setup_left = name.strip_prefix("is-").and_then(|rest| rest.strip_suffix(".tmp")).is_some_and(|id| id.len() == 5 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'V')));
    // `.tmp`: a copy `copy_uninstaller` had not finished.
    setup_left || uninstaller_name(lower.strip_suffix(".tmp").unwrap_or(&lower)) || WINDOWS_FILES.iter().any(|ours| ours.eq_ignore_ascii_case(&name))
}

/// What a file manager leaves in any folder.
fn harmless(name: &std::ffi::OsStr) -> bool {
    ["desktop.ini", "Thumbs.db", ".directory"].iter().any(|left| name.eq_ignore_ascii_case(left))
}

/// The first name in `dir` that moving or deleting it would take along though it is neither ours nor
/// `harmless`; empty when the folder can't be read. A macOS bundle is always ours.
fn foreign_name(dir: &Path) -> Option<String> {
    if cfg!(target_os = "macos") {
        return None;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return Some(String::new()) };
    entries
        .filter_map(|entry| match entry {
            Ok(entry) => (!installed(&entry) && !harmless(&entry.file_name())).then(|| entry.file_name().to_string_lossy().replace(char::is_control, " ")),
            Err(_) => Some(String::new()),
        })
        .min()
}

/// True when moving or deleting `dir` takes only our files (and `harmless` ones).
fn only_ours(dir: &Path) -> bool {
    foreign_name(dir).is_none()
}

/// Whether an update may move the install folder aside and make room for `.previous`; if not, the update
/// status says why. That is no failure: nothing is reported.
fn may_swap(root: &Path) -> bool {
    // A missing install is left to the rename, which says so.
    if std::fs::symlink_metadata(root).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        return true;
    }
    let held = match foreign_name(root) {
        Some(name) => Some((root.to_path_buf(), name)),
        None => {
            set_aside(root);
            let old = beside(root, ".previous");
            // A link is not followed.
            let name = std::fs::symlink_metadata(&old).ok().and_then(|meta| if meta.is_dir() { foreign_name(&old) } else { Some(String::new()) });
            name.map(|name| (old, name))
        }
    };
    let Some((folder, name)) = held else { return true };
    let folder = unverbatim(&folder).0;
    let text = if name.is_empty() {
        format!("Updates are paused: {folder} cannot be read as a folder. Once it can, the app updates by itself.")
    } else {
        format!("Updates are paused: {folder} also holds other files ({name}). Move them out and the app updates by itself.")
    };
    *APP_ERROR.lock().unwrap() = Some(("paused", text));
    *READY.lock().unwrap() = None;
    false
}

/// At a start, before the window: the uninstaller of the version before deletes `<install>.previous` whole,
/// so what is not ours leaves it now.
pub fn set_aside_yours() {
    if let Some(root) = root() {
        set_aside(&root);
    }
}

/// Moves what we did not install out of `<install>.previous`, one by one, into a free `<install>.your-files`
/// (-2, -3 ...). Ours stay for the rollback. One that can't be moved stays and is tried again.
fn set_aside(root: &Path) {
    let old = beside(root, ".previous");
    // A link is not followed.
    if !std::fs::symlink_metadata(&old).is_ok_and(|meta| meta.is_dir()) || only_ours(&old) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&old) else { return };
    let foreign: Vec<_> = entries.flatten().filter(|entry| !installed(entry) && !harmless(&entry.file_name())).collect();
    let named = |n: u32| {
        let mut name = root.file_name().unwrap_or_default().to_os_string();
        name.push(if n == 1 { ".your-files".to_owned() } else { format!(".your-files-{n}") });
        root.with_file_name(name)
    };
    let Some(kept) = (1..1000).map(named).find(|path| path.symlink_metadata().is_err()) else { return };
    if let Err(e) = std::fs::create_dir(&kept) {
        tracing::warn!("update: cannot make {}: {e}", kept.display());
        return;
    }
    let mut moved = false;
    for entry in foreign {
        match std::fs::rename(entry.path(), kept.join(entry.file_name())) {
            Ok(()) => moved = true,
            Err(e) => tracing::warn!("update: cannot move {}: {e}", entry.path().display()),
        }
    }
    if moved {
        notify("info", format!("Files that are not Hyper-0x ADE's were in its folder. They are now in {}.", unverbatim(&kept).0));
    } else {
        let _ = std::fs::remove_dir(&kept);
    }
}

/// Deletes `<install>.previous`, but never one that still holds something of yours.
fn drop_previous(root: &Path) {
    set_aside(root);
    let old = beside(root, ".previous");
    if std::fs::symlink_metadata(&old).is_ok_and(|meta| meta.is_dir()) && only_ours(&old) {
        let _ = std::fs::remove_dir_all(&old);
    }
}

/// Swaps `version` in. The working version stays as `<install>.previous` until the
/// new one has started OK 3 times (`started_ok`), so a rollback has it to go back to.
fn swap(root: &Path, version: &str) -> std::io::Result<()> {
    let staged = beside(root, ".new");
    let old = beside(root, ".previous");
    if !may_swap(root) {
        return Err(std::io::Error::other(app_error().unwrap_or_default()));
    }
    drop_previous(root);
    if let Err(e) = std::fs::rename(root, &old) {
        tracing::warn!("update: cannot move {} aside: {e}", root.display());
        report_failure("update_failed", "swap", &format!("cannot move the old version aside: {e}"));
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&staged, root) {
        tracing::warn!("update: cannot put the new version in place: {e}");
        report_failure("update_failed", "swap", &format!("cannot put the new version in place: {e}"));
        if let Err(rollback) = std::fs::rename(&old, root) {
            tracing::error!("update: cannot restore the previous version: {rollback}");
            report_failure("update_failed", "rollback", &rollback.to_string());
        }
        return Err(e);
    }
    let _ = std::fs::remove_file(beside(root, ".new.json"));
    *READY.lock().unwrap() = None;
    let _ = std::fs::write(marker(), "");
    State::change(|state| state.swapped(version));
    // A marker an earlier try of this version left must not count for this one.
    let _ = std::fs::remove_file(started_marker(version));
    let _ = std::fs::remove_file(quit_marker(version));
    Ok(())
}

/// Opens the app again once this process has exited (after `apply`).
pub fn relaunch() {
    relaunch_expected(None);
}

/// `text` as a PowerShell string: it ends at any of the five quote characters
/// (' and U+2018..U+201B), each of which a doubled copy escapes.
#[cfg(any(windows, test))]
fn ps_quote(text: &str) -> String {
    let mut out = String::from("'");
    for c in text.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

#[cfg(any(windows, test))]
fn relaunch_script(pid: u32, exe: &Path) -> String {
    format!("Wait-Process -Id {pid} -ErrorAction SilentlyContinue; Start-Process {}", ps_quote(&exe.to_string_lossy()))
}

/// What the relaunch helper needs to watch a new version and, if it never starts OK,
/// put `previous` back. Paths travel as separate values, never inside script text
/// on unix, and quoted by `ps_quote` on Windows.
struct Watch {
    root: PathBuf,
    previous: PathBuf,
    exe: PathBuf,
    marker: PathBuf,
    /// Written when the new version quits on purpose: not a failure either.
    quit: PathBuf,
    pending: PathBuf,
    /// The version that must start OK.
    new: String,
    /// The version that is running now (the one to go back to).
    old: String,
}

/// A version fit for a JSON string typed by a script.
fn plain_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 40 && v.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
}

/// The watch for a version `swap` just put in place. None: nothing to go back to.
fn watch(root: &Path) -> Option<Watch> {
    let new = State::load().trying.filter(|v| plain_version(v))?;
    let old = env!("CARGO_PKG_VERSION").to_owned();
    let previous = beside(root, ".previous");
    (plain_version(&old) && previous.is_dir()).then(|| Watch {
        root: root.to_path_buf(),
        previous,
        exe: exe_in(root),
        marker: started_marker(&new),
        quit: quit_marker(&new),
        pending: pending_path(),
        new,
        old,
    })
}

/// The sh helper. `$0` is the pid to wait for, then `$1` root, `$2` previous, `$3` exe,
/// `$4` marker, `$5` pending-rollback file, `$6` new version, `$7` old version, `$8` the
/// marker of a quit on purpose (no rollback for that either). Nothing
/// from the paths is ever parsed as shell text. `ps` ends the wait early when the new
/// version has died (a dead child stays a zombie, which `kill -0` still accepts).
#[cfg(any(unix, test))]
const WATCH_SH: &str = r#"while kill -0 "$0" 2>/dev/null; do sleep 0.1; done
"$3" &
new=$!
n=0
while [ ! -e "$4" ] && [ "$n" -lt 60 ]; do
  case "$(ps -o stat= -p "$new" 2>/dev/null)" in ""|Z*) break;; esac
  sleep 1
  n=$((n + 1))
done
if [ -e "$4" ] || [ -e "$8" ]; then exit 0; fi
case "$(ps -o stat= -p "$new" 2>/dev/null)" in
  ""|Z*) reason="the new version exited before it started OK";;
  *)
    sleep 1
    if [ -e "$4" ] || [ -e "$8" ]; then exit 0; fi
    reason="the new version did not start OK within 60 seconds"; kill "$new" 2>/dev/null; sleep 2; kill -9 "$new" 2>/dev/null;;
esac
i=1
while [ -e "$1.failed-$i" ]; do i=$((i + 1)); done
mv "$1" "$1.failed-$i" || exit 1
mv "$2" "$1" || { mv "$1.failed-$i" "$1"; exit 1; }
printf '{"from":"%s","to":"%s","reason":"%s"}' "$6" "$7" "$reason" > "$5"
exec "$3"
"#;

/// The PowerShell helper: the values first (each through `ps_quote`), then fixed text.
#[cfg(any(windows, test))]
fn watch_script(pid: u32, w: &Watch) -> String {
    let q = |p: &Path| ps_quote(&p.to_string_lossy());
    format!(
        "$old = {pid}; $exe = {}; $root = {}; $previous = {}; $marker = {}; $pending = {}; $newVersion = {}; $oldVersion = {}; $quit = {}\n{WATCH_PS}",
        q(&w.exe),
        q(&w.root),
        q(&w.previous),
        q(&w.marker),
        q(&w.pending),
        ps_quote(&w.new),
        ps_quote(&w.old),
        q(&w.quit),
    )
}

#[cfg(any(windows, test))]
const WATCH_PS: &str = r"Wait-Process -Id $old -ErrorAction SilentlyContinue
$p = Start-Process -FilePath $exe -PassThru
function Test-Done { (Test-Path -LiteralPath $marker) -or (Test-Path -LiteralPath $quit) }
$deadline = (Get-Date).AddSeconds(60)
while (-not (Test-Path -LiteralPath $marker) -and -not $p.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
if (Test-Done) { exit 0 }
if ($p.HasExited) { $reason = 'the new version exited before it started OK' } else { Start-Sleep -Seconds 1; if (Test-Done) { exit 0 }; $reason = 'the new version did not start OK within 60 seconds'; Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 2 }
function Move-Retry($source, $dest) { for ($i = 0; $i -lt 10; $i++) { try { Move-Item -LiteralPath $source -Destination $dest -ErrorAction Stop; return $true } catch { Start-Sleep -Seconds 1 } }; return $false }
$n = 1
while (Test-Path -LiteralPath ($root + '.failed-' + $n)) { $n++ }
$failed = $root + '.failed-' + $n
if (-not (Move-Retry $root $failed)) { exit 1 }
if (-not (Move-Retry $previous $root)) { Move-Retry $failed $root | Out-Null; exit 1 }
$json = @{ from = $newVersion; to = $oldVersion; reason = $reason } | ConvertTo-Json -Compress
[System.IO.File]::WriteAllText($pending, $json, (New-Object System.Text.UTF8Encoding($false)))
Start-Process -FilePath $exe
";

#[cfg(windows)]
fn relaunch_expected(expected: Option<&str>) -> bool {
    let Some(root) = root() else { return false };
    // The system's own PowerShell: one earlier on PATH must not run here.
    let Some(system_root) = std::env::var_os("SystemRoot") else { return false };
    let script = match watch(&root) {
        Some(w) => watch_script(std::process::id(), &w),
        None => relaunch_script(std::process::id(), &exe_in(&root)),
    };
    let mut command = crate::spawn::command(PathBuf::from(system_root).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe"));
    command.env(RELAUNCHED, "1");
    if let Some(expected) = expected {
        command.env("H0X_ADE_UPDATE_EXPECTED", expected);
    }
    let spawned = command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("update: cannot reopen the app: {e}");
            false
        }
    }
}

/// Opens the app again once this process has exited (after `apply`).
#[cfg(unix)]
fn relaunch_expected(expected: Option<&str>) -> bool {
    let Some(root) = root() else { return false };
    // LaunchServices need not preserve the startup guard or an isolated home. An app
    // `open` starts gets neither `RELAUNCHED` nor a terminal, so it needs no mark.
    let open = if cfg!(target_os = "macos") {
        if expected.is_some() { "exec \"$1/Contents/MacOS/HyperOx\"" } else { "open \"$1\"" }
    } else {
        "exec \"$1/h0x-ade\""
    };
    let plain = format!("while kill -0 \"$0\" 2>/dev/null; do sleep 0.1; done; {open}");
    let pid = std::process::id().to_string();
    let watched = watch(&root);
    let (script, args): (&str, Vec<&std::ffi::OsStr>) = match &watched {
        Some(w) => (WATCH_SH, vec![w.root.as_os_str(), w.previous.as_os_str(), w.exe.as_os_str(), w.marker.as_os_str(), w.pending.as_os_str(), std::ffi::OsStr::new(&w.new), std::ffi::OsStr::new(&w.old), w.quit.as_os_str()]),
        None => (plain.as_str(), vec![root.as_os_str()]),
    };
    let spawned = {
        use std::os::unix::process::CommandExt;
        let mut command = Command::new("sh");
        command.env(RELAUNCHED, "1");
        if let Some(expected) = expected {
            command.env("H0X_ADE_UPDATE_EXPECTED", expected);
        }
        command
            .arg("-c")
            .arg(script)
            .arg(&pid)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
    };
    match spawned {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!("update: cannot reopen the app: {e}");
            false
        }
    }
}

/// Left by `apply`: the next start brings the core up to date too.
fn marker() -> PathBuf {
    crate::mods::app_dir().join(".updated")
}

/// Written by `started_ok`; the relaunch helper waits for it.
fn started_marker(version: &str) -> PathBuf {
    crate::mods::app_dir().join(format!("started-{version}"))
}

/// Written by `mark_quit`: this version was quit on purpose, started OK or not.
fn quit_marker(version: &str) -> PathBuf {
    crate::mods::app_dir().join(format!("quit-{version}"))
}

/// Left by a rollback for the old version to report on its next start.
fn pending_path() -> PathBuf {
    crate::mods::app_dir().join("pending-rollback.json")
}

/// The version that last started OK (`last-good.json`).
fn last_good() -> Option<String> {
    let bytes = std::fs::read(crate::mods::app_dir().join("last-good.json")).ok()?;
    serde_json::from_slice::<serde_json::Value>(&bytes).ok()?["version"].as_str().map(str::to_owned)
}

/// Starts of a new version that must succeed before `<install>.previous` goes.
const OK_STARTS: u32 = 3;
/// Failures in a row of one version after which it is skipped.
const FAILURES: u32 = 2;

/// What the updater remembers between starts (`update-state.json` in the app home).
#[derive(Default, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct State {
    /// The version `ok` counts.
    current: String,
    /// How many times `current` started OK.
    ok: u32,
    /// Swapped in and not started OK yet.
    trying: Option<String>,
    /// Launched and neither started OK nor quit on purpose since.
    launching: Option<String>,
    /// The version whose update last failed, and how many times in a row.
    failed: Option<String>,
    failures: u32,
    /// Skipped until a newer release appears.
    bad: Option<String>,
    /// Failure reports of the last day (a hash of each, never its text), and when each went out (unix seconds).
    reported: std::collections::BTreeMap<String, u64>,
    /// The core version the "phone access is old" notice was last shown for.
    old_told: Option<String>,
}

impl State {
    fn load() -> Self {
        std::fs::read(crate::mods::app_dir().join("update-state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Loads, changes and saves, one thread at a time, so no writer loses another's part.
    fn change<T>(change: impl FnOnce(&mut State) -> T) -> T {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let mut state = State::load();
        let out = change(&mut state);
        state.save();
        out
    }

    fn save(&self) {
        // A unit test without a home of its own never writes to the user's.
        if cfg!(test) && std::env::var_os("H0X_ADE_HOME").is_none() {
            return;
        }
        let dir = crate::mods::app_dir();
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(text) = serde_json::to_string(self) {
            let _ = crate::persist::write_atomic(&dir.join("update-state.json"), text);
        }
    }

    /// True (and remembered) unless the same report went out in the last 24 hours.
    fn report_due(&mut self, kind: &str, step: &str, error: &str, now: u64) -> bool {
        // Long numbers change from one try to the next (process ids, times, sizes); short ones are error codes.
        // Made one line first, so that a path's numbers do not split it.
        let line = crate::analytics::one_line(error, usize::MAX);
        let (mut plain, mut digits) = (format!("{kind} {step} "), String::new());
        // The added space ends a run at the end of the line.
        for c in line.chars().chain([' ']) {
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            }
            if digits.len() < 4 {
                plain.push_str(&digits);
            }
            digits.clear();
            plain.push(c);
        }
        let key = sha256(plain.as_bytes())[..16].to_owned();
        // A time ahead of the clock (it was set back since) counts as over.
        self.reported.retain(|_, at| now.checked_sub(*at).is_some_and(|age| age < 24 * 60 * 60));
        if self.reported.contains_key(&key) {
            return false;
        }
        if self.reported.len() >= 50
            && let Some(oldest) = self.reported.iter().min_by_key(|(_, at)| **at).map(|(key, _)| key.clone())
        {
            self.reported.remove(&oldest);
        }
        self.reported.insert(key, now);
        true
    }

    /// `version` was put in place.
    fn swapped(&mut self, version: &str) {
        self.current = version.to_owned();
        self.ok = 0;
        self.trying = Some(version.to_owned());
        self.launching = None;
    }

    /// `version` is starting. True: it was launched before, never started OK and did not quit on purpose.
    fn launch(&mut self, version: &str) -> bool {
        if self.trying.as_deref() != Some(version) {
            return false;
        }
        let crashed = self.launching.as_deref() == Some(version);
        self.launching = Some(version.to_owned());
        crashed
    }

    /// `version` started OK. True: it has now done so `OK_STARTS` times, so `previous` can go.
    fn started(&mut self, version: &str) -> bool {
        if self.current != version {
            self.current = version.to_owned();
            self.ok = 0;
        }
        self.ok += 1;
        if self.trying.as_deref() == Some(version) {
            self.trying = None;
        }
        self.launching = None;
        if self.failed.as_deref() == Some(version) {
            self.failed = None;
            self.failures = 0;
        }
        self.ok >= OK_STARTS
    }

    /// The update to `from` was undone. Returns the failures in a row for it.
    fn rolled_back(&mut self, from: &str) -> u32 {
        self.trying = None;
        self.launching = None;
        self.failures = if self.failed.as_deref() == Some(from) { self.failures + 1 } else { 1 };
        self.failed = Some(from.to_owned());
        if self.failures >= FAILURES {
            self.bad = Some(from.to_owned());
        }
        self.failures
    }

    /// The updater leaves `version` alone: it failed twice, and nothing newer is out.
    fn skips(&self, version: &str) -> bool {
        self.bad.as_deref().is_some_and(|bad| !newer(version, bad))
    }
}

/// `<install>.failed-<n>`: where a version that did not start is kept.
fn failed_path(root: &Path, n: u32) -> PathBuf {
    let mut name = root.as_os_str().to_os_string();
    name.push(format!(".failed-{n}"));
    PathBuf::from(name)
}

/// Moves the install to a free `.failed-<n>` and `<install>.previous` into its place.
fn roll_back(root: &Path) -> Result<PathBuf, String> {
    let previous = beside(root, ".previous");
    if !previous.is_dir() {
        return Err("the previous version is not there".to_owned());
    }
    let failed = (1..1000).map(|n| failed_path(root, n)).find(|p| !p.exists()).ok_or("too many failed versions kept")?;
    std::fs::rename(root, &failed).map_err(|e| format!("cannot move the new version aside: {e}"))?;
    if let Err(e) = std::fs::rename(&previous, root) {
        let _ = std::fs::rename(&failed, root);
        return Err(format!("cannot put the previous version back: {e}"));
    }
    Ok(failed)
}

struct Pending {
    from: String,
    to: String,
    reason: String,
}

fn write_pending(path: &Path, from: &str, to: &str, reason: &str) {
    let _ = std::fs::write(path, serde_json::json!({ "from": from, "to": to, "reason": reason }).to_string());
}

/// Reads and deletes what a rollback left. None: no rollback, or the file is not ours.
fn take_pending(path: &Path) -> Option<Pending> {
    let bytes = std::fs::read(path).ok()?;
    let _ = std::fs::remove_file(path);
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    Some(Pending { from: text("from")?, to: text("to")?, reason: text("reason")? })
}

/// The first start after an app update brings the core to the latest release
/// of this app's generation (`h0x-core update --version`, terminals kept). If the
/// release check fails or offers another generation, keep the minimum pin.
/// A core a package manager owns is left alone.
pub fn after_update(connected: std::sync::Arc<crate::core_link::Core>) {
    if std::fs::remove_file(marker()).is_err() {
        return;
    }
    std::thread::spawn(move || {
        if after_update_managed(connected.call("server.status", serde_json::json!({})).map_err(|e| e.to_string())) {
            return;
        }
        let have = crate::core_bin::version(&crate::core_bin::path()).unwrap_or_default();
        CORE.lock().unwrap().updating = true;
        let latest = latest_core().map_err(|e| tracing::warn!("core release check after app update: {e}")).ok();
        let target = after_update_target(have.trim_start_matches("h0x-core "), latest.as_ref(), crate::core_link::GENERATION, crate::core_link::core_min());
        let result = crate::core_bin::update_to(Some(target));
        let unheard = result.is_err() && offline(&core_sources());
        let mut core = CORE.lock().unwrap();
        core.updating = false;
        match result {
            Ok(now) => {
                tracing::info!("h0x-core is {now}");
                core.version = Some(now.trim_start_matches("h0x-core ").to_owned());
                core.error = None;
                std::thread::spawn(|| crate::core_link::Core::connect().map(crate::phone::tell_old));
            }
            Err(e) => {
                tracing::warn!("h0x-core update: {e}");
                if !unheard {
                    report_failure("core_update_failed", "after_update", &e);
                }
                if newer(target, have.trim_start_matches("h0x-core ")) {
                    core.ready = Some(target.to_owned());
                }
                core.error = Some(e);
            }
        }
    });
}

/// Whether the core says whose it is and no package manager owns it. No answer is not a yes.
pub fn core_is_ours() -> bool {
    crate::core_link::Core::connect()
        .is_ok_and(|core| core.call("server.status", serde_json::json!({})).is_ok_and(|status| !after_update_managed(Ok(status))))
}

fn after_update_managed(status: Result<serde_json::Value, String>) -> bool {
    match status {
        Ok(status) => {
            let text = |key: &str| status[key].as_str().map(str::to_owned);
            set_core(text("version").map(|v| v.trim_start_matches("h0x-core ").to_owned()), text("installed_by"));
            core().managed.is_some()
        }
        Err(e) => {
            tracing::warn!("cannot check core ownership after app update: {e}; attempting the core update");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn space_decision_covers_enough_short_equal_empty_and_unknown() {
        assert!(space_decision(Some(2000 * MB), SPACE_FLOOR, "G:", "0.1.49").is_ok());
        assert!(space_decision(Some(SPACE_FLOOR), SPACE_FLOOR, "G:", "0.1.49").is_ok(), "exactly equal is enough");
        assert_eq!(
            space_decision(Some(SPACE_FLOOR - 1), SPACE_FLOOR, "G:", "0.1.49").unwrap_err(),
            "not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 599 MB free"
        );
        assert_eq!(
            space_decision(Some(0), SPACE_FLOOR, "G:", "0.1.49").unwrap_err(),
            "not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 0 MB free"
        );
        assert!(space_decision(None, SPACE_FLOOR, "G:", "0.1.49").is_ok(), "unknown free space never blocks an update");
    }

    #[test]
    fn space_message_names_the_drive_or_the_mount() {
        assert_eq!(volume_label(Path::new("g:/Users/me/AppData/Local/Programs/h0x-ade.download")), "G:");
        assert_eq!(volume_label(Path::new("C:\\Users\\me\\h0x-ade.download")), "C:");
        assert_eq!(volume_label(Path::new("/home/me/.local/share/h0x-ade.download")), "/home");
        assert_eq!(volume_label(Path::new("/Applications/HyperOx.app.download")), "/Applications");
        let text = space_decision(Some(12 * MB), 600 * MB, &volume_label(Path::new("/home/me/x")), "0.1.49").unwrap_err();
        assert_eq!(text, "not enough space on /home to download Hyper-0x ADE 0.1.49: needs about 600 MB, 12 MB free");
    }

    #[test]
    fn free_space_of_an_existing_folder_is_known() {
        assert!(free_space(&std::env::temp_dir()).is_some());
    }

    #[test]
    fn app_error_is_set_on_failure_masked_to_one_line_and_cleared_on_success() {
        let long = format!("not enough space on G: to download Hyper-0x ADE 0.1.49:\n{}", "x".repeat(400));
        set_app_error(&Err(long));
        let shown = app_error().unwrap();
        assert!(shown.starts_with("not enough space on G: to download Hyper-0x ADE 0.1.49: xxx"), "{shown}");
        assert!(!shown.contains('\n') && shown.chars().count() <= NOTE_MAX, "{shown}");
        set_app_error(&Err("curl: C:\\Users\\me\\h0x-ade.download\\app.tar.gz: boom".into()));
        assert!(!app_error().unwrap().contains("Users"), "paths are masked");
        set_app_error(&Ok(Some("0.1.49".into())));
        assert_eq!(app_error(), None);
        set_app_error(&Err("offline".into()));
        set_app_error(&Ok(None));
        assert_eq!(app_error(), None, "a check that finds nothing new also clears it");
        assert_eq!(status()["app"]["error"], serde_json::Value::Null);
    }

    #[test]
    fn space_label_of_a_long_path_install_names_its_drive_or_share() {
        // The install root is canonicalized (`find_root`), so on Windows it always carries `\\?\`.
        assert_eq!(volume_label(Path::new(r"\\?\C:\Users\me\AppData\Local\Programs\h0x-ade.download")), "C:");
        assert_eq!(volume_label(Path::new(r"\\?\g:\HyperOx\h0x-ade.download")), "G:");
        let unc = volume_label(Path::new(r"\\?\UNC\server\share\Programs\h0x-ade.download"));
        assert!(unc.contains("server"), "a long-path share names its server: {unc}");
    }

    #[test]
    fn space_label_of_a_share_a_subst_drive_or_a_relative_path_never_panics() {
        assert!(volume_label(Path::new(r"\\server\share\Programs\h0x-ade.download")).contains("server"));
        assert_eq!(volume_label(Path::new(r"Z:\h0x-ade.download")), "Z:", "a subst drive reads as its letter");
        assert_eq!(volume_label(Path::new("z:")), "Z:");
        for odd in ["", ".", "h0x-ade.download", r"..\h0x-ade.download", "C", "/", r"\", "é:/x", "日本\\x", "\u{0}"] {
            let label = volume_label(Path::new(odd));
            assert!(label.starts_with('/') || label.ends_with(':'), "{odd:?} -> {label:?}");
        }
        assert_eq!(volume_label(Path::new("")), "/");
    }

    #[test]
    fn free_space_of_a_relative_odd_or_long_path_never_panics() {
        assert!(free_space(Path::new(".")).is_some(), "the current folder's volume is known");
        let _ = free_space(Path::new(""));
        #[cfg(unix)]
        {
            assert_eq!(free_space(Path::new("a\0b")), None, "a path with a NUL is unknown, not a crash");
            assert_eq!(free_space(Path::new("/no/such/folder/h0x-ade.download")), None);
        }
        #[cfg(windows)]
        {
            let long = std::env::temp_dir().canonicalize().unwrap();
            assert!(long.to_string_lossy().starts_with(r"\\?\"), "{}", long.display());
            assert!(free_space(&long).is_some(), "a canonical install root still reads its free space");
            let _ = free_space(Path::new("a\0b"));
        }
    }

    #[test]
    fn too_little_free_space_stops_before_anything_is_created() {
        let root = std::env::temp_dir().join(format!("h0x-ade-short-{}", std::process::id()));
        let work = root.join("h0x-ade.download");
        let error = ensure_space_with(Some(1), &work, "0.1.49").unwrap_err();
        assert!(error.starts_with("not enough space on ") && error.contains("to download Hyper-0x ADE 0.1.49"), "{error}");
        assert!(!space_ok(Some(1), SPACE_FLOOR) && space_ok(None, SPACE_FLOOR) && space_ok(Some(SPACE_FLOOR), SPACE_FLOOR));
        assert!(!work.exists() && !root.exists() && !beside(&root, ".new").exists(), "the check only reads");
    }

    #[test]
    fn a_missing_download_folder_never_blocks_the_update() {
        let gone = std::env::temp_dir().join(format!("h0x-ade-gone-{}", std::process::id())).join("h0x-ade.download");
        assert!(!gone.exists());
        assert!(free_space(gone.parent().unwrap().parent().unwrap()).is_some(), "its parent can be read");
        assert_eq!(ensure_space(&gone, "0.1.49"), Ok(()), "unknown or plenty of space: the download goes ahead");
        assert!(!gone.exists() && !gone.parent().unwrap().exists(), "the check only reads");
    }

    #[test]
    fn space_math_never_overflows_at_the_u64_ends() {
        assert_eq!(space_decision(Some(u64::MAX), SPACE_FLOOR, "G:", "0.1.49"), Ok(()));
        assert_eq!(space_decision(Some(u64::MAX), u64::MAX, "G:", "0.1.49"), Ok(()), "exactly enough at the top");
        assert_eq!(
            space_decision(Some(u64::MAX - 1), u64::MAX, "G:", "0.1.49").unwrap_err(),
            "not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 17592186044415 MB, 17592186044415 MB free"
        );
        assert_eq!(
            space_decision(Some(0), u64::MAX, "/home", "0.1.49").unwrap_err(),
            "not enough space on /home to download Hyper-0x ADE 0.1.49: needs about 17592186044415 MB, 0 MB free"
        );
        assert_eq!(space_decision(Some(0), 0, "G:", "0.1.49"), Ok(()), "nothing needed: nothing is short");
        assert_eq!(space_decision(None, u64::MAX, "G:", "0.1.49"), Ok(()));
        // Under one MB short still blocks, and both sides round down.
        assert_eq!(
            space_decision(Some(SPACE_FLOOR - MB + 1), SPACE_FLOOR, "G:", "0.1.49").unwrap_err(),
            "not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 599 MB free"
        );
    }

    #[test]
    fn the_app_error_is_one_masked_line_cut_on_a_char_boundary() {
        let shown = |e: &str| crate::analytics::one_line(e, NOTE_MAX);
        assert_eq!(shown(""), "");
        assert_eq!(shown("\r\n\t "), "", "only whitespace is no note");
        assert_eq!(shown("curl: (6)\r\nCould not resolve host\n\ngithub.com"), "curl: (6) Could not resolve host github.com");
        let home = crate::mods::home();
        let at = home.join("AppData").join("Local").join("h0x-ade.download").join("app.tar.gz");
        let masked = shown(&format!("{}: (23) write error", at.display()));
        let home = home.to_string_lossy();
        if home.len() > 1 {
            assert!(!masked.contains(home.as_ref()) && masked.starts_with('~'), "the home folder reads as ~: {masked}");
            assert!(masked.ends_with(": (23) write error"), "{masked}");
        }
        assert_eq!(shown(r"D:\Users\other\h0x-ade.download: denied"), "[path] denied");
        assert_eq!(shown(r"\\server\share\h0x-ade.download: denied"), "[path] denied");
        // Exactly the limit stays whole; one more is cut, never inside a character.
        assert_eq!(shown(&"x".repeat(NOTE_MAX)), "x".repeat(NOTE_MAX));
        assert_eq!(shown(&"x".repeat(NOTE_MAX + 1)), "x".repeat(NOTE_MAX));
        for wide in ["é", "日", "🦀"] {
            let cut = shown(&format!("a{}", wide.repeat(400)));
            assert_eq!(cut.chars().count(), NOTE_MAX, "{wide}");
            assert_eq!(cut, format!("a{}", wide.repeat(NOTE_MAX - 1)));
        }
        let long = shown(&format!("not enough space on G: to download Hyper-0x ADE 0.1.49:\r\n{}", "🦀 ".repeat(300)));
        assert!(!long.contains(['\r', '\n']) && long.chars().count() <= NOTE_MAX, "{long}");
    }

    #[test]
    fn the_app_error_never_shows_a_download_link_s_secret() {
        let shown = |e: &str| crate::analytics::one_line(e, NOTE_MAX);
        for raw in [
            "https://objects.githubusercontent.com/x/h0x-ade.tar.gz?sp=r&sig=SECRETSIG123&se=2026: (22) 403",
            "https://example.test/h0x-ade.tar.gz?token=SECRETTOKEN456: (22) 401",
        ] {
            let note = shown(raw);
            assert!(!note.contains("SECRETSIG123") && !note.contains("SECRETTOKEN456"), "{note}");
        }
    }

    #[test]
    fn a_failed_check_moves_the_status_key_once_and_the_same_error_again_does_not() {
        if !in_own_home("a_failed_check_moves_the_status_key_once_and_the_same_error_again_does_not") {
            return;
        }
        let before = status_key();
        assert_eq!(before.6, None);
        let failed: Result<Option<String>, String> = Err("not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 12 MB free".to_owned());
        set_app_error(&failed);
        let after = status_key();
        assert!(after != before, "the frame redraws for a new error");
        assert_eq!(after.6.as_deref(), Some("not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 12 MB free"));
        assert_eq!(status()["app"]["error"], "not enough space on G: to download Hyper-0x ADE 0.1.49: needs about 600 MB, 12 MB free");
        set_app_error(&failed);
        assert!(status_key() == after, "the same error again moves nothing");
        // A raw error that masks to the same line is the same note.
        set_app_error(&Err("not enough space on G: to download Hyper-0x ADE 0.1.49:\r\nneeds about 600 MB, 12 MB free".into()));
        assert!(status_key() == after, "the same shown line moves nothing");
        set_app_error(&Err("offline".into()));
        assert!(status_key() != after, "another error is a change");
        set_app_error(&Ok(None));
        assert!(status_key() == before, "cleared, the key is back where it was");
    }

    #[test]
    fn a_core_update_failure_never_sets_the_app_error() {
        if !in_own_home("a_core_update_failure_never_sets_the_app_error") {
            return;
        }
        CORE.lock().unwrap().error = Some("an earlier core update failed".into());
        assert_eq!(app_error(), None);
        assert_eq!(status()["app"]["error"], serde_json::Value::Null, "the core's failure stays on the core row");
        assert_eq!(status()["core"]["error"], "an earlier core update failed");
        // A core check that fails (nothing listens) leaves the app note alone too.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        // SAFETY: this child process runs only this test, and no other thread reads the environment yet.
        unsafe { std::env::set_var("H0X_CORE_RELEASES_URL", format!("http://127.0.0.1:{port}/core")) };
        set_core(Some("0.1.0".into()), None);
        assert!(check_core().is_err());
        assert_eq!(app_error(), None);
        // And an app failure leaves the core row alone.
        CORE.lock().unwrap().error = None;
        set_app_error(&Err("offline".into()));
        assert_eq!(status()["core"]["error"], serde_json::Value::Null);
        assert_eq!(status()["app"]["error"], "offline");
    }

    #[test]
    fn inside_install_means_the_folder_itself_or_below_it() {
        let root = Path::new("G:/HyperOx/bin");
        assert!(within(root, root));
        assert!(within(Path::new("G:/HyperOx/bin/sub/deeper"), root));
        assert!(!within(Path::new("G:/HyperOx/bin2"), root), "same prefix, other folder");
        assert!(!within(Path::new("G:/HyperOx"), root), "the parent");
        assert!(!within(Path::new("G:/elsewhere"), root));
        assert!(!within(Path::new(""), root));
    }

    #[test]
    fn inside_install_sees_an_existing_folder_through_its_canonical_form() {
        let dir = std::env::temp_dir().join(format!("h0x-inside-{}", std::process::id()));
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(within(&sub, &dir));
        assert!(within(&dir.join("not-made-yet"), &dir.canonicalize().unwrap()));
        assert!(!within(&dir, &sub));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn inside_install_ignores_case_and_the_verbatim_prefix_on_windows() {
        let root = Path::new(r"G:\HyperOx\bin");
        assert!(within(Path::new(r"g:\hyperox\BIN\Sub"), root));
        assert!(within(Path::new(r"\\?\G:\HyperOx\bin"), root));
        assert!(within(Path::new(r"G:\HyperOx\bin\x"), Path::new(r"\\?\g:\hyperox\bin")));
        assert!(!within(Path::new(r"\\?\G:\HyperOx\bin2"), root));
    }

    #[test]
    fn inside_install_rejects_siblings_parents_relative_and_empty_paths() {
        let root = Path::new("G:/HyperOx/bin");
        for other in [
            "G:/HyperOx/bin2",
            "G:/HyperOx/bin.new",
            "G:/HyperOx/bin.old",
            "G:/HyperOx/bin.old/sub",
            "G:/HyperOx/bi",
            "G:/HyperOx/bin2/bin",
            "G:/HyperOx",
            "G:/HyperOx/",
            "HyperOx/bin",
            "bin",
            "bin/sub",
            ".",
            "",
        ] {
            assert!(!within(Path::new(other), root), "{other:?} is not inside {root:?}");
        }
        assert!(within(Path::new("G:/HyperOx/bin/"), root), "a trailing separator is the same folder");
        assert!(within(Path::new("G:/HyperOx/bin/sub/"), Path::new("G:/HyperOx/bin/")), "a trailing separator on the install folder");
    }

    #[test]
    fn inside_install_tells_real_sibling_folders_apart() {
        let made = std::env::temp_dir().join(format!("h0x-siblings-{}", std::process::id()));
        let bin = made.join("bin");
        std::fs::create_dir_all(bin.join("sub")).unwrap();
        for sibling in ["bin2", "bin.new", "bin.old"] {
            std::fs::create_dir_all(made.join(sibling)).unwrap();
        }
        // Canonical base: temp may be a symlink (macOS /var) or an 8.3 short name (Windows CI).
        let base = made.canonicalize().unwrap();
        let bin = base.join("bin");
        assert!(within(&bin, &bin));
        assert!(within(&bin.join("sub"), &bin));
        assert!(within(&bin.join("not-made-yet"), &bin));
        let trailing = PathBuf::from(format!("{}{}", bin.display(), std::path::MAIN_SEPARATOR));
        assert!(within(&trailing, &bin), "{trailing:?}");
        assert!(within(&bin.join("sub"), &trailing), "{trailing:?}");
        for sibling in ["bin2", "bin.new", "bin.old"] {
            assert!(!within(&base.join(sibling), &bin), "{sibling}");
            assert!(!within(&bin, &base.join(sibling)), "{sibling}");
        }
        assert!(!within(&base, &bin), "the parent install root");
        let _ = std::fs::remove_dir_all(&made);
    }

    #[test]
    fn inside_install_falls_back_to_the_exe_folder_without_an_install_root() {
        assert_eq!(root(), None, "cargo's target folder has no h0x-ade.svg");
        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap();
        assert!(inside_install(dir));
        assert!(inside_install(&exe), "a path below the exe's folder");
        assert!(!inside_install(dir.parent().unwrap()), "the folder above it");
        assert!(!inside_install(Path::new("")));
        assert!(!inside_install(&std::env::temp_dir()));
    }

    #[cfg(windows)]
    #[test]
    fn inside_install_on_windows_handles_case_slashes_verbatim_and_unc() {
        let root = Path::new(r"G:\HyperOx\bin");
        for inside in [
            r"G:\HYPEROX\Bin",
            r"g:/hyperox/bin/sub",
            r"G:/HyperOx\bin/sub\deeper",
            r"G:\HyperOx\bin\",
            r"G:/HyperOx/bin/",
            r"\\?\G:\HyperOx\bin\",
            r"\\?\g:\HYPEROX\bin\sub",
        ] {
            assert!(within(Path::new(inside), root), "{inside:?}");
        }
        assert!(within(Path::new(r"G:\HyperOx\bin\sub"), Path::new(r"g:/hyperox/BIN/")), "install folder spelled another way");
        assert!(within(Path::new(r"c:\users\ZOË\hyperox\BIN"), Path::new(r"C:\Users\Zoë\HyperOx\bin")), "non-ASCII case");
        for outside in [
            r"\\server\share",
            r"\\server\share\HyperOx\bin",
            r"\\?\UNC\server\share\HyperOx\bin",
            r"G:\HyperOx",
            r"G:\HyperOx\",
            r"\\?\G:\HyperOx",
            r"G:\HyperOx\BIN2",
            r"g:\hyperox\Bin.New",
            r"G:\HyperOx\bin.old\sub",
            r"H:\HyperOx\bin",
            r"HyperOx\bin",
            r"bin",
            "",
        ] {
            assert!(!within(Path::new(outside), root), "{outside:?}");
        }
        // An install on a share: its own server/share root and other shares stay outside.
        let shared = Path::new(r"\\server\share\HyperOx\bin");
        assert!(within(Path::new(r"\\server\share\HyperOx\bin\sub"), shared));
        assert!(!within(Path::new(r"\\server\share"), shared));
        assert!(!within(Path::new(r"\\server\share\HyperOx\bin2"), shared));
        assert!(!within(Path::new(r"\\server\other\HyperOx\bin"), shared));
    }

    #[cfg(unix)]
    #[test]
    fn managed_cores_report_new_releases_without_running_updates() {
        const CHILD: &str = "H0X_ADE_TEST_MANAGED_CORE_UPDATE";
        if std::env::var_os(CHILD).is_none() {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            // Answers `latest.json` only (a `.minisig` is a 404: the stub is unsigned) and is never joined.
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut request = Vec::new();
                    let mut byte = [0];
                    while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                        request.push(byte[0]);
                    }
                    if request.starts_with(b"GET /latest/download/latest.json HTTP/1.1\r\n") {
                        let body = r#"{"version":"0.1.20","generation":1}"#;
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    } else {
                        let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            });
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::managed_cores_report_new_releases_without_running_updates", "--nocapture"])
                .env(CHILD, "1")
                .env("H0X_CORE_RELEASES_URL", url)
                .output().unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        crate::core_bin::use_core(PathBuf::from("/nonexistent/h0x-core"));
        for manager in ["nix", "homebrew", "mise", "system package manager"] {
            CORE.lock().unwrap().error = Some("an earlier update failed".into());
            set_core(Some("0.1.18".into()), Some(manager.into()));
            check_core().unwrap();
            assert_eq!(core().ready.as_deref(), Some("0.1.20"));
            update_core();
            let state = core();
            assert_eq!(state.managed.as_deref(), Some(manager));
            assert!(!state.updating);
            assert!(state.error.is_none());
            assert_eq!(state.ready.as_deref(), Some("0.1.20"));
            assert!(after_update_managed(Ok(serde_json::json!({"version":"0.1.18", "installed_by":manager}))));
            assert!(!after_update_managed(Err("connection closed".into())), "a failed ownership lookup must still attempt the update");
        }
        assert!(!after_update_managed(Ok(serde_json::json!({"version":"0.1.18", "installed_by":null}))));
    }

    /// The release server answers only `latest.json` (a `.minisig` is missing, so the
    /// stub is unsigned) and never blocks the test: it is not joined.
    #[test]
    fn after_update_reads_core_ownership_and_managed_cores_still_check_on_loopback() {
        const CHILD: &str = "H0X_ADE_TEST_AFTER_UPDATE_OWNERSHIP";
        if std::env::var_os(CHILD).is_none() {
            use std::io::{Read, Write};
            use std::sync::atomic::{AtomicUsize, Ordering};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            assert!(url.starts_with("http://127.0.0.1:"), "loopback only: {url}");
            let checks = std::sync::Arc::new(AtomicUsize::new(0));
            std::thread::spawn({
                let checks = checks.clone();
                move || {
                    for stream in listener.incoming() {
                        let Ok(mut stream) = stream else { continue };
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut request = Vec::new();
                        let mut byte = [0];
                        while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                            request.push(byte[0]);
                        }
                        if request.starts_with(b"GET /latest/download/latest.json HTTP/1.1\r\n") {
                            checks.fetch_add(1, Ordering::SeqCst);
                            let body = r#"{"version":"0.1.20","generation":1}"#;
                            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        } else {
                            let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                }
            });
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::after_update_reads_core_ownership_and_managed_cores_still_check_on_loopback", "--nocapture"])
                .env(CHILD, "1")
                .env("H0X_CORE_RELEASES_URL", &url)
                .env_remove("H0X_ADE_RELEASES_URL")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "{stdout}\n{}", String::from_utf8_lossy(&output.stderr));
            assert!(stdout.contains("1 passed"), "the child must really run the test: {stdout}");
            assert_eq!(checks.load(Ordering::SeqCst), 2, "one release check per known core version, none without one");
            return;
        }
        crate::core_bin::use_core(PathBuf::from("/nonexistent/h0x-core"));

        // A managed core: the version loses its `h0x-core ` prefix and an old error clears.
        CORE.lock().unwrap().error = Some("an earlier update failed".into());
        assert!(after_update_managed(Ok(serde_json::json!({"version":"h0x-core 0.1.18", "installed_by":"nix"}))));
        let state = core();
        assert_eq!(state.version.as_deref(), Some("0.1.18"));
        assert_eq!(state.managed.as_deref(), Some("nix"));
        assert!(state.error.is_none());
        check_core().unwrap();
        assert_eq!(core().ready.as_deref(), Some("0.1.20"), "a managed core still learns of the release");
        update_core();
        assert!(!core().updating, "a managed core is never updated here");

        // A failed ownership lookup leaves what is known and still attempts the update.
        assert!(!after_update_managed(Err(String::new())), "an empty error is still an error");
        assert_eq!(core().managed.as_deref(), Some("nix"));

        // Unknown or malformed ownership is not managed.
        for status in [
            serde_json::json!({"version":"0.1.18", "installed_by":7}),
            serde_json::json!({"version":"0.1.18", "installed_by":["nix"]}),
            serde_json::json!({"version":"0.1.18"}),
            serde_json::json!(null),
        ] {
            assert!(!after_update_managed(Ok(status.clone())), "{status}");
            assert!(core().managed.is_none(), "{status}");
        }
        // An unmanaged core checks too (the second release request).
        set_core(Some("0.1.18".into()), None);
        CORE.lock().unwrap().ready = None;
        check_core().unwrap();
        assert_eq!(core().ready.as_deref(), Some("0.1.20"));

        // No version at all: nothing to compare, so no release request.
        assert!(!after_update_managed(Ok(serde_json::json!({}))));
        assert!(core().version.is_none());
        check_core().unwrap();
    }

    #[test]
    fn failed_check_clears_success_and_recovery_records_a_new_time() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // An isolated release server drops the first connection, then recovers.
        // No environment changes, app window, core, or installed files are involved.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for recover in [false, true] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                assert!(request.starts_with(b"GET /latest/download/latest.json HTTP/1.1\r\n"));
                if recover {
                    let body = format!(r#"{{"version":"{}"}}"#, env!("CARGO_PKG_VERSION"));
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            }
        });
        let home = std::env::temp_dir().join(format!("h0x-ade-offline-check-{}", std::process::id()));
        let mut checked = checked_at(true, 100);
        assert_eq!(checked, Some(100));
        let failed = check_from(&home, &url);
        assert!(failed.is_err(), "a dropped connection must fail: {failed:?}");
        checked = checked_at(failed.is_ok(), 200);
        assert_eq!(checked, None);
        let recovered = check_from(&home, &url);
        assert_eq!(recovered, Ok(None));
        checked = checked_at(recovered.is_ok(), 300);
        assert_eq!(checked, Some(300));
        server.join().unwrap();
    }

    #[test]
    fn only_https_github_urls_are_trusted() {
        for url in [
            "https://github.com/vjk7989/h0x-ADE-app/releases/latest/download/latest.json",
            "https://github.com",
            "https://objects.githubusercontent.com/github-production-release-asset/1",
            "https://release-assets.githubusercontent.com/github-production-release-asset/1?sp=r",
        ] {
            assert!(trusted_url(url), "{url}");
        }
        for url in [
            "",
            " ",
            "https://",
            "http://github.com/vjk7989/h0x-ADE-app/releases",
            "https://example.com/releases",
            "https://github.com.evil.com/releases",
            "https://evil.com/github.com/releases",
            "https://user@github.com/releases",
            "https://github.com:443/releases",
            "https://github.com:8443/releases",
            "https://api.github.com/repos",
            "https://GitHub.com/releases",
            "HTTPS://github.com/releases",
            " https://github.com/releases",
            r"https://github.com\@evil.com/",
            "file:///C:/Users/me/app.tar.gz",
            r"C:\Users\me\app.tar.gz",
            "ftp://github.com/releases",
            // The unit tests' loopback stub is exactly `http://127.0.0.1:<port>`.
            "http://127.0.0.1.evil.com/",
            "http://localhost/",
            "http://127.0.0.1@evil.com/",
            "http://127.0.0.1/",
            "http://127.0.0.1:/",
            "http://127.0.0.1:1@evil.com/",
            "http://127.0.0.1:99999/",
            "https://127.0.0.1:1/",
        ] {
            assert!(!trusted_url(url), "{url:?}");
        }
        assert_eq!(CURL_HTTPS, ["--proto", "=https", "--proto-redir", "=https"]);
        assert_eq!(curl_flags("https://github.com/x"), CURL_HTTPS);
        assert_eq!(curl_flags("http://127.0.0.1.evil.com/"), CURL_HTTPS);
        // cfg(test) only: the loopback stub may be plain http, but never redirect off https.
        for url in ["http://127.0.0.1:1", "http://127.0.0.1:8080/latest/download/latest.json", "http://localhost:9/x", "http://[::1]:8080/x"] {
            assert!(trusted_url(url), "{url}");
            assert_eq!(curl_flags(url), ["--proto", "=https,http", "--proto-redir", "=https"]);
        }
        for url in ["http://[::1]/", "http://[::1]:/", "http://[::1]:x/", "http://[::2]:8080/", "http://example.com:8080/", "http://localhost.evil.com:8080/"] {
            assert!(!trusted_url(url), "{url:?}");
        }
    }

    #[test]
    fn a_debug_build_trusts_loopback_http_only_when_its_releases_url_is_loopback() {
        let site = |s: &str| Some(s.to_owned());
        let stub = "http://127.0.0.1:8080/latest/download/latest.json";
        // A debug (not unit test) build needs a loopback `H0X_ADE_RELEASES_URL`.
        for base in ["http://127.0.0.1:8080", "http://localhost:1", "http://[::1]:8080/"] {
            assert!(loopback_allowed(stub, false, site(base)), "{base}");
        }
        for base in [None, site(""), site("http://example.com:8080"), site("https://127.0.0.1:8080"), site("http://127.0.0.1"), site("http://127.0.0.1.evil.com:8080")] {
            assert!(!loopback_allowed(stub, false, base.clone()), "{base:?}");
        }
        // Another host over http is refused whatever the override says.
        for url in ["", "http://example.com:8080/x", "http://github.com/x", "http://127.0.0.1/x", "http://localhost/x"] {
            assert!(!loopback_allowed(url, false, site("http://127.0.0.1:8080")), "{url:?}");
            assert!(!loopback_allowed(url, true, None), "{url:?}");
        }
        for url in ["http://localhost:9/x", "http://[::1]:8080/x"] {
            assert!(loopback_allowed(url, true, None), "{url}");
        }
    }

    #[test]
    fn a_loopback_port_must_be_plain_digits_from_1_to_65535() {
        for url in ["http://127.0.0.1:0/", "http://127.0.0.1:+80/", "http://127.0.0.1:080/", "http://localhost:65536/", "http://[::1]:000080/"] {
            assert!(!loopback_allowed(url, true, None), "{url}");
        }
        for url in ["http://127.0.0.1:1/", "http://127.0.0.1:65535/"] {
            assert!(loopback_allowed(url, true, None), "{url}");
        }
    }

    #[test]
    fn a_wrongly_signed_release_from_the_loopback_stub_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/download/v1/{NAME}", listener.local_addr().unwrap());
        let routes = Routes::default();
        let asked = release_server(listener, routes.clone());
        // No signature served: the unsigned stub stays accepted.
        assert_eq!(signed(&url, PAYLOAD), Ok(()));
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), Some(SIG.to_vec()));
        assert_eq!(signed(&url, PAYLOAD), Ok(()));
        for (bytes, sig) in [(&b"tampered\n"[..], SIG), (PAYLOAD, OTHER_KEY_SIG), (PAYLOAD, OTHER_FILE_SIG), (PAYLOAD, &b"junk"[..])] {
            routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), Some(sig.to_vec()));
            let err = signed(&url, bytes).unwrap_err();
            assert!(err.starts_with(&format!("{url}: not signed by the test key: its signature")), "{err}");
        }
        assert!(asked.lock().unwrap().iter().all(|p| p.ends_with(".minisig")));
    }

    #[test]
    fn the_loopback_stub_host_and_port_are_matched_exactly() {
        let site = |s: &str| Some(s.to_owned());
        for url in ["http://127.0.0.1:65535", "http://localhost:1?x", "http://[::1]:1#f", "http://127.0.0.1:80#@evil.com"] {
            assert!(loopback_allowed(url, true, None), "{url}");
            assert!(loopback_allowed(url, false, site("http://localhost:8080")), "{url}");
        }
        for url in [
            "http://LOCALHOST:8080/",
            "http://Localhost:8080/",
            "HTTP://127.0.0.1:8080/",
            "http://127.0.0.1:65536/",
            "http://127.0.0.1:-1/",
            "http://127.0.0.1@evil.com:80/",
            "http://evil.com@127.0.0.1:80/",
            "http://127.0.0.1:80@evil.com:80/",
            r"http://127.0.0.1\@evil.com:80/",
            r"http://evil.com\@127.0.0.1:80/",
            r"http://127.0.0.1:80\@evil.com/",
            "http://evil.com#@127.0.0.1:80/",
            "http://evil.com?@127.0.0.1:80/",
            "http://127.0.0.1.evil.com:80/",
            "http://localhost.:80/",
            "http://127.0.0.1.:80/",
            "http://[::1].:80/",
            // Only the three hosts the AC names: no IPv4-mapped, expanded or other loopback forms.
            "http://[::ffff:127.0.0.1]:80/",
            "http://[0:0:0:0:0:0:0:1]:80/",
            "http://::1:80/",
            "http://127.0.0.2:80/",
            "http://127.1:80/",
            "http://2130706433:80/",
            "http://0.0.0.0:80/",
            "http:// 127.0.0.1:80/",
            "http://127.0.0.1 :80/",
            "http://127.0.0.1:80 /",
            "http:127.0.0.1:80/",
            "http:/127.0.0.1:80/",
            "file:///C:/Users/me/latest.json",
            r"C:\Users\me\latest.json",
            r"\\127.0.0.1\share\latest.json",
        ] {
            assert!(!loopback_allowed(url, true, None), "{url:?}");
            assert!(!loopback_allowed(url, false, site("http://127.0.0.1:8080")), "{url:?}");
            assert!(!trusted_url(url), "{url:?}");
            assert_eq!(curl_flags(url), CURL_HTTPS, "{url:?}");
        }
        // A debug build's override must itself be an exact loopback site.
        let stub = "http://127.0.0.1:8080/latest.json";
        for base in [
            "http://LOCALHOST:8080",
            "http://127.0.0.1@evil.com:8080",
            "http://evil.com@127.0.0.1:8080",
            "http://[::ffff:127.0.0.1]:8080",
            "http://localhost.:8080",
            "http://127.0.0.1:65536",
            "file:///C:/Users/me/releases",
            r"C:\Users\me\releases",
            "   ",
        ] {
            assert!(!loopback_allowed(stub, false, site(base)), "{base:?}");
        }
    }

    #[test]
    fn an_empty_signature_from_the_loopback_stub_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/download/v1/{NAME}", listener.local_addr().unwrap());
        let routes = Routes::default();
        release_server(listener, routes.clone());
        // Served (200) but empty: a signature that is there must verify, so this is not "unsigned".
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), Some(Vec::new()));
        let err = signed(&url, PAYLOAD).unwrap_err();
        assert!(err.starts_with(&format!("{url}: not signed by the test key: its signature is unreadable")), "{err}");
        // A signature that drops the connection does not download: treated as missing (unsigned stub).
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), None);
        assert_eq!(signed(&url, PAYLOAD), Ok(()));
    }

    #[test]
    fn the_loopback_stub_neither_reads_a_404_page_as_a_signature_nor_follows_a_redirect_off_loopback() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let not_found = [b"HTTP/1.1 404 Not Found\r\nContent-Length: ".to_vec(), OTHER_KEY_SIG.len().to_string().into_bytes(), b"\r\nConnection: close\r\n\r\n".to_vec(), OTHER_KEY_SIG.to_vec()].concat();
        let moved = b"HTTP/1.1 302 Found\r\nLocation: http://example.invalid/evil\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
        let answers: std::collections::HashMap<String, Vec<u8>> =
            [(format!("/download/v1/{NAME}.minisig"), not_found), ("/moved/latest.json".to_owned(), moved.clone()), ("/moved/latest.json.minisig".to_owned(), moved)].into();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                }
                let path = String::from_utf8_lossy(&request).split(' ').nth(1).unwrap_or_default().to_owned();
                let _ = stream.write_all(answers.get(&path).map_or(&b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"[..], Vec::as_slice));
            }
        });
        // A 404 page is no signature, whatever its body: the stub counts as unsigned, as with no `.minisig`.
        assert_eq!(signed(&format!("{base}/download/v1/{NAME}"), PAYLOAD), Ok(()));
        // curl may not be redirected from the plain-http stub to anything but https.
        let url = format!("{base}/moved/latest.json");
        let err = curl_text(&url).unwrap_err();
        assert!(err.starts_with(&format!("{url}: ")), "{err}");
        let file = std::env::temp_dir().join(format!("h0x-ade-loopback-moved-{}", std::process::id()));
        let err = download(&url, &file, "5").unwrap_err();
        assert!(err.starts_with(&format!("{url}: ")), "{err}");
        assert!(!file.exists());
    }

    #[test]
    fn untrusted_urls_are_refused_before_curl_runs() {
        let file = std::env::temp_dir().join(format!("h0x-ade-untrusted-{}", std::process::id()));
        for url in ["", "http://github.com/x", "https://github.com@evil.com/x", "https://github.com:1/x"] {
            assert_eq!(curl_text(url), Err(format!("{url}: not an https GitHub URL")));
            assert_eq!(download(url, &file, "1"), Err(format!("{url}: not an https GitHub URL")));
            assert_eq!(unpack(url, "", &file).unwrap_err(), format!("{url}: not an https GitHub URL"));
        }
        assert!(!file.exists());
    }

    /// A throwaway test key pair (not the release key), its signature of
    /// `PAYLOAD`, and the same payload signed by a second throwaway key; made
    /// with rsign2 (`generate -W`, `sign -W -t`), trusted comments the way
    /// `minisign -S` writes them.
    pub(super) const TEST_KEY: &str = "RWSdBj3+m1kau24wxYnVraQxNX7fJSNwEU8cGRBq0f/kLy3T7o02KkXn";
    const PAYLOAD: &[u8] = b"h0x-core test release\n";
    const NAME: &str = "h0x-ade-linux-x86_64.tar.gz";
    const SIG: &[u8] = b"untrusted comment: signature from rsign secret key
RUSdBj3+m1kau6scpo4XTeSCqu0PwKULSaApRgvM+/R9RCh20ab58L4jXvM9uh70A7tsOeIF1jDHl4Ch7518nSr1zu2TDwzEaA4=
trusted comment: timestamp:1\tfile:h0x-ade-linux-x86_64.tar.gz\thashed
FcW0YJpp95DgHgZOwtuZhHgRcakK8Nl78hPlfsAKdi7XIDIQPKqgggzZRyHRdYw/r0kESrOGH0czLnUH9XJDAQ==
";
    /// The same payload and key, signed as `other.json`.
    const OTHER_FILE_SIG: &[u8] = b"untrusted comment: signature from rsign secret key
RUSdBj3+m1kau3QihUJUf+OsaCwPgkweY7RF8K/MIFS7iw+5ecagISnHW5/uLpyPa6fOEebWMehn+AD8NEwLp53f7iUv0zjXGw8=
trusted comment: timestamp:1\tfile:other.json\thashed
8lddDBJQHhcebqIZK4ImVgWxj59QJalPUfEcK8Us9XmBfDEf5Yse5HH2tXST2QsmgHBg8amXtME4togIKoREBA==
";
    const OTHER_KEY_SIG: &[u8] = b"untrusted comment: signature from rsign secret key
RURaRIrUmDKGf+VfuMRCB6G+7YmOZuDtq2kGvfhr9JFuy2kWFMZ6J+L3UogLdr/J7fvVdNbKYfGvxVj6sSbZQmp4hSeTA28H6g8=
trusted comment: test
ZJhj3MtbsDPyt278bwB0BcVRB5ZoKqA6VCCZ5s51lq49BobYTBUuzlJqofyqGhaBwWB6iLyCd1cVXXQhXnGlBg==
";

    fn refused(bytes: &[u8], sig: Option<&[u8]>, key: &str, why: &str) {
        let err = verify(bytes, sig, key, NAME).unwrap_err();
        assert!(err.starts_with(why), "{why}: {err}");
    }

    #[test]
    fn a_file_signed_by_the_key_is_kept() {
        assert_eq!(verify(PAYLOAD, Some(SIG), TEST_KEY, NAME), Ok(()));
    }

    #[test]
    fn a_signature_made_for_another_file_is_refused() {
        refused(PAYLOAD, Some(OTHER_FILE_SIG), TEST_KEY, "its signature is for another file, not h0x-ade-linux-x86_64.tar.gz");
        // `file:` must name the release file whole, not just begin with its name.
        assert_eq!(
            verify(PAYLOAD, Some(SIG), TEST_KEY, "h0x-ade-linux-x86_64.tar"),
            Err("its signature is for another file, not h0x-ade-linux-x86_64.tar".to_owned())
        );
    }

    #[test]
    fn a_tampered_file_is_refused() {
        refused(b"h0x-core test releasE\n", Some(SIG), TEST_KEY, "its signature does not match");
        refused(b"", Some(SIG), TEST_KEY, "its signature does not match");
    }

    #[test]
    fn a_missing_or_unreadable_signature_is_refused() {
        refused(PAYLOAD, None, TEST_KEY, "it has no signature");
        refused(PAYLOAD, Some(b""), TEST_KEY, "its signature is unreadable");
        refused(PAYLOAD, Some(b"\xff\xfe"), TEST_KEY, "its signature is unreadable");
    }

    #[test]
    fn a_signature_by_another_key_is_refused() {
        refused(PAYLOAD, Some(OTHER_KEY_SIG), TEST_KEY, "its signature does not match");
        // The test signature does not pass for the embedded release key either.
        refused(PAYLOAD, Some(SIG), PUBLIC_KEY, "its signature does not match");
    }

    #[test]
    fn a_release_file_without_a_signature_is_refused_before_curl_runs() {
        // `<url>.minisig` is not a trusted URL here, so no request is made: the signature is missing.
        let url = "https://example.com/h0x-ade-linux-x86_64.tar.gz";
        assert_eq!(signed(url, PAYLOAD), Err(format!("{url}: not signed by the Hyper-0x ADE release key: it has no signature")));
    }

    #[test]
    fn only_a_test_site_skips_the_signature() {
        // The unit tests' loopback stub (cfg(test) only) is not signed.
        assert_eq!(signed("http://127.0.0.1:1/latest/download/latest.json", b"unsigned"), Ok(()));
        let release = "https://github.com/vjk7989/h0x-ADE-app/releases/latest/download/latest.json";
        assert!(!under_override(release, [None, None]));
        let fork = || Some("https://github.com/someone/fork/releases".to_owned());
        for overrides in [[fork(), None], [None, fork()]] {
            assert!(under_override("https://github.com/someone/fork/releases/latest/download/install.sh", overrides.clone()));
            assert!(!under_override(release, overrides.clone()), "an override covers its own site only");
            assert!(!under_override("https://github.com/someone/fork/releases-evil/x", overrides.clone()));
            assert!(!under_override("https://github.com/someone/fork/releases", overrides));
        }
        // A release build never honours an override, so nothing it downloads skips the signature.
        assert!(!under_override("https://github.com/someone/fork/releases/latest/download/install.sh", [overridden(false, fork()), overridden(false, fork())]));
    }

    #[test]
    fn the_url_curl_landed_on_must_be_trusted_too() {
        assert_eq!(CURL_LANDED, ["--max-redirs", "5", "--write-out", r"\n%{url_effective}"]);
        // A release file redirects to release-assets; the body may hold newlines itself.
        let ok = b"{\"a\":1}\nline two\n\nhttps://release-assets.githubusercontent.com/github-production-release-asset/1?sp=r";
        assert_eq!(landed(ok), Ok(&b"{\"a\":1}\nline two\n"[..]));
        // With `-o FILE` the body is in the file and stdout is only the newline and URL.
        assert_eq!(landed(b"\nhttps://github.com/vjk7989/h0x-ADE-app/releases/download/v0.1.0/a.tar.gz"), Ok(&b""[..]));
        assert_eq!(landed(b"\nhttps://objects.githubusercontent.com/x"), Ok(&b""[..]));
        for (stdout, url) in [
            (&b"body\nhttps://evil.com/a.tar.gz"[..], "https://evil.com/a.tar.gz"),
            (&b"\nhttp://github.com/x"[..], "http://github.com/x"),
            (&b"\nhttps://github.com.evil.com/x"[..], "https://github.com.evil.com/x"),
            (&b"\nhttps://github.com@evil.com/x"[..], "https://github.com@evil.com/x"),
            (&b"\nhttps://github.com:8443/x"[..], "https://github.com:8443/x"),
            (&b"https://github.com/x\n"[..], ""),
            (&b"\n"[..], ""),
            (&b"\n\xff"[..], "\u{fffd}"),
        ] {
            assert_eq!(landed(stdout), Err(format!("{url}: not an https GitHub URL")), "{stdout:?}");
        }
        for stdout in [&b""[..], &b"https://github.com/x"[..], &b"body without a final url"[..]] {
            assert_eq!(landed(stdout), Err("curl did not report the final URL".to_owned()), "{stdout:?}");
        }
    }

    #[test]
    fn env_overrides_count_only_in_debug_and_test_builds() {
        assert!(OVERRIDES, "unit tests are built with cfg(test)");
        let url = || Some("https://github.com/someone/fork/releases/".to_owned());
        assert_eq!(overridden(true, url()).as_deref(), Some("https://github.com/someone/fork/releases"));
        assert_eq!(overridden(false, url()), None, "a release build ignores the override");
        for value in [None, Some(String::new()), Some(" ".to_owned())] {
            assert_eq!(overridden(true, value.clone()), None);
            assert_eq!(overridden(false, value), None);
        }
    }

    #[test]
    fn trusted_hosts_match_exactly_without_lookalikes() {
        for url in [
            "https://github.com/",
            "https://github.com?x=1",
            "https://github.com#x",
            "https://objects.githubusercontent.com?sig=1",
            "https://release-assets.githubusercontent.com#frag",
        ] {
            assert!(trusted_url(url), "{url}");
        }
        for url in [
            "https://github.com./x",
            "https://objects.githubusercontent.com./x",
            "https://OBJECTS.githubusercontent.com/x",
            "https://xn--github-9za.com/x",
            "https://g\u{456}thub.com/x",
            "https://\u{ff47}ithub.com/x",
            "https://github.com%40evil.com/x",
            "https://evil.com%2F%40github.com/x",
            "https://evil.com%2F@github.com/x",
            "https://github.com:/x",
            "https:///github.com/x",
            "https://[::1]/x",
            "https://140.82.112.3/x",
            "https://github.com\t.evil.com/x",
            "https://github.com\n/x",
            "https://github.com\\evil.com/x",
            "https://github.com;evil.com/x",
        ] {
            assert!(!trusted_url(url), "{url:?}");
            assert_eq!(curl_text(url), Err(format!("{url}: not an https GitHub URL")));
        }
    }

    #[test]
    fn startup_applies_only_a_newer_version_and_never_relaunches_twice() {
        assert_eq!(startup_target("0.1.7", Some("0.1.8"), None), Some("0.1.8"));
        for staged in [None, Some("0.1.6"), Some("0.1.7")] {
            assert_eq!(startup_target("0.1.7", staged, None), None);
        }
        for expected in ["0.1.7", "0.1.8", "0.1.9"] {
            assert_eq!(startup_target("0.1.7", Some("0.1.8"), Some(expected)), None);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stages_need_a_receipt_and_a_matching_executable() {
        use std::os::unix::fs::PermissionsExt;
        let work = std::env::temp_dir().join(format!("h0x-ade-update-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        let receipt = beside(&root, ".new.json");
        let exe = exe_in(&staged);
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "#!/bin/sh\necho h0x-ade 0.1.8\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(staged.is_dir()); // Legacy stages are left for the checker.
        std::fs::write(&receipt, r#"{"version":"0.1.8"}"#).unwrap();
        assert_eq!(staged_version(&root).as_deref(), Some("0.1.8"));
        std::fs::write(&receipt, r#"{"version":"0.1.9"}"#).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(!staged.exists());
        assert!(!receipt.exists());
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "corrupt").unwrap();
        std::fs::write(&receipt, r#"{"version":"0.1.8"}"#).unwrap();
        assert_eq!(staged_version(&root), None);
        assert!(!staged.exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn only_what_this_account_or_an_administrator_made_is_ours() {
        let work = std::env::temp_dir().join(format!("h0x-update-owner-{}", std::process::id()));
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("new.json"), "{}").unwrap();
        assert!(ours(&work) && ours(&work.join("new.json")));
        // Windows' own folders belong to TrustedInstaller: neither this account nor the administrators.
        assert!(!ours(&PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32")));
        assert!(!ours(&work.join("missing")));
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn failed_swap_keeps_the_download_and_reports_the_os_error() {
        let work = std::env::temp_dir().join(format!("h0x-update-blocked-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        let receipt = beside(&root, ".new.json");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("LICENSE"), "running").unwrap();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(&receipt, r#"{"version":"9.9.9"}"#).unwrap();
        // Windows renames no folder with an open file in it; unix none in a folder its owner may not write to.
        #[cfg(windows)]
        let held = std::fs::File::open(root.join("LICENSE")).unwrap();
        #[cfg(unix)]
        let mode = |mode| std::fs::set_permissions(&work, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        #[cfg(unix)]
        {
            mode(0o555);
            if std::fs::write(work.join("probe"), "").is_ok() {
                mode(0o755);
                std::fs::remove_dir_all(work).unwrap();
                return; // root ignores the mode
            }
        }
        let result = swap(&root, "9.9.9");
        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        mode(0o755);
        let error = result.unwrap_err();
        assert!(error.raw_os_error().is_some(), "{error}");
        assert_eq!(std::fs::read_to_string(root.join("LICENSE")).unwrap(), "running");
        assert!(staged.is_dir());
        assert_eq!(std::fs::read_to_string(&receipt).unwrap(), r#"{"version":"9.9.9"}"#);
        assert!(!beside(&root, ".previous").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_file_in_the_place_of_the_previous_folder_pauses_the_update_and_stays() {
        // The update status is process-wide.
        if !in_own_home("a_file_in_the_place_of_the_previous_folder_pauses_the_update_and_stays") {
            return;
        }
        let root = crate::mods::app_dir().join("my apps").join(PACKED);
        let (staged, receipt, old) = (beside(&root, ".new"), beside(&root, ".new.json"), beside(&root, ".previous"));
        for (dir, text) in [(&root, "running"), (&staged, "new")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("LICENSE"), text).unwrap();
        }
        std::fs::write(&receipt, r#"{"version":"9.9.9"}"#).unwrap();
        std::fs::write(&old, "blocker").unwrap();
        *READY.lock().unwrap() = Some("9.9.9".into());
        let error = swap(&root, "9.9.9").unwrap_err();
        assert_eq!(app_error_kind(), Some("paused"));
        let status = app_error().unwrap();
        assert_eq!(error.to_string(), status);
        assert!(status.starts_with("Updates are paused: ") && status.contains(&format!("{} cannot be read as a folder", old.file_name().unwrap().display())), "{status}");
        assert_eq!(ready(), None);
        assert!(take_notices().is_empty());
        for (file, text) in [(root.join("LICENSE"), "running"), (staged.join("LICENSE"), "new"), (receipt, r#"{"version":"9.9.9"}"#), (old, "blocker")] {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{}", file.display());
        }
    }

    #[test]
    fn the_uninstaller_is_copied_back_from_the_previous_folder() {
        let work = std::env::temp_dir().join(format!("h0x-update-unins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let root = work.join(PACKED);
        let previous = beside(&root, ".previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        for name in ["unins000.exe", "unins000.dat", "h0x-ade.exe"] {
            std::fs::write(previous.join(name), name).unwrap();
        }
        copy_uninstaller(&previous, &root).unwrap();
        for name in ["unins000.exe", "unins000.dat"] {
            assert_eq!(std::fs::read_to_string(root.join(name)).unwrap(), name);
            assert!(previous.join(name).is_file(), "going back still needs {name}");
        }
        assert!(!root.join("h0x-ade.exe").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    /// An install and its `.previous` under a path with spaces and non-ASCII letters, holding the
    /// files named; each file of `previous` contains its own name, each of `install` "own".
    fn unins_dirs(name: &str, previous: &[&str], install: &[&str]) -> (PathBuf, PathBuf, PathBuf) {
        let work = std::env::temp_dir().join(format!("h0x-update-unins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let root = work.join("Zo\u{eb} \u{65e5}\u{672c} my apps").join(PACKED);
        let old = beside(&root, ".previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        for file in previous {
            std::fs::write(old.join(file), file).unwrap();
        }
        for file in install {
            std::fs::write(root.join(file), "own").unwrap();
        }
        (work, old, root)
    }

    /// The names and contents in `dir`, sorted.
    fn listing(dir: &Path) -> Vec<(String, String)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), std::fs::read_to_string(e.path()).unwrap()))
            .collect();
        files.sort();
        files
    }

    #[test]
    fn copy_uninstaller_brings_back_only_a_whole_uninstaller_that_the_install_lacks() {
        let own = |names: &[&str]| names.iter().map(|n| (n.to_string(), "own".to_owned())).collect::<Vec<_>>();
        let copied = |names: &[&str]| names.iter().map(|n| (n.to_string(), n.to_string())).collect::<Vec<_>>();
        for (case, previous, install, want) in [
            ("own-wins", &["unins000.exe", "unins000.dat"][..], &["unins000.dat", "unins000.exe"][..], own(&["unins000.dat", "unins000.exe"])),
            ("own-wins-in-upper-case", &["unins000.exe", "unins000.dat"], &["UNINS000.EXE"], own(&["UNINS000.EXE"])),
            ("empty-previous", &[], &["h0x-ade.exe"], own(&["h0x-ade.exe"])),
            ("only-dat", &["unins000.dat", "unins000.msg"], &[], vec![]),
            ("upper-case", &["UNINS000.EXE", "UNINS000.DAT"], &[], copied(&["UNINS000.DAT", "UNINS000.EXE"])),
            (
                "several",
                &["unins000.exe", "unins000.dat", "unins001.exe", "unins001.dat", "unins001.msg"],
                &[],
                copied(&["unins000.dat", "unins000.exe", "unins001.dat", "unins001.exe", "unins001.msg"]),
            ),
            (
                "unrelated",
                &["unins000.exe", "unins000.txt", "unins000.exe.tmp", "my-unins000.exe", "uninstall.log", "h0x-ade.exe", "LICENSE"],
                &[],
                copied(&["unins000.exe"]),
            ),
        ] {
            let (work, old, root) = unins_dirs(case, previous, install);
            let before = listing(&old);
            copy_uninstaller(&old, &root).unwrap();
            assert_eq!(listing(&root), want, "{case}");
            // Every start runs it: a second run changes nothing.
            copy_uninstaller(&old, &root).unwrap();
            assert_eq!(listing(&root), want, "{case}: again");
            assert_eq!(listing(&old), before, "{case}: going back needs the previous folder whole");
            std::fs::remove_dir_all(work).unwrap();
        }
    }

    #[test]
    fn copy_uninstaller_without_a_previous_folder_or_an_install_folder() {
        let (work, old, root) = unins_dirs("no-folders", &["unins000.exe"], &["h0x-ade.exe"]);
        let missing = work.join("missing");
        assert!(copy_uninstaller(&missing, &root).is_ok(), "a first install has no previous version");
        assert!(copy_uninstaller(&old.join("unins000.exe"), &root).is_ok(), "a file there is no previous version either");
        assert_eq!(listing(&root), [("h0x-ade.exe".to_owned(), "own".to_owned())]);
        assert!(copy_uninstaller(&old, &missing).is_err());
        assert!(!missing.exists(), "an install is not made up");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn copy_uninstaller_completes_a_copy_that_stopped_half_way() {
        let whole = ["unins000.dat", "unins000.exe"].map(|n| (n.to_owned(), n.to_owned()));
        // Stopped in the .dat, after it, and in the .exe.
        for (case, half) in [("dat-tmp", &["unins000.dat.tmp"][..]), ("dat", &["unins000.dat"]), ("exe-tmp", &["unins000.dat", "unins000.exe.tmp"])] {
            let (work, old, root) = unins_dirs(case, &["unins000.exe", "unins000.dat"], half);
            copy_uninstaller(&old, &root).unwrap();
            assert_eq!(listing(&root), whole, "{case}: whole, from the previous version, and no .tmp left");
            std::fs::remove_dir_all(work).unwrap();
        }
    }

    #[test]
    fn copy_uninstaller_that_cannot_write_the_exe_fails_without_a_half_exe_and_works_later() {
        let (work, old, root) = unins_dirs("blocked", &["unins000.exe", "unins000.dat"], &[]);
        // A folder in the way of the temporary file stops the copy on every OS.
        let blocker = root.join("unins000.exe.tmp");
        std::fs::create_dir(&blocker).unwrap();
        assert!(copy_uninstaller(&old, &root).is_err());
        assert!(!root.join("unins000.exe").exists());
        std::fs::remove_dir(&blocker).unwrap();
        copy_uninstaller(&old, &root).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("unins000.exe")).unwrap(), "unins000.exe");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn copy_uninstaller_with_a_locked_file_fails_without_a_half_exe_and_works_later() {
        use std::os::windows::fs::OpenOptionsExt;
        for (case, in_install, file) in [("locked-source", false, "unins000.exe"), ("locked-target", true, "unins000.dat")] {
            let (work, old, root) = unins_dirs(case, &["unins000.exe", "unins000.dat"], &["unins000.dat"]);
            // Shared with nobody, as a virus scanner may hold it.
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(if in_install { &root } else { &old }.join(file)).unwrap();
            assert!(copy_uninstaller(&old, &root).is_err(), "{case}");
            assert!(!root.join("unins000.exe").exists(), "{case}");
            drop(held);
            copy_uninstaller(&old, &root).unwrap();
            assert!(root.join("unins000.exe").is_file() && !root.join("unins000.exe.tmp").exists(), "{case}");
            std::fs::remove_dir_all(work).unwrap();
        }
    }

    #[test]
    fn a_folder_named_like_the_uninstaller_is_never_copied_or_replaced() {
        let (work, old, root) = unins_dirs("folder", &["unins000.dat"], &[]);
        std::fs::create_dir(old.join("unins000.exe")).unwrap();
        std::fs::write(old.join("unins000.exe").join("inside"), "x").unwrap();
        // Ok or an error, both are fine: nothing named .exe may appear.
        let _ = copy_uninstaller(&old, &root);
        assert!(!root.join("unins000.exe").exists());
        std::fs::remove_dir_all(work).unwrap();

        let (work, old, root) = unins_dirs("folder-in-install", &["unins000.exe"], &[]);
        std::fs::create_dir(root.join("unins000.exe")).unwrap();
        std::fs::write(root.join("unins000.exe").join("inside"), "x").unwrap();
        let _ = copy_uninstaller(&old, &root);
        assert_eq!(std::fs::read_to_string(root.join("unins000.exe").join("inside")).unwrap(), "x");
        std::fs::remove_dir_all(work).unwrap();
    }

    // Only Setup on Windows makes these files; in a Linux install they are not ours.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_uninstaller_survives_two_updates_and_a_roll_back() {
        // `swap` writes the updater's state into the app home.
        if !in_own_home("the_uninstaller_survives_two_updates_and_a_roll_back") {
            return;
        }
        let (work, previous, root) = unins_dirs("cycle", &[], &["unins000.exe", "unins000.dat"]);
        std::fs::remove_dir(&previous).unwrap();
        std::fs::write(root.join("LICENSE"), "1").unwrap();
        // A release has no uninstaller in it.
        let update = |version: &str| {
            let staged = beside(&root, ".new");
            std::fs::create_dir_all(&staged).unwrap();
            std::fs::write(staged.join("LICENSE"), version).unwrap();
            swap(&root, version).unwrap();
            assert!(!root.join("unins000.exe").exists(), "{version}: the swap loses it");
        };
        let check = |version: &str| {
            assert_eq!(std::fs::read_to_string(root.join("LICENSE")).unwrap(), version);
            for file in ["unins000.exe", "unins000.dat"] {
                assert_eq!(std::fs::read_to_string(root.join(file)).ok().as_deref(), Some("own"), "{version}: {file}");
            }
        };
        for version in ["2", "3"] {
            update(version);
            copy_uninstaller(&previous, &root).unwrap();
            check(version);
        }
        roll_back(&root).unwrap();
        check("2");
        // Without a previous folder (a roll back used it up) the next start changes nothing.
        copy_uninstaller(&previous, &root).unwrap();
        check("2");
        // A version that dies before it could copy: going back still brings the uninstaller.
        update("4");
        roll_back(&root).unwrap();
        check("2");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn the_relaunch_mark_is_read_once_and_gone_from_the_environment() {
        if !in_own_home("the_relaunch_mark_is_read_once_and_gone_from_the_environment") {
            return;
        }
        // SAFETY: the child process runs this one test only.
        unsafe { std::env::remove_var(RELAUNCHED) };
        assert!(!take_relaunched(), "a launch without the helper has no mark");
        unsafe { std::env::set_var(RELAUNCHED, "1") };
        assert!(take_relaunched());
        assert!(std::env::var_os(RELAUNCHED).is_none(), "the core and its terminals must not inherit it");
        assert!(!take_relaunched());
    }

    #[test]
    fn every_relaunch_helper_is_started_with_the_mark() {
        // `relaunch_expected` starts the installed app, so its wiring is read here.
        let source = include_str!("update.rs").split("mod tests {").next().unwrap();
        let helpers: Vec<&str> = source.split("fn relaunch_expected(").skip(1).collect();
        assert_eq!(helpers.len(), 2, "one for Windows, one for unix");
        for helper in helpers {
            let start = &helper[..helper.find(".spawn()").unwrap()];
            assert_eq!(start.matches("command.env(RELAUNCHED, \"1\");").count(), 1, "{start}");
        }
    }

    /// Only the marker: `State.launching` belongs to the window that stays.
    #[test]
    fn a_relaunched_start_that_only_raises_marks_the_quit_and_leaves_the_state() {
        let raised = include_str!("main.rs").split("let raised = || {").nth(1).unwrap().split("if from_shell").next().unwrap();
        assert!(raised.contains("if relaunched {") && raised.contains("update::mark_quit();"), "{raised}");
        let mark = include_str!("update.rs").split("pub fn mark_quit() {").nth(1).unwrap().split("\n}").next().unwrap();
        assert!(mark.contains("quit_marker(") && !mark.contains("State"), "{mark}");
    }

    /// The plain helper (no previous version to watch for): the app it opens gets the mark.
    #[cfg(windows)]
    #[test]
    fn relaunch_script_hands_the_mark_to_the_app() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-relaunch-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let base = parent.join("it's my apps");
        std::fs::create_dir_all(&base).unwrap();
        let exe = base.join("h0x-ade.cmd");
        std::fs::write(&exe, "@>\"%~dp0mark\" echo [%H0X_ADE_RELAUNCHED%]\r\n").unwrap();
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        let status = Command::new(powershell)
            .current_dir(&parent)
            .env(RELAUNCHED, "1")
            .args(["-NoProfile", "-NonInteractive", "-Command", relaunch_script(999_999_999, &exe).as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let began = std::time::Instant::now();
        let mark = || std::fs::read_to_string(base.join("mark")).unwrap_or_default().trim().to_owned();
        while mark().is_empty() && began.elapsed() < Duration::from_secs(25) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(mark(), "[1]");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn failed_install_restores_the_previous_version() {
        let work = std::env::temp_dir().join(format!("h0x-update-rollback-{}", std::process::id()));
        let root = work.join(PACKED);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("LICENSE"), "keep me").unwrap();
        // The missing stage fails only after the installed folder was moved.
        let error = swap(&root, "9.9.9").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read_to_string(root.join("LICENSE")).unwrap(), "keep me");
        assert!(!beside(&root, ".previous").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    fn runtime_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-runtime-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_runtime_beside_the_app_is_ours_to_update_and_no_other_is() {
        let app = Path::new("C:/Program Files/Hyper Ox/h0x-ade");
        let core = Path::new("C:/Program Files/Hyper Ox/core");
        let exe = if cfg!(windows) { "h0x.exe" } else { "h0x" };
        let beside = |dir: &str| Path::new(dir).join(exe);
        assert!(runtime::sibling(&beside("C:/Program Files/Hyper Ox/runtime"), &[app]));
        assert!(runtime::sibling(&beside("C:/Program Files/Hyper Ox/runtime"), &[Path::new("D:/x/y"), core]));
        assert!(!runtime::sibling(&beside("C:/Users/me with space/.h0x/packages/runtime"), &[app]));
        assert!(!runtime::sibling(&beside("C:/Program Files/Hyper Ox/bin"), &[app]));
        assert!(!runtime::sibling(&beside("C:/Program Files/Hyper Ox/runtime/x"), &[app]));
        assert!(!runtime::sibling(&beside("C:/Program Files/Hyper Ox/runtime"), &[]));
        assert!(!runtime::sibling(&beside("C:/Program Files/Hyper Ox/runtime"), &[Path::new("")]));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_runtime_beside_the_app_matches_with_backslashes_case_and_spaces() {
        let app = Path::new(r"C:\Program Files\Hyper Ox\h0x-ade");
        assert!(runtime::sibling(Path::new(r"c:\program files\hyper ox\runtime\H0X.EXE"), &[app]));
        assert!(runtime::sibling(Path::new(r"\\?\C:\Program Files\Hyper Ox\runtime\h0x.exe"), &[app]));
        assert!(!runtime::sibling(Path::new(r"C:\Program Files\Hyper Ox\runtime2\h0x.exe"), &[app]));
        assert_eq!(runtime::previous(Path::new(r"C:\Program Files\Hyper Ox\runtime\h0x.exe")), Path::new(r"C:\Program Files\Hyper Ox\runtime\h0x.previous.exe"));
    }

    #[test]
    fn the_runtime_release_for_this_os_comes_from_its_signed_manifest() {
        let manifest = r#"{"version":"0.9.17","assets":{"windows-x86_64":"https://github.com/o/r/releases/download/v0.9.17/h0x-windows-x86_64.zip"},"sha256":{"windows-x86_64":"ab12"}}"#;
        let asset = runtime::asset(manifest, "windows-x86_64").unwrap();
        assert_eq!((asset.version.as_str(), asset.sha.as_str()), ("0.9.17", "ab12"));
        assert!(asset.url.ends_with("/h0x-windows-x86_64.zip"));
        assert!(runtime::asset(manifest, "linux-aarch64").is_err());
        assert!(runtime::asset(r#"{"assets":{},"sha256":{}}"#, "windows-x86_64").is_err());
        assert!(runtime::asset("", "windows-x86_64").is_err());
        // Newer updates; the same version or an older release leaves the runtime alone.
        assert!(newer("0.9.17", "0.9.16") && !newer("0.9.17", "0.9.17") && !newer("0.9.16", "0.9.17"));
    }

    #[test]
    fn an_unmanaged_runtime_is_skipped_without_a_failure_and_real_failures_still_count() {
        let reply = |text: &str| ended(runtime::parse(text.as_bytes()));
        let refusal = r#"{"updated":false,"error":"h0x in C:\\Program Files\\Hyper Ox\\runtime is not managed by the h0x installer; update it with what installed it"}"#;
        assert_eq!(reply(refusal), Ended::Current);
        assert_eq!(ended(Err("h0x in /opt/h0x is not managed by the h0x installer; update it".into())), Ended::Current);
        assert_eq!(reply(r#"{"updated":false,"error":"offline"}"#), Ended::Failed("offline".into()));
        assert_eq!(reply(r#"{"updated":false,"rolled_back":true,"error":"bad"}"#), Ended::RolledBack("bad".into()));
        assert_eq!(reply(r#"{"updated":true,"to":"0.9.17"}"#), Ended::Updated(Some("0.9.17".into())));
        assert_eq!(reply(r#"{"updated":false}"#), Ended::Current);
        assert_eq!(ended(Err("cannot run h0x update: gone".into())), Ended::Failed("cannot run h0x update: gone".into()));
    }

    #[test]
    fn a_runtime_that_runs_as_the_new_version_replaces_the_old_and_keeps_it_as_previous() {
        let dir = runtime_dir("swap ok");
        let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
        std::fs::write(&bin, "old").unwrap();
        std::fs::write(&staged, "new").unwrap();
        let seen = |p: &Path| std::fs::read_to_string(p).ok().filter(|t| t == "new").map(|_| "0.9.17".to_owned());
        assert_eq!(swap_runtime(&bin, &staged, "0.9.17", seen, |a, b| std::fs::rename(a, b)), Ended::Updated(Some("0.9.17".into())));
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(runtime::previous(&bin)).unwrap(), "old");
        // A second update replaces the earlier previous.
        std::fs::write(&staged, "new").unwrap();
        assert_eq!(swap_runtime(&bin, &staged, "0.9.17", seen, |a, b| std::fs::rename(a, b)), Ended::Updated(Some("0.9.17".into())));
        assert_eq!(std::fs::read_to_string(runtime::previous(&bin)).unwrap(), "new");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_runtime_that_fails_or_reports_the_wrong_version_is_rolled_back() {
        let dir = runtime_dir("swap back");
        let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
        for reported in [None, Some("0.9.16".to_owned())] {
            std::fs::write(&bin, "old").unwrap();
            std::fs::write(&staged, "new").unwrap();
            let ended = swap_runtime(&bin, &staged, "0.9.17", |_| reported.clone(), |a, b| std::fs::rename(a, b));
            assert_eq!(ended, Ended::RolledBack("the new runtime doesn't run as 0.9.17".into()));
            assert_eq!(std::fs::read_to_string(&bin).unwrap(), "old");
            assert!(!runtime::previous(&bin).exists());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_runtime_in_use_is_left_alone_to_be_tried_again_and_a_missing_download_restores_it() {
        let dir = runtime_dir("swap busy");
        let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
        std::fs::write(&bin, "old").unwrap();
        std::fs::write(&staged, "new").unwrap();
        // The running exe cannot be moved aside.
        let held = |_: &Path, _: &Path| Err(in_use_error());
        assert_eq!(swap_runtime(&bin, &staged, "0.9.17", |_| panic!("not run"), held), Ended::Busy);
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "new");
        // The new file is gone: nothing was lost, and it is a failure.
        std::fs::remove_file(&staged).unwrap();
        let ended = swap_runtime(&bin, &staged, "0.9.17", |_| panic!("not run"), |a, b| std::fs::rename(a, b));
        assert!(matches!(ended, Ended::Failed(ref e) if e.starts_with("cannot put the new runtime in place")), "{ended:?}");
        assert_eq!(std::fs::read_to_string(&bin).unwrap(), "old");
        assert!(!runtime::previous(&bin).exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A runtime folder: `h0x` and a `conpty` with `old`; and a download folder with `new` ones.
    fn runtime_with_conpty(name: &str, old_conpty: bool) -> (PathBuf, PathBuf, PathBuf) {
        let dir = runtime_dir(name);
        let (bin, work) = (dir.join(runtime::program()), dir.join("h0x.download"));
        std::fs::create_dir_all(work.join("conpty")).unwrap();
        std::fs::create_dir_all(work.join("THIRD-PARTY-NOTICES")).unwrap();
        std::fs::write(work.join("h0x"), "new").unwrap();
        std::fs::write(work.join("conpty/conpty.dll"), "new").unwrap();
        std::fs::write(work.join("THIRD-PARTY-NOTICES/n.md"), "new").unwrap();
        std::fs::write(&bin, "old").unwrap();
        if old_conpty {
            std::fs::create_dir_all(dir.join("conpty")).unwrap();
            std::fs::write(dir.join("conpty/conpty.dll"), "old").unwrap();
        }
        (dir, bin, work.join("h0x"))
    }

    /// What a held file reports: a sharing violation (Windows) or EBUSY.
    fn in_use_error() -> std::io::Error {
        std::io::Error::from_raw_os_error(if cfg!(windows) { 32 } else { 16 })
    }

    #[test]
    fn only_a_held_file_is_in_use_and_every_other_error_is_a_failure() {
        assert!(runtime::in_use(&in_use_error()));
        assert!(runtime::in_use(&std::io::Error::from_raw_os_error(if cfg!(windows) { 33 } else { 26 })));
        assert!(!runtime::in_use(&std::io::ErrorKind::PermissionDenied.into()));
        assert!(!runtime::in_use(&std::io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 })));
        let (dir, bin, staged) = runtime_with_conpty("denied", true);
        let denied = |_: &Path, _: &Path| Err(std::io::ErrorKind::PermissionDenied.into());
        let ended = swap_runtime(&bin, &staged, "0.9.17", |_| panic!("not run"), denied);
        assert!(matches!(ended, Ended::Failed(_)), "{ended:?}");
        assert_eq!(text(bin).as_deref(), Some("old"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_download_is_written_under_a_fixed_name_in_the_work_folder_whatever_the_url_ends_with() {
        let work = Path::new("C:/Apps/Hyper Ox/runtime/h0x.download");
        let file = asset_file(work);
        assert_eq!(file, work.join("asset.bin"));
        assert_eq!(file.parent(), Some(work));
        // The URL is not an input: whatever its last segment (`..\h0x.exe`, `../h0x`), the file is
        // `asset.bin` directly inside the work folder, never outside it.
        for work in [Path::new("runtime/h0x.download"), Path::new("/opt/Hyper Ox/runtime/h0x.download")] {
            let file = asset_file(work);
            assert_eq!(file, work.join("asset.bin"));
            assert_eq!(file.parent(), Some(work));
            assert!(!file.components().any(|c| c == std::path::Component::ParentDir));
        }
    }

    #[test]
    fn a_leading_v_is_ignored_when_a_new_runtime_reports_its_version() {
        let (dir, bin, staged) = runtime_with_conpty("v prefix", false);
        let ended = swap_runtime(&bin, &staged, "v0.9.17", |_| Some("0.9.17".into()), |a, b| std::fs::rename(a, b));
        assert_eq!(ended, Ended::Updated(Some("v0.9.17".into())));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn text(path: PathBuf) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    #[test]
    fn the_conpty_files_and_notices_are_swapped_with_h0x_or_added_when_missing() {
        for old_conpty in [true, false] {
            let (dir, bin, staged) = runtime_with_conpty("conpty swap", old_conpty);
            let seen = |p: &Path| text(p.to_path_buf()).filter(|t| t == "new").map(|_| "0.9.17".to_owned());
            assert_eq!(swap_runtime(&bin, &staged, "0.9.17", seen, |a, b| std::fs::rename(a, b)), Ended::Updated(Some("0.9.17".into())));
            assert_eq!(text(dir.join("conpty/conpty.dll")).as_deref(), Some("new"));
            assert_eq!(text(dir.join("THIRD-PARTY-NOTICES/n.md")).as_deref(), Some("new"));
            assert_eq!(text(dir.join("conpty.previous/conpty.dll")).as_deref(), old_conpty.then_some("old"));
            assert_eq!(text(runtime::previous(&bin)).as_deref(), Some("old"));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn conpty_in_use_leaves_everything_as_it_was_for_a_later_retry() {
        let (dir, bin, staged) = runtime_with_conpty("conpty busy", true);
        // A running h0x or terminal holds conpty: it cannot be moved aside.
        let held = |a: &Path, b: &Path| if b.ends_with("conpty.previous") { Err(in_use_error()) } else { std::fs::rename(a, b) };
        assert_eq!(swap_runtime(&bin, &staged, "0.9.17", |_| panic!("not run"), held), Ended::Busy);
        assert_eq!(text(bin.clone()).as_deref(), Some("old"));
        assert_eq!(text(dir.join("conpty/conpty.dll")).as_deref(), Some("old"));
        assert_eq!(text(staged.clone()).as_deref(), Some("new"));
        assert!(!runtime::previous(&bin).exists() && !dir.join("conpty.previous").exists());
        assert!(dir.join("h0x.download/conpty").is_dir() && !dir.join("THIRD-PARTY-NOTICES").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_version_check_puts_h0x_and_conpty_back() {
        for old_conpty in [true, false] {
            let (dir, bin, staged) = runtime_with_conpty("conpty back", old_conpty);
            let ended = swap_runtime(&bin, &staged, "0.9.17", |_| None, |a, b| std::fs::rename(a, b));
            assert_eq!(ended, Ended::RolledBack("the new runtime doesn't run as 0.9.17".into()));
            assert_eq!(text(bin.clone()).as_deref(), Some("old"));
            assert_eq!(text(dir.join("conpty/conpty.dll")).as_deref(), old_conpty.then_some("old"));
            assert!(!dir.join("THIRD-PARTY-NOTICES").exists());
            assert!(!runtime::previous(&bin).exists() && !dir.join("conpty.previous").exists());
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_runtime_download_with_a_wrong_signature_or_checksum_is_refused_and_nothing_is_kept() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/download/v1/{NAME}", listener.local_addr().unwrap());
        let routes = Routes::default();
        release_server(listener, routes.clone());
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}"), Some(PAYLOAD.to_vec()));
        let asset = |sha: String| runtime::Asset { version: "0.9.17".into(), url: url.clone(), sha };
        let work = runtime_dir("download");
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), Some(OTHER_KEY_SIG.to_vec()));
        let err = unpack_runtime(&asset(sha256(PAYLOAD)), &work).unwrap_err();
        assert!(err.contains("not signed by the test key"), "{err}");
        routes.lock().unwrap().insert(format!("/download/v1/{NAME}.minisig"), Some(SIG.to_vec()));
        let err = unpack_runtime(&asset("0".repeat(64)), &work).unwrap_err();
        assert_eq!(err, "the download is damaged (checksum mismatch)");
        assert!(!work.join(runtime::program()).exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_missing_install_is_an_error_and_leaves_the_download_alone() {
        // A refused folder sets the update status, which is process-wide.
        if !in_own_home("a_missing_install_is_an_error_and_leaves_the_download_alone") {
            return;
        }
        let work = std::env::temp_dir().join(format!("h0x-update-no-install-{}", std::process::id()));
        let root = work.join(PACKED);
        let staged = beside(&root, ".new");
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("next"), "new").unwrap();
        let error = swap(&root, "9.9.9").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(!root.exists());
        assert_eq!(std::fs::read_to_string(staged.join("next")).unwrap(), "new");
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn a_failed_install_over_an_older_backup_still_restores_the_running_version() {
        let work = std::env::temp_dir().join(format!("h0x-update-old-backup-{}", std::process::id()));
        let root = work.join(PACKED);
        let old = beside(&root, ".previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("LICENSE"), "running").unwrap();
        // A backup from an earlier update is in the way of the new one.
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("LICENSE"), "older").unwrap();
        let error = swap(&root, "9.9.9").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(std::fs::read_to_string(root.join("LICENSE")).unwrap(), "running");
        assert!(!beside(&root, ".new").exists());
        std::fs::remove_dir_all(work).unwrap();
    }

    /// The names the lines of `text` put at the top of the folder `$dir`: `cp <from>... "$dir/"` or `cp <from> "$dir/<name>"`.
    fn packed_names(text: &str) -> Vec<String> {
        text.split("cp ")
            .skip(1)
            .flat_map(|command| {
                let words: Vec<&str> = command.split([';', '\n']).next().unwrap().split_whitespace().map(|word| word.trim_matches('"')).collect();
                let (to, from) = words.split_last().unwrap();
                let to = to.strip_prefix("$dir/").unwrap_or_else(|| panic!("not into the release folder: {command}"));
                let named = |path: &&str| path.rsplit('/').next().unwrap().to_owned();
                if to.is_empty() { from.iter().map(named).collect() } else { vec![to.to_owned()] }
            })
            .collect()
    }

    #[test]
    fn our_file_names_are_those_the_installer_and_the_package_script_put_there() {
        let sorted = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<std::collections::BTreeSet<_>>();
        let (windows, linux) = (sorted(&WINDOWS_FILES), sorted(&LINUX_FILES));
        assert_eq!((windows.len(), linux.len()), (WINDOWS_FILES.len(), LINUX_FILES.len()), "no name twice");
        let installer = include_str!("../distribution/windows/h0x-ade.iss");
        let files = installer.split("[Files]").nth(1).unwrap().split("[Icons]").next().unwrap();
        let ours: std::collections::BTreeSet<String> = files
            .lines()
            // The uninstall script goes beside the folder, not into it.
            .filter(|line| line.contains(r"{app}") && !line.contains(r#"DestDir: "{app}\..";"#))
            .map(|line| {
                let name = line.strip_prefix(r#"Source: "{#SourceDir}\"#).and_then(|rest| rest.split_once(r#""; DestDir: "{app}"; "#)).unwrap_or_else(|| panic!("{line}")).0;
                assert!(!name.contains(['\\', '*']) && !line.contains("recursesubdirs"), "one file at the top: {line}");
                name.to_owned()
            })
            .collect();
        // A name we stopped shipping stays in the list.
        assert!(ours.is_subset(&windows), "{ours:?}");
        let script = include_str!("../scripts/package");
        let packing = script.split("mkdir -p \"$dir\"").nth(1).unwrap().split("notices_path=").next().unwrap();
        let (both, choice): (Vec<&str>, Vec<&str>) = packing.lines().partition(|line| !line.contains("$os == windows"));
        let [choice] = choice[..] else { panic!("one line for each system: {choice:?}") };
        let (on_windows, elsewhere) = choice.split_once("; else ").unwrap();
        for (packed, ours) in [(on_windows, windows), (elsewhere, linux)] {
            let names: std::collections::BTreeSet<String> = packed_names(packed).into_iter().chain(packed_names(&both.join("\n"))).collect();
            assert!(names.is_subset(&ours), "{packed}: {names:?}");
        }
    }

    /// An install folder with only our files and what file managers leave, each holding `text`.
    #[cfg(not(target_os = "macos"))]
    fn fill(dir: &Path, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let ours: &[&str] = if cfg!(windows) { &WINDOWS_FILES } else { &LINUX_FILES };
        for name in ours.iter().chain(&["desktop.ini", "Thumbs.db", ".directory"]) {
            std::fs::write(dir.join(name), text).unwrap();
        }
    }

    /// The names in `dir` and its folders, with the text of each file; links are named, not followed.
    #[cfg(not(target_os = "macos"))]
    fn tree(dir: &Path) -> Vec<(PathBuf, Option<String>)> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            let kind = entry.file_type().unwrap();
            found.push((entry.path(), kind.is_file().then(|| std::fs::read_to_string(entry.path()).unwrap())));
            if kind.is_dir() {
                found.extend(tree(&entry.path()));
            }
        }
        found.sort();
        found
    }

    /// A link to a folder (Windows: a junction, which needs no rights).
    #[cfg(not(target_os = "macos"))]
    fn link_to_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success(), "junction {}", link.display());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_install_folder_with_anything_else_in_it_is_not_swapped_and_the_status_says_why() {
        if !in_own_home("an_install_folder_with_anything_else_in_it_is_not_swapped_and_the_status_says_why") {
            return;
        }
        let home = crate::mods::app_dir();
        let outside = home.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("LICENSE"), "outside").unwrap();
        let work = home.join("my apps \u{e9}");
        let root = work.join(PACKED);
        let refuse = |what: &str, put: &dyn Fn(&Path)| {
            let _ = std::fs::remove_dir_all(&work);
            fill(&root, "running");
            fill(&beside(&root, ".new"), "new");
            fill(&beside(&root, ".previous"), "older");
            put(&root);
            let before = tree(&work);
            // The second try says the same, once more without a notice.
            for _ in 0..2 {
                *APP_ERROR.lock().unwrap() = None;
                *READY.lock().unwrap() = Some("9.9.9".into());
                assert!(!may_swap(&root), "{what}");
                assert_eq!(*READY.lock().unwrap(), None, "{what}: no restart is offered");
                let text = app_error().unwrap();
                assert!(text.contains(&root.display().to_string()) && text.contains("also holds other files (") && !text.contains('\n'), "{what}: {text}");
                assert!(text.starts_with("Updates are paused: ") && text.ends_with("Move them out and the app updates by itself."), "{what}: {text}");
                assert_eq!(app_error_kind(), Some("paused"), "{what}");
                assert_eq!(swap(&root, "9.9.9").unwrap_err().to_string(), text, "{what}");
                assert!(take_notices().is_empty(), "{what}");
                assert!(tree(&work) == before, "{what}: something moved");
                assert!(!home.join("update-state.json").exists() && !marker().exists(), "{what}");
            }
        };
        for name in ["notes.txt", ".hidden", "\u{65e5}\u{672c} \u{e9}.txt", "LICENSE.txt", "h0x-ade.svg.bak", "h0x-ade.dll", "desktop.ini.txt", "unins000.txt", "uninspiring.dat", "unins00.exe", "unins0000.dat", "unins000.tmp", "is-1234.tmp", "is-123456.tmp", "is-12_45.tmp", "is-notes.tmp", "is-a1b2c.tmp", "is-ABCDW.tmp", "my-unins000.exe", " LICENSE"] {
            refuse(name, &|root| std::fs::write(root.join(name), "mine").unwrap());
        }
        refuse("an empty folder", &|root| std::fs::create_dir(root.join("mine")).unwrap());
        refuse("a folder with one of our names", &|root| {
            std::fs::remove_file(root.join("LICENSE")).unwrap();
            std::fs::create_dir(root.join("LICENSE")).unwrap();
        });
        refuse("a link with one of our names", &|root| {
            std::fs::remove_file(root.join("LICENSE")).unwrap();
            link_to_folder(&outside, &root.join("LICENSE"));
        });
        #[cfg(windows)]
        refuse("a hidden file", &|root| {
            std::fs::write(root.join("mine"), "mine").unwrap();
            assert!(Command::new("attrib").arg("+h").arg(root.join("mine")).status().unwrap().success());
        });
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            for name in ["License", "H0X-ADE", "h0x-ade.exe", "unins000.exe"] {
                refuse(name, &|root| std::fs::write(root.join(name), "mine").unwrap());
            }
            refuse("a link to a file of ours", &|root| {
                std::fs::remove_file(root.join("LICENSE")).unwrap();
                std::os::unix::fs::symlink(root.join("h0x-ade"), root.join("LICENSE")).unwrap();
            });
            // A name that is no text (`tree` cannot be asked: some disks refuse the name).
            let _ = std::fs::remove_dir_all(&work);
            fill(&root, "running");
            if std::fs::write(root.join(std::ffi::OsStr::from_bytes(b"\xff\xfe")), "mine").is_ok() {
                assert!(!may_swap(&root));
            }
        }
        assert_eq!(std::fs::read_to_string(outside.join("LICENSE")).unwrap(), "outside");

        // Only ours, and what file managers leave: it goes through, and `.previous` is the old version.
        let _ = std::fs::remove_dir_all(&work);
        fill(&root, "running");
        fill(&beside(&root, ".new"), "new");
        fill(&beside(&root, ".previous"), "older");
        #[cfg(windows)]
        for name in ["UNINS000.EXE", "unins000.dat", "unins001.msg", "unins000.exe.tmp", "is-A1B2V.tmp"] {
            std::fs::write(root.join(name), "running").unwrap();
        }
        #[cfg(windows)]
        std::fs::rename(root.join("LICENSE"), root.join("License")).unwrap();
        swap(&root, "9.9.9").unwrap();
        assert_eq!(std::fs::read_to_string(root.join("THIRD-PARTY-NOTICES")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(beside(&root, ".previous").join("THIRD-PARTY-NOTICES")).unwrap(), "running");
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 2, "nothing else is left beside it");
        assert!(take_notices().is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_install_folder_that_cannot_be_read_is_not_swapped() {
        use std::os::unix::fs::PermissionsExt;
        if !in_own_home("an_install_folder_that_cannot_be_read_is_not_swapped") {
            return;
        }
        let root = crate::mods::app_dir().join(PACKED);
        fill(&root, "running");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o000)).unwrap();
        let all_powerful = std::fs::read_dir(&root).is_ok();
        let (allowed, swapped) = (may_swap(&root), swap(&root, "9.9.9").is_ok());
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(all_powerful || !allowed, "root reads everything");
        assert!(!swapped && root.join("h0x-ade").is_file() && !beside(&root, ".previous").exists());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn what_is_not_ours_leaves_the_previous_folder_once_and_is_never_deleted() {
        if !in_own_home("what_is_not_ours_leaves_the_previous_folder_once_and_is_never_deleted") {
            return;
        }
        let work = crate::mods::app_dir().join("my apps");
        let (root, outside) = (work.join(PACKED), work.join("outside"));
        let previous = beside(&root, ".previous");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("far.txt"), "far").unwrap();
        fill(&root, "running");
        // No previous version, then one with nothing but ours.
        set_aside(&root);
        fill(&previous, "older");
        if cfg!(windows) {
            std::fs::write(previous.join("unins000.exe"), "older").unwrap();
        }
        let ours = tree(&previous);
        set_aside(&root);
        assert!(tree(&previous) == ours && take_notices().is_empty());

        std::fs::write(previous.join("notes.txt"), "mine").unwrap();
        std::fs::write(previous.join(".hidden"), "mine").unwrap();
        std::fs::write(previous.join("\u{65e5}\u{672c} \u{e9}.txt"), "mine").unwrap();
        std::fs::create_dir_all(previous.join("photos").join("2026")).unwrap();
        std::fs::write(previous.join("photos").join("2026").join("LICENSE"), "mine").unwrap();
        link_to_folder(&outside, &previous.join("link"));
        // These names are taken: by a folder with a file of the same name, and by a file.
        let named = |end: &str| root.with_file_name(format!("{PACKED}{end}"));
        std::fs::create_dir_all(named(".your-files")).unwrap();
        std::fs::write(named(".your-files").join("notes.txt"), "earlier").unwrap();
        std::fs::write(named(".your-files-2"), "a file").unwrap();
        set_aside(&root);
        assert!(tree(&previous) == ours, "ours stay for going back");
        let kept = named(".your-files-3");
        let read = |path: PathBuf| std::fs::read_to_string(path).unwrap();
        for name in ["notes.txt", ".hidden", "\u{65e5}\u{672c} \u{e9}.txt", "photos/2026/LICENSE"] {
            assert_eq!(read(kept.join(name)), "mine", "{name}");
        }
        assert_eq!(std::fs::read_dir(&kept).unwrap().count(), 5);
        assert!(std::fs::read_link(kept.join("link")).is_ok(), "the link moved, not what it leads to");
        assert_eq!((read(outside.join("far.txt")), read(named(".your-files").join("notes.txt")), read(named(".your-files-2"))), ("far".into(), "earlier".into(), "a file".into()));
        let notices: Vec<_> = take_notices().into_iter().map(|n| (n.level, n.text)).collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].0 == "info" && notices[0].1.contains(&kept.display().to_string()), "{notices:?}");

        // The next start finds nothing to do, and the third good start deletes only the old version.
        let before = tree(&work);
        set_aside(&root);
        assert!(tree(&work) == before && take_notices().is_empty());
        drop_previous(&root);
        assert!(!previous.exists() && kept.join("photos").is_dir() && take_notices().is_empty());

        // Files put there since the last start are safe at the next swap too.
        fill(&previous, "older");
        std::fs::write(previous.join("late.txt"), "mine").unwrap();
        fill(&beside(&root, ".new"), "new");
        swap(&root, "9.9.9").unwrap();
        assert_eq!(read(named(".your-files-4").join("late.txt")), "mine");
        assert_eq!((read(root.join("LICENSE")), read(previous.join("LICENSE"))), ("new".into(), "running".into()));
        assert_eq!(take_notices().len(), 1);

        // A link in the place of `.previous` is neither emptied nor deleted.
        std::fs::remove_dir_all(&previous).unwrap();
        link_to_folder(&outside, &previous);
        set_aside(&root);
        drop_previous(&root);
        assert!(std::fs::read_link(&previous).is_ok() && take_notices().is_empty());
        assert_eq!(read(outside.join("far.txt")), "far");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn one_that_cannot_be_moved_keeps_the_previous_folder_until_it_can() {
        if !in_own_home("one_that_cannot_be_moved_keeps_the_previous_folder_until_it_can") {
            return;
        }
        let work = crate::mods::app_dir().join("my apps");
        let root = work.join(PACKED);
        let (previous, staged) = (beside(&root, ".previous"), beside(&root, ".new"));
        fill(&root, "running");
        fill(&staged, "new");
        fill(&previous, "older");
        let stuck = previous.join("stuck");
        std::fs::create_dir(&stuck).unwrap();
        std::fs::write(stuck.join("open.txt"), "mine").unwrap();
        std::fs::write(previous.join("notes.txt"), "mine").unwrap();
        // Windows moves no folder with an open file in it; Linux none that its owner may not write to.
        #[cfg(windows)]
        let held = std::fs::File::open(stuck.join("open.txt")).unwrap();
        #[cfg(unix)]
        let mode = |mode| std::fs::set_permissions(&stuck, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        #[cfg(unix)]
        {
            mode(0o555);
            if std::fs::write(stuck.join("probe"), "").is_ok() {
                return; // root ignores the mode
            }
        }
        let named = |end: &str| root.with_file_name(format!("{PACKED}{end}"));
        set_aside(&root);
        assert!(!previous.join("notes.txt").exists() && named(".your-files").join("notes.txt").is_file(), "the other one moved");
        assert_eq!(take_notices().len(), 1);
        // Tried at every start, without a word or an empty folder; never deleted, and no swap over it.
        let before = tree(&work);
        assert!(before.contains(&(stuck.join("open.txt"), Some("mine".into()))));
        set_aside(&root);
        drop_previous(&root);
        assert!(swap(&root, "9.9.9").is_err());
        assert!(tree(&work) == before, "nothing moved");
        assert!(take_notices().is_empty());

        #[cfg(windows)]
        drop(held);
        #[cfg(unix)]
        mode(0o755);
        swap(&root, "9.9.9").unwrap();
        assert_eq!(std::fs::read_to_string(named(".your-files-2").join("stuck").join("open.txt")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(previous.join("LICENSE")).unwrap(), "running");
        assert_eq!(take_notices().len(), 1);
    }

    #[test]
    fn signature_inspection_fails_closed() {
        let release = include_str!("../scripts/fixtures/codesign/developer-id.txt");
        let adhoc = include_str!("../scripts/fixtures/codesign/adhoc.txt");
        let unsigned = include_str!("../scripts/fixtures/codesign/unsigned.txt");
        assert_eq!(release_signature(true, release), Ok(true));
        assert_eq!(release_signature(true, adhoc), Ok(false));
        assert_eq!(release_signature(false, unsigned), Ok(false));
        for (success, output) in [(false, release), (false, adhoc), (true, unsigned), (true, ""), (false, "codesign: internal error"), (true, "Authority=Apple Development: Someone")] {
            assert!(release_signature(success, output).unwrap_err().starts_with("cannot determine app signature:"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn unknown_signature_does_not_modify_the_bundle() {
        use std::os::unix::process::ExitStatusExt;
        let work = std::env::temp_dir().join(format!("h0x-ade-unknown-signature-{}", std::process::id()));
        let plist = work.join("Contents/Info.plist");
        std::fs::create_dir_all(plist.parent().unwrap()).unwrap();
        std::fs::write(&plist, "unchanged plist").unwrap();
        let signature = std::process::Output {
            status: std::process::ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: b"codesign: internal error".to_vec(),
        };
        assert_eq!(prepare_macos_bundle(&work, &signature), Err("cannot determine app signature: codesign: internal error".into()));
        assert_eq!(std::fs::read_to_string(plist).unwrap(), "unchanged plist");
        assert_eq!(std::fs::read_dir(work.join("Contents")).unwrap().count(), 1);
        std::fs::remove_dir_all(work).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "downloads the current release; runs real codesign on isolated bundles"]
    fn macos_unpack_preserves_release_signature_and_prepares_dev_builds() {
        let version = env!("CARGO_PKG_VERSION");
        let manifest: serde_json::Value = serde_json::from_str(&curl_text(&format!("{}/download/v{version}/latest.json", releases()[0])).unwrap()).unwrap();
        let work = std::env::temp_dir().join(format!("h0x-ade-signature-test-{}", std::process::id()));
        let signed = work.join("signed");
        let reference = work.join("reference");
        std::fs::create_dir_all(&signed).unwrap();
        std::fs::create_dir_all(&reference).unwrap();
        let entry = &manifest["targets"][target()];
        let app = unpack(entry["url"].as_str().unwrap(), entry["sha256"].as_str().unwrap(), &signed).unwrap();
        let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().unwrap();
        assert_eq!(release_signature(signature.status.success(), &String::from_utf8_lossy(&signature.stderr)), Ok(true));
        run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&app)).unwrap();
        run(Command::new("tar").arg("-xzf").arg(signed.join("app.tar.gz")).arg("-C").arg(&reference)).unwrap();
        for file in ["Contents/Info.plist", "Contents/MacOS/HyperOx", "Contents/_CodeSignature/CodeResources"] {
            assert_eq!(std::fs::read(app.join(file)).unwrap(), std::fs::read(reference.join(PACKED).join(file)).unwrap(), "{file} was modified");
        }
        for kind in ["adhoc", "unsigned"] {
            let source = reference.join(PACKED);
            let mut codesign = Command::new("/usr/bin/codesign");
            if kind == "adhoc" {
                codesign.args(["--force", "--sign", "-"]);
            } else {
                codesign.arg("--remove-signature");
            }
            run(codesign.arg(&source)).unwrap();
            let archive = work.join(format!("{kind}.tar.gz"));
            run(Command::new("tar").arg("-czf").arg(&archive).arg("-C").arg(&reference).arg(PACKED)).unwrap();
            let dev = work.join(kind);
            std::fs::create_dir_all(&dev).unwrap();
            // unpack() downloads over https only: these local dev builds take its steps after the download.
            run(Command::new("tar").arg("-xzf").arg(&archive).arg("-C").arg(&dev)).unwrap();
            let app = dev.join(PACKED);
            let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().unwrap();
            prepare_macos_bundle(&app, &signature).unwrap();
            let signature = Command::new("/usr/bin/codesign").arg("-dvv").arg(&app).output().unwrap();
            assert!(signature.status.success());
            let signature = String::from_utf8_lossy(&signature.stderr);
            assert_eq!(release_signature(true, &signature), Ok(false));
            assert!(signature.lines().any(|line| line == "Signature=adhoc"));
            run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&app)).unwrap();
            let path = Command::new("/usr/libexec/PlistBuddy").args(["-c", "Print :LSEnvironment:PATH"]).arg(app.join("Contents/Info.plist")).output().unwrap();
            assert!(path.status.success());
            assert!(String::from_utf8_lossy(&path.stdout).contains("/opt/homebrew/bin"));
        }
        std::fs::remove_dir_all(work).unwrap();
    }

    #[test]
    fn versions_compare_like_semver() {
        assert!(newer("0.2.0", "0.1.9"));
        assert!(newer("0.10.0", "0.9.0"));
        assert!(newer("1.0.0", "1.0.0-rc.1"));
        assert!(!newer("1.0.0-rc.1", "1.0.0"));
        assert!(!newer("0.1.0", "0.1.0"));
        assert!(!newer("0.0.9", "0.1.0"));
    }

    #[test]
    fn release_urls_treat_empty_as_unset_and_drop_a_trailing_slash() {
        // Only this test sets these variables inside the unit-test binary.
        for (key, read, default) in [
            (
                "H0X_ADE_RELEASES_URL",
                releases as fn() -> Vec<String>,
                vec!["https://github.com/hyper-0x/h0x-ADE-Releases/releases".to_owned()],
            ),
            (
                "H0X_RUNTIME_RELEASES_URL",
                runtime_sources as fn() -> Vec<String>,
                vec!["https://github.com/hyper-0x/h0x-ADE-Runtime-Releases/releases".to_owned()],
            ),
            (
                "H0X_CORE_RELEASES_URL",
                core_sources as fn() -> Vec<String>,
                vec!["https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases".to_owned()],
            ),
        ] {
            unsafe { std::env::set_var(key, "https://mirror.example/releases/") };
            assert_eq!(read(), ["https://mirror.example/releases"], "a test site is the only source");
            for empty in ["", " ", "\t\n"] {
                unsafe { std::env::set_var(key, empty) };
                assert_eq!(read(), default, "{key}={empty:?} counts as unset");
            }
            unsafe { std::env::remove_var(key) };
            assert_eq!(read(), default, "the part's public repo");
        }
        assert_eq!(core_releases(), "https://github.com/hyper-0x/h0x-ADE-Core-Releases/releases", "the installer reads the public repo");
        if option_env!("H0X_ADE_RELEASE").is_none() {
            unsafe { std::env::set_var("H0X_ADE_RELEASES_URL", " ") };
            assert!(!checks_core(), "an empty test server URL does not turn checks on");
            assert!(checks_app().is_none());
            unsafe { std::env::set_var("H0X_ADE_RELEASES_URL", "https://mirror.example/releases") };
            assert!(checks_core());
            unsafe { std::env::remove_var("H0X_ADE_RELEASES_URL") };
            assert!(!checks_core());
        }
    }

    #[test]
    fn after_app_update_targets_latest_only_in_our_generation() {
        let release = |version: &str, generation| CoreRelease { version: version.into(), generation };
        let latest = release("0.1.13", Some(1));
        assert_eq!(after_update_target("0.1.12", Some(&latest), 1, "0.1.11"), "0.1.13");
        for have in ["0.1.13", "0.1.14"] {
            assert_eq!(after_update_target(have, Some(&latest), 1, "0.1.11"), "0.1.11");
        }
        for latest in [None, Some(release("0.2.0", Some(2))), Some(release("0.1.13", None))] {
            assert_eq!(after_update_target("0.1.12", latest.as_ref(), 1, "0.1.11"), "0.1.11");
        }
        // Every h0x-core release has `update --version`: the first one is bumped too.
        assert_eq!(after_update_target("0.1.0", Some(&latest), 1, "0.1.11"), "0.1.13");
        assert_eq!(after_update_target("0.1.0", None, 1, "0.1.11"), "0.1.11");
    }

    #[test]
    fn background_checks_follow_the_setting_but_asking_always_checks() {
        assert!(due(true, false));
        assert!(due(true, true));
        assert!(!due(false, false), "automatic checks off: nothing runs on the schedule");
        assert!(due(false, true), "Check now still works with automatic checks off");
    }

    #[test]
    fn the_first_scheduled_check_waits_for_the_welcome_but_asking_does_not() {
        assert!(!scheduled(true, true), "nothing runs on the schedule before the welcome is dismissed");
        assert!(due(scheduled(true, true), true), "Check now is never held");
        assert!(scheduled(true, false));
        assert!(!scheduled(false, false), "the off switch still wins after the welcome");
        hold_until_welcomed();
        assert!(HELD.load(Ordering::Relaxed));
        welcomed();
        assert!(!HELD.load(Ordering::Relaxed));
    }

    // HELD and the shared values are process-wide: runs in a child process on an empty app home.
    #[test]
    fn dismissing_the_welcome_mid_run_releases_the_hold_and_no_other_key_does() {
        const CHILD: &str = "H0X_TEST_WELCOME_HOLD";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-welcome-hold-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::dismissing_the_welcome_mid_run_releases_the_hold_and_no_other_key_does", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let held = || HELD.load(Ordering::Relaxed);
        // A first run: the welcome was never finished.
        assert_eq!(crate::mods::shared("frame.welcomed"), None);
        hold_until_welcomed();
        // Keys that only look like it leave the hold on.
        for key in ["frame.welcome", "welcomed", "frame.welcomed.", "Frame.Welcomed", ""] {
            crate::mods::set_shared(key.into(), serde_json::json!(true));
            assert!(held(), "{key:?} lifted the hold");
        }
        assert!(!due(scheduled(true, held()), false), "nothing on the schedule while held");
        assert!(due(scheduled(true, held()), true), "Check now works while held");
        assert!(due(scheduled(false, held()), true), "Check now works while held with automatic checks off");
        // Dismissed mid-run: the next scheduled round looks.
        crate::mods::set_shared("frame.welcomed".into(), serde_json::json!(true));
        assert!(!held());
        assert!(due(scheduled(true, held()), false));
        assert!(!due(scheduled(false, held()), false), "check_updates off stays off after the welcome");
        // Dismissing twice is harmless.
        crate::mods::set_shared("frame.welcomed".into(), serde_json::json!(true));
        assert!(!held());
    }

    #[test]
    fn turning_automatic_checks_back_on_wakes_the_checker() {
        let woken = || std::mem::take(&mut *WAKE.0.lock().unwrap());
        set_auto(true);
        woken();
        set_auto(true);
        assert!(!woken(), "already on: nothing to wake");
        set_auto(false);
        assert!(!woken(), "turning off wakes nothing");
        set_auto(false);
        set_auto(true);
        assert!(woken(), "off to on checks right away");
        assert!(AUTO.load(Ordering::Relaxed));
        // The woken checker counts it as asked, so it runs even if the setting flips back.
        assert!(due(false, true));
    }

    #[test]
    fn a_sealed_copy_holds_the_checked_bytes_in_a_fresh_folder() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-seal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let checked = b"the bytes that were verified";
        let (dir, file) = seal(&parent, checked, "install.sh").unwrap();
        assert!(dir.starts_with(&parent) && file == dir.join("install.sh"));
        assert_eq!(std::fs::read(&file).unwrap(), checked);
        // Swapping the downloaded path afterwards changes nothing that runs.
        let downloaded = parent.join("download.sh");
        std::fs::write(&downloaded, checked).unwrap();
        std::fs::write(&downloaded, b"swapped").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), checked);
        let (other, _) = seal(&parent, b"", "empty").unwrap();
        assert_ne!(dir, other, "every copy gets its own folder");
        assert!(seal(&parent.join("missing").join("deeper"), checked, "x").is_err());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn relaunch_quotes_every_powershell_quote_character() {
        assert_eq!(ps_quote("plain"), "'plain'");
        assert_eq!(ps_quote(""), "''");
        for q in ['\'', '\u{2018}', '\u{2019}', '\u{201a}', '\u{201b}'] {
            assert_eq!(ps_quote(&format!("a{q}b")), format!("'a{q}{q}b'"), "U+{:04X}", q as u32);
        }
        let exe = Path::new("C:/Users/O\u{2019}Neil/My Apps/it's here/HyperOx.exe");
        assert_eq!(
            relaunch_script(42, exe),
            "Wait-Process -Id 42 -ErrorAction SilentlyContinue; Start-Process 'C:/Users/O\u{2019}\u{2019}Neil/My Apps/it''s here/HyperOx.exe'"
        );
    }

    #[test]
    fn quotes_only_and_other_powershell_specials_stay_one_literal() {
        assert_eq!(ps_quote("'"), "''''");
        assert_eq!(ps_quote("''"), "''''''");
        assert_eq!(ps_quote("'\u{2018}\u{2019}\u{201a}\u{201b}"), "'''\u{2018}\u{2018}\u{2019}\u{2019}\u{201a}\u{201a}\u{201b}\u{201b}'");
        // Inside single quotes nothing else is special: no expansion, no escapes.
        for text in ["$env:PATH", "`n", "\"double\"", "\u{201c}curly\u{201d}", "a;b|c&d", "$(calc)"] {
            assert_eq!(ps_quote(text), format!("'{text}'"));
        }
        let exe = Path::new(r"C:\Users\O’Neil\App Data\it's\HyperOx.exe");
        assert_eq!(
            relaunch_script(u32::MAX, exe),
            r"Wait-Process -Id 4294967295 -ErrorAction SilentlyContinue; Start-Process 'C:\Users\O’’Neil\App Data\it''s\HyperOx.exe'"
        );
    }

    #[test]
    fn seal_takes_any_file_name_and_leaves_nothing_when_it_fails() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-seal-edges-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        std::fs::create_dir_all(&parent).unwrap();
        let (dir, file) = seal(&parent, b"\0\xff checked", "O\u{2019}Neil app 1.tar.gz").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"\0\xff checked");
        std::fs::remove_dir_all(&dir).unwrap();
        // Back-to-back copies never share (or fail on) a folder name.
        let dirs: Vec<PathBuf> = (0..64).map(|_| seal(&parent, b"", "x").unwrap().0).collect();
        let unique: std::collections::BTreeSet<&PathBuf> = dirs.iter().collect();
        assert_eq!(unique.len(), dirs.len());
        for d in &dirs {
            std::fs::remove_dir_all(d).unwrap();
        }
        // The file can't be made: the new folder is removed again.
        assert!(seal(&parent, b"x", "missing/install.sh").is_err());
        assert!(seal(&parent, b"x", "").is_err());
        assert_eq!(std::fs::read_dir(&parent).unwrap().count(), 0, "no sealed folder left behind");
        // The parent is a file, not a folder.
        let not_dir = parent.join("file");
        std::fs::write(&not_dir, b"").unwrap();
        assert!(seal(&not_dir, b"x", "x").is_err());
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// `run_fed` on a thread of its own, so one that never ends fails the test.
    fn fed_in_time(mut cmd: Command, input: Vec<u8>) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(run_fed(&mut cmd, &input)));
        rx.recv_timeout(Duration::from_secs(60)).expect("the program and its input end")
    }

    /// 4 MB that do not compress, far more than a pipe holds; each `seed` (not 0) gives others.
    fn noise(mut seed: u64) -> Vec<u8> {
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed.to_le_bytes()
        };
        (0..512 * 1024).flat_map(|_| next()).collect()
    }

    /// A release archive (built in `dir`) whose only file, `data`, holds `body`.
    fn packed(dir: &Path, body: &[u8]) -> Vec<u8> {
        std::fs::create_dir_all(dir.join(PACKED)).unwrap();
        std::fs::write(dir.join(PACKED).join("data"), body).unwrap();
        let archive = dir.join("packed.tar.gz");
        run(crate::spawn::command(system("tar")).arg("-czf").arg(&archive).arg("-C").arg(dir).arg(PACKED)).unwrap();
        std::fs::read(&archive).unwrap()
    }

    #[test]
    fn a_program_gets_its_whole_input_and_its_failure_is_told_in_its_own_words() {
        let name = if cfg!(windows) { "cmd" } else { "sh" };
        let shell = |script: &str| {
            let flags: &[&str] = if cfg!(windows) { &["/D", "/C"] } else { &["-c"] };
            let mut cmd = crate::spawn::command(name);
            cmd.args(flags).arg(script);
            cmd
        };
        // It ends well without reading: no fault, however much was left.
        assert_eq!(fed_in_time(shell("exit 0"), noise(1)), Ok(()));
        // It fails without reading: what it said, not the closed pipe.
        for input in [Vec::new(), noise(1)] {
            assert_eq!(fed_in_time(shell("echo no room 1>&2 & exit 3"), input), Err(format!("{name:?}: no room")));
        }
        // It reads to the end: the end comes, for no input too.
        for input in [Vec::new(), b"one line\n".to_vec()] {
            assert_eq!(fed_in_time(shell(if cfg!(windows) { "sort >nul" } else { "cat >/dev/null" }), input), Ok(()));
        }
        // It says more than a pipe holds before it reads.
        #[cfg(unix)]
        assert_eq!(fed_in_time(shell("head -c 300000 /dev/zero >&2; [ $(wc -c) -eq 4194304 ]"), noise(1)), Ok(()));
        let err = fed_in_time(crate::spawn::command("h0x-no-such-program"), noise(1)).unwrap_err();
        assert!(err.starts_with("\"h0x-no-such-program\": "), "{err}");
    }

    #[test]
    fn an_archive_given_to_tar_unpacks_or_fails_as_its_file_does() {
        let dir = std::env::temp_dir().join(format!("h0x-ade fed {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let body = noise(1);
        let good = packed(&dir.join("source"), &body);
        assert!(good.len() > 4 * MB as usize, "more than a pipe holds");
        // Zeros after the end: tar may stop before it read them all.
        let padded = [good.as_slice(), &vec![0; 4 * MB as usize]].concat();
        for (name, bytes, unpacks) in [
            ("good", good.clone(), Some(true)),
            ("padded", padded, None),
            ("half", good[..good.len() / 2].to_vec(), Some(false)),
            ("noise", noise(2), Some(false)),
            ("one byte", vec![0x1f], Some(false)),
            // Not every tar minds an empty archive.
            ("empty", Vec::new(), None),
        ] {
            let tar = |from: &Path, to: &str| {
                let to = dir.join(name).join(to);
                std::fs::create_dir_all(&to).unwrap();
                let mut cmd = crate::spawn::command(system("tar"));
                cmd.arg("-xzf").arg(from).arg("-C").arg(&to);
                (cmd, to.join(PACKED).join("data"))
            };
            let file = dir.join("archive");
            std::fs::write(&file, &bytes).unwrap();
            let want = run(&mut tar(&file, "file").0);
            let (cmd, data) = tar(Path::new("-"), "fed");
            let got = fed_in_time(cmd, bytes);
            assert_eq!(got.is_ok(), want.is_ok(), "{name}: {got:?}, from its file {want:?}");
            assert!(unpacks.is_none_or(|unpacks| got.is_ok() == unpacks), "{name}: {got:?}");
            if let Err(err) = got {
                let program = format!("{:?}: ", system("tar"));
                assert!(err.len() > program.len() && err.starts_with(&program), "{name}: {err}");
            } else if name != "empty" {
                assert!(std::fs::read(data).unwrap() == body, "{name}: every byte");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Not on a Mac: there `unpack` also signs the app, which has to be a real bundle.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn the_update_is_unpacked_from_the_checked_bytes_whatever_the_file_holds_by_then() {
        use std::io::{Read, Write};
        let dir = std::env::temp_dir().join(format!("h0x-ade-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let checked = packed(&dir.join("checked"), b"checked");
        let other = packed(&dir.join("other"), b"other");
        let broken = b"no archive".to_vec();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (served, tarball, swap) = ([checked.clone(), broken.clone()], work.join("app.tar.gz"), other.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                // The signature is asked for once the file is written and read: now the file changes.
                let (status, body) = if request.contains(".minisig ") {
                    std::fs::write(&tarball, &swap).unwrap();
                    ("404 Not Found", b"".as_slice())
                } else {
                    ("200 OK", served[usize::from(request.contains("/broken "))].as_slice())
                };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(body);
            }
        });
        let app = unpack(&format!("{base}/checked"), &sha256(&checked), &work).unwrap();
        assert_eq!(app, work.join(PACKED));
        assert_eq!(std::fs::read(app.join("data")).unwrap(), b"checked");
        assert!(std::fs::read(work.join("app.tar.gz")).unwrap() == other, "the file did change");
        std::fs::remove_dir_all(&app).unwrap();
        // The wrong checksum, and a checked download that is no archive: nothing is unpacked, though the file holds one by then.
        assert_eq!(unpack(&format!("{base}/checked"), &sha256(&other), &work), Err("the download is damaged (checksum mismatch)".into()));
        let err = unpack(&format!("{base}/broken"), &sha256(&broken), &work).unwrap_err();
        assert!(err.starts_with(&format!("{:?}: ", system("tar"))), "{err}");
        assert!(!app.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn check_now_cuts_one_wait_short_and_is_not_remembered() {
        check_now();
        let started = std::time::Instant::now();
        assert!(sleep(Duration::from_secs(60)), "asked");
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(!sleep(Duration::from_millis(10)), "the next round is a scheduled one");
    }

    #[test]
    fn turning_automatic_checks_off_and_on_takes_effect_at_runtime() {
        set_auto(false);
        assert!(!due(AUTO.load(Ordering::Relaxed), false));
        assert!(due(AUTO.load(Ordering::Relaxed), true), "Check now while off");
        set_auto(true);
        assert!(due(AUTO.load(Ordering::Relaxed), false));
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn a_part_reads_its_public_repo_or_only_the_test_site() {
        assert_eq!(sources(None, "own"), strings(&["own"]));
        assert_eq!(sources(Some("site".into()), "own"), strings(&["site"]), "a test site stands alone");
        assert_eq!(runtime_sources(), strings(&["https://github.com/hyper-0x/h0x-ADE-Runtime-Releases/releases"]));
    }

    #[test]
    fn a_failed_source_falls_back_and_all_failing_reports_the_first_error() {
        let both = strings(&["own", "older"]);
        let mut tried = Vec::new();
        let got = first_ok(&both, |s| {
            tried.push(s.to_owned());
            if s == "own" { Err("not signed".to_owned()) } else { Ok(s.len()) }
        });
        assert_eq!((got, tried), (Ok(5), both.clone()));
        let mut tried = 0;
        let got: Result<(), String> = first_ok(&both, |s| {
            tried += 1;
            Err(format!("{s} down"))
        });
        assert_eq!((got, tried), (Err("own down".to_owned()), 2));
        let mut tried = 0;
        assert_eq!(first_ok(&strings(&["own", "older"]), |s| { tried += 1; Ok::<_, String>(s.to_owned()) }), Ok("own".to_owned()));
        assert_eq!(tried, 1, "a source that works ends the search");
        assert!(first_ok::<()>(&[], |_| Ok(())).is_err(), "no source is an error, not a success");
    }

    #[test]
    fn core_and_runtime_wait_for_two_quiet_minutes() {
        assert!(!idle(1000, 1000), "an agent is working right now");
        assert!(!idle(1000, 1000 + IDLE - 1));
        assert!(idle(1000, 1000 + IDLE));
        assert!(idle(0, unix_now()), "no agent ever worked");
        assert!(!idle(2000, 1000), "a clock that went back is not idle");
        note_agents(false);
        let before = LAST_WORKING.load(Ordering::Relaxed);
        note_agents(true);
        assert!(LAST_WORKING.load(Ordering::Relaxed) >= before);
        assert!(!idle(LAST_WORKING.load(Ordering::Relaxed), unix_now()), "a working agent starts the wait");
    }

    #[test]
    fn a_core_goes_in_only_when_ready_unowned_idle_and_not_failed() {
        let ready = CoreInfo { version: Some("0.1.0".into()), ready: Some("0.1.1".into()), ..CoreInfo::default() };
        assert!(core_waiting(&ready));
        assert!(!core_waiting(&CoreInfo { ready: None, ..ready.clone() }), "nothing newer");
        assert!(!core_waiting(&CoreInfo { managed: Some("nix".into()), ..ready.clone() }), "a package manager owns it");
        assert!(!core_waiting(&CoreInfo { updating: true, ..ready.clone() }));
        assert!(!core_waiting(&CoreInfo { error: Some("x".into()), ..ready }), "a failed try is not repeated on its own");
    }

    #[test]
    fn the_rollback_notice_names_both_versions() {
        assert_eq!(rolled_back_text("Core", "0.1.2", "0.1.1"), "Core update to 0.1.2 failed, Hyper-0x ADE went back to 0.1.1. A report was sent.");
    }

    #[test]
    fn notices_are_handed_over_once() {
        let _ = take_notices();
        notify("success", "Core updated to 0.1.2".into());
        let got = take_notices();
        assert_eq!((got.len(), got[0].level, got[0].text.as_str()), (1, "success", "Core updated to 0.1.2"));
        assert!(take_notices().is_empty());
        // Core and runtime both went in during the same quiet spell: two toasts, in order.
        // (Kept in this test: a second test draining the same queue in parallel would race.)
        notify("success", "Core updated to 0.1.3".into());
        notify("error", rolled_back_text("Runtime", "0.9.7", "0.9.6"));
        let got: Vec<_> = take_notices().into_iter().map(|n| (n.level, n.text)).collect();
        assert_eq!(
            got,
            [("success", "Core updated to 0.1.3".to_owned()), ("error", "Runtime update to 0.9.7 failed, Hyper-0x ADE went back to 0.9.6. A report was sent.".to_owned())]
        );
        assert!(take_notices().is_empty(), "each notice is shown once");
    }

    #[test]
    fn the_runtime_reply_is_one_json_line() {
        let ok = runtime::parse(b"{\"updated\":true,\"from\":\"0.9.5\",\"to\":\"0.9.6\",\"rolled_back\":false,\"deferred\":false}\n").unwrap();
        assert!(ok.updated && ok.to.as_deref() == Some("0.9.6") && ok.failure().is_none());
        let back = runtime::parse(b"warming up\n{\"updated\":false,\"rolled_back\":true,\"error\":\"smoke test failed\"}\n\n").unwrap();
        assert_eq!(back.failure(), Some((true, "smoke test failed".to_owned())), "the last line counts");
        let err = runtime::parse(b"{\"updated\":false,\"error\":{\"message\":\"no space\"}}").unwrap();
        assert_eq!(err.failure(), Some((false, "{\"message\":\"no space\"}".to_owned())));
        let bare = runtime::parse(b"{\"rolled_back\":true}").unwrap();
        assert_eq!(bare.failure(), Some((true, "rolled back".to_owned())));
        let deferred = runtime::parse(b"{\"updated\":false,\"deferred\":true}").unwrap();
        assert!(!deferred.updated && deferred.failure().is_none());
        assert!(runtime::parse(b"").is_err());
        assert!(runtime::parse(b"  \n\n").is_err());
        assert!(runtime::parse(b"not json").is_err());
        assert!(runtime::parse(&[0xff, 0xfe]).is_err());
    }

    #[test]
    fn the_runtime_is_the_first_absolute_path_entry_holding_h0x() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (empty, with) = (root.join("empty"), root.join("with"));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&with).unwrap();
        let name = if cfg!(windows) { "h0x.exe" } else { "h0x" };
        std::fs::write(with.join(name), b"").unwrap();
        let path = |dirs: &[PathBuf]| std::env::join_paths(dirs).unwrap();
        let first = |path: &std::ffi::OsStr| runtime::candidates(path, &[]).into_iter().next();
        assert_eq!(first(&path(&[empty.clone(), with.clone()])), Some(with.join(name)));
        assert_eq!(first(&path(&[empty.clone()])), None, "not installed");
        assert_eq!(first(std::ffi::OsStr::new("")), None, "an empty PATH");
        assert_eq!(first(&path(&[PathBuf::from("rel")])), None, "relative entries are skipped");
        std::fs::create_dir_all(empty.join(name)).unwrap();
        assert_eq!(first(&path(&[empty])), None, "a folder named h0x is not the program");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_runtime_beside_the_install_comes_before_path_and_spaces_are_fine() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let base = root.join("Hyper Ox");
        let (app, core, runtime_dir, foreign) = (base.join("bin"), base.join("core"), base.join("runtime"), root.join("foreign"));
        for dir in [&app, &core, &runtime_dir, &foreign] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let name = if cfg!(windows) { "h0x.exe" } else { "h0x" };
        std::fs::write(runtime_dir.join(name), b"").unwrap();
        std::fs::write(foreign.join(name), b"").unwrap();
        let path = std::env::join_paths([foreign.clone()]).unwrap();
        let found = runtime::candidates(&path, &[app.as_path(), core.as_path()]);
        assert_eq!(found, vec![runtime_dir.join(name), foreign.join(name)], "the sibling of the app and the core (once), then PATH in order");
        assert_eq!(runtime::candidates(&path, &[Path::new("rel/bin")]), vec![foreign.join(name)], "a relative install folder is not trusted");
        assert_eq!(runtime::candidates(&path, &[]), vec![foreign.join(name)]);
        assert!(runtime::candidates(std::ffi::OsStr::new(""), &[&app]).len() == 1, "no PATH: just the sibling");
        // A foreign h0x (a file that is no program) never makes it through `--version`.
        assert_eq!(runtime::version(&foreign.join(name)), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_check_that_has_not_run_is_not_a_failed_one() {
        let before = status()["tried"].as_bool();
        assert!(before.is_some(), "the screen reads tried");
        note_checked(false, 5);
        let after = status();
        assert_eq!(after["tried"], true, "a failed check has been tried");
        assert!(after["checked"].is_null(), "and still is not a successful one");
    }

    #[test]
    fn the_updates_page_reads_tried_and_words_each_state_in_order() {
        let page = include_str!("../defaults/frame/settings/main.js");
        let start = page.find("  updates(t) {").expect("the settings frame has an Updates page");
        let updates = &page[start..];
        let at = |s: &str| updates.find(s).unwrap_or_else(|| panic!("{s:?} is on the Updates page"));
        assert!(status().get("tried").is_some(), "the key the page reads is sent");
        // checking, then a success, then a real failure, then nothing has run yet.
        let (checking, done, failed, never) = (at("u.checking ? \"Checking\\u2026\""), at("`Up to date.${checked}`"), at("No successful check."), at("\"Not checked yet.\""));
        assert!(checking < done && done < failed && failed < never, "the order of the wording");
        assert!(at("u.tried") < failed, "the failure text is gated on a check having run");
    }

    #[test]
    fn runtime_versions_accept_prereleases_and_refuse_the_core() {
        assert_eq!(runtime::version_in("h0x 0.9.16-rc.1\n").as_deref(), Some("0.9.16-rc.1"));
        assert_eq!(runtime::version_in("  h0x 0.9.16\r\n").as_deref(), Some("0.9.16"), "Windows line ends and padding");
        assert_eq!(runtime::version_in("h0x-core 0.1.16"), None);
        assert_eq!(runtime::version_in("H0X 0.9.16"), None);
        assert_eq!(runtime::version_in("h0x"), None);
    }

    #[test]
    fn a_verbatim_and_a_plain_spelling_of_one_folder_are_one_candidate() {
        assert_eq!(runtime::same_key(Path::new("/a/b")), runtime::same_key(Path::new("/a/b")));
        assert_ne!(runtime::same_key(Path::new("/a/b")), runtime::same_key(Path::new("/a/c")));
        #[cfg(windows)]
        {
            assert_eq!(runtime::same_key(Path::new(r"\\?\C:\HyperOx\runtime\h0x.exe")), runtime::same_key(Path::new(r"c:\hyperox\runtime\h0x.exe")));
            assert_eq!(runtime::same_key(Path::new(r"C:\a\b")), runtime::same_key(Path::new("C:/a/b")));
        }
    }

    #[test]
    fn a_foreign_h0x_whose_version_line_is_not_a_version_is_skipped() {
        // Another program called h0x may well print "h0x <words>": only "h0x X.Y.Z" is ours.
        for line in ["h0x is a hex viewer", "h0x version 2", "h0x (unknown)", "h0x 1.2", "h0x 1.2.x", "h0x 1.2.3.4", "h0x ..", "h0x -1.2.3"] {
            assert_eq!(runtime::version_in(line), None, "{line:?}");
        }
    }

    #[test]
    fn runtime_candidates_are_deduped_and_path_stands_in_for_a_missing_sibling() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-dedupe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (app, runtime_dir, other) = (root.join("app"), root.join("runtime"), root.join("other bin"));
        for dir in [&app, &other] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let name = if cfg!(windows) { "h0x.exe" } else { "h0x" };
        std::fs::write(other.join(name), b"").unwrap();
        let path = std::env::join_paths([other.clone(), other.clone()]).unwrap();
        assert_eq!(runtime::candidates(&path, &[app.as_path()]), vec![other.join(name)], "no sibling: PATH, once");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::write(runtime_dir.join(name), b"").unwrap();
        let path = std::env::join_paths([runtime_dir.clone(), other.clone(), runtime_dir.clone()]).unwrap();
        assert_eq!(runtime::candidates(&path, &[app.as_path(), app.as_path()]), vec![runtime_dir.join(name), other.join(name)], "the sibling on PATH too is one candidate");
        let top = root.ancestors().last().unwrap();
        assert_eq!(runtime::candidates(&path, &[top]), vec![runtime_dir.join(name), other.join(name)], "an install at the filesystem root has no sibling");
        #[cfg(windows)]
        {
            let quoted = std::ffi::OsString::from(format!("\"{}\";{}", runtime_dir.display(), other.display()));
            assert_eq!(runtime::candidates(&quoted, &[app.as_path()]), vec![runtime_dir.join(name), other.join(name)], "a quoted PATH entry is the same sibling");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn the_first_candidate_that_answers_as_h0x_is_the_runtime() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-answers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (app, core_like, foreign, real, later) = (root.join("app"), root.join("runtime/h0x"), root.join("foreign/h0x"), root.join("real/h0x"), root.join("later/h0x"));
        std::fs::create_dir_all(&app).unwrap();
        fake_exe(&core_like, "echo h0x-core 0.1.16");
        fake_exe(&foreign, "echo hexdump 2.1");
        fake_exe(&real, "echo h0x 0.9.16-rc.1");
        fake_exe(&later, "echo h0x 0.9.17");
        let path = std::env::join_paths([foreign.parent().unwrap(), real.parent().unwrap(), later.parent().unwrap()]).unwrap();
        let found = runtime::candidates(&path, &[app.as_path()]);
        assert_eq!(found, vec![core_like.clone(), foreign.clone(), real.clone(), later.clone()]);
        assert_eq!(runtime::version(&core_like), None, "the core's line is not the runtime's");
        assert_eq!(runtime::version(&foreign), None);
        let first = found.into_iter().find(|bin| runtime::version(bin).is_some());
        assert_eq!(first, Some(real), "foreign ones are skipped, and the first real one wins");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_failed_h0x_update_ends_with_the_last_of_what_it_said_as_one_scrubbed_line() {
        if !in_own_home("a_failed_h0x_update_ends_with_the_last_of_what_it_said_as_one_scrubbed_line") {
            return;
        }
        // As in an app started from an h0x pane. SAFETY: the child process runs this test alone.
        unsafe { std::env::set_var("H0X_ENV", "1") };
        let dir = crate::mods::app_dir().join("fake h0x");
        std::fs::create_dir_all(&dir).unwrap();
        // It notes how it was called, then prints `<itself>.out` and `<itself>.err`.
        let bin = dir.join(if cfg!(windows) { "h0x.cmd" } else { "h0x" });
        #[cfg(unix)]
        fake_exe(&bin, "echo \"[$H0X_ENV] $*\" > \"$0.ran\"; cat \"$0.out\"; cat \"$0.err\" >&2");
        #[cfg(windows)]
        std::fs::write(&bin, "@echo [%H0X_ENV%] %*>\"%~f0.ran\"\r\n@type \"%~f0.out\"\r\n@type \"%~f0.err\" 1>&2\r\n").unwrap();
        let file = |end: &str| dir.join(format!("{}{end}", bin.file_name().unwrap().to_str().unwrap()));
        let update = |out: &str, err: &str| {
            std::fs::write(file(".out"), out).unwrap();
            std::fs::write(file(".err"), err).unwrap();
            ended(runtime::run(&bin))
        };
        let failed = |text: &str| Ended::Failed(text.into());
        let error = r#"{"updated":false,"error":"download failed"}"#;

        assert_eq!(update(error, ""), failed("download failed"), "it said nothing more");
        assert_eq!(std::fs::read_to_string(file(".ran")).unwrap().trim(), "[] update --yes --json", "H0X_ENV is not passed on");
        assert_eq!(update(error, " \r\n\t\n"), failed("download failed"));
        assert_eq!(update(error, "curl: (6) no host\r\n\r\n\tsecond  line\n"), failed("download failed: curl: (6) no host second line"));
        assert_eq!(update(r#"{"error":{"message":"no space"}}"#, "disk full"), failed(r#"{"message":"no space"}: disk full"#));
        assert_eq!(update(r#"{"rolled_back":true}"#, "it did not start"), Ended::RolledBack("rolled back: it did not start".into()));
        assert_eq!(update("", ""), failed("h0x update printed nothing"));
        assert_eq!(update("", "no such command\n"), failed("h0x update printed nothing no such command"));
        assert_eq!(update("Segmentation fault", "core\ndumped"), failed("h0x update: unreadable reply core dumped"));
        // What is no failure stays none, whatever was said.
        assert_eq!(update(r#"{"updated":true,"to":"0.9.6"}"#, "warning: slow disk"), Ended::Updated(Some("0.9.6".into())));
        assert_eq!(update(r#"{"updated":false,"deferred":true}"#, "warning: busy"), Ended::Current);
        assert_eq!(update(r#"{"error":"/x/h0x is not managed by the h0x installer"}"#, "hint"), Ended::Current);
        assert_eq!(update("", "h0x is not managed by the h0x installer"), Ended::Current);

        // The last 300 characters, however much there was.
        for (said, tail) in [("b".repeat(300), "b".repeat(300)), (format!("a{}", "b".repeat(300)), "b".repeat(300)), (format!("start {}", "\u{e9}".repeat(500_000)), "\u{e9}".repeat(300))] {
            assert!(update(error, &said) == failed(&format!("download failed: {tail}")), "{} characters", said.chars().count());
        }
        // No folder, user name or key of a link; a link cut by the limit keeps none either.
        let home = crate::mods::home().join("h0x").display().to_string();
        let link = "https://files.example/h0x.zip?key=topsecret&user=janedoe";
        for said in [format!("{home}: denied\n/home/janedoe/h0x: denied\nC:\\Users\\janedoe\\h0x: denied\n{link}"), format!("{link} {}", "z".repeat(280))] {
            let Ended::Failed(text) = update(error, &said) else { panic!("a failure") };
            assert!(text.starts_with("download failed: ") && text.contains(".zip") && !text.contains('\n'), "{text}");
            for private in [home.as_str(), "janedoe", "topsecret"] {
                assert!(!text.contains(private), "{private} in {text}");
            }
        }
    }

    #[test]
    fn a_nix_runtime_is_left_alone() {
        for owned in ["/nix/store/abc-h0x-0.9.5/bin/h0x", "/home/me/.nix-profile/bin/h0x", "/etc/profiles/per-user/me/bin/h0x", "/run/current-system/sw/bin/h0x"] {
            assert!(runtime::managed(Path::new(owned)), "{owned}");
        }
        for own in ["/usr/local/bin/h0x", "/home/me/.local/bin/h0x", r"C:\Users\me\AppData\Local\Programs\h0x\h0x.exe", ""] {
            assert!(!runtime::managed(Path::new(own)), "{own}");
        }
        assert!(runtime::managed(Path::new(r"\nix\store\abc\bin\h0x")), "separators don't matter");
    }

    #[test]
    fn no_runtime_or_a_nix_one_means_no_update_check() {
        RUNTIME.lock().unwrap().ready = Some("9.9.9".into());
        assert_eq!(check_runtime_of(None), Ok(()));
        assert_eq!(RUNTIME.lock().unwrap().ready, None, "not installed: nothing waits");
        RUNTIME.lock().unwrap().ready = Some("9.9.9".into());
        assert_eq!(check_runtime_of(Some(PathBuf::from("/nix/store/abc-h0x/bin/h0x"))), Ok(()), "no fetch for a package-managed one");
        assert_eq!(RUNTIME.lock().unwrap().ready, None);
    }

    #[test]
    fn runtime_versions_and_manifests_are_read_strictly() {
        assert_eq!(runtime::version_in("h0x 0.9.5\n").as_deref(), Some("0.9.5"));
        assert_eq!(runtime::version_in("h0x 0.9.5 (abc123)").as_deref(), Some("0.9.5"));
        assert_eq!(runtime::version_in("h0x-core 0.1.0"), None);
        assert_eq!(runtime::version_in("h0x "), None);
        assert_eq!(runtime::version_in(""), None);
        assert_eq!(runtime::latest_version("{\"version\":\"0.9.6\"}"), Ok("0.9.6".to_owned()));
        assert!(runtime::latest_version("{}").is_err());
        assert!(runtime::latest_version("<html>").is_err());
    }

    #[test]
    fn a_source_saying_nothing_newer_ends_the_search() {
        let mut tried = Vec::new();
        let got = first_ok(&strings(&["own", "older"]), |s| {
            tried.push(s.to_owned());
            Ok::<Option<String>, String>((s == "older").then(|| "9.9.9".to_owned()))
        });
        assert_eq!(got, Ok(None), "a reachable own repo with nothing newer is the answer");
        assert_eq!(tried, ["own"], "the older repo is not asked");
    }

    #[test]
    fn the_idle_gate_is_exactly_two_minutes_and_a_working_agent_restarts_it() {
        assert_eq!(IDLE, 120);
        let last = 1_700_000_000;
        assert!(!idle(last, last + 119));
        assert!(idle(last, last + 120), "exactly 120 s quiet is idle");
        assert!(idle(last, u64::MAX), "no overflow at the far end");
        note_agents(true);
        note_agents(false);
        let last = LAST_WORKING.load(Ordering::Relaxed);
        let now = unix_now();
        assert!(!idle(last, now), "an agent that started while an update waits holds it back, even once it stops");
        assert!(idle(last, now + IDLE), "two quiet minutes later it goes in");
    }

    #[test]
    fn a_runtime_in_a_folder_with_spaces_is_found() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-spaces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let spaced = root.join("Program Files").join("h0x runtime");
        std::fs::create_dir_all(&spaced).unwrap();
        let name = if cfg!(windows) { "h0x.exe" } else { "h0x" };
        std::fs::write(spaced.join(name), b"").unwrap();
        let first = |path: &std::ffi::OsStr| runtime::candidates(path, &[]).into_iter().next();
        let path = std::env::join_paths([root.join("missing dir"), spaced.clone()]).unwrap();
        assert_eq!(first(&path), Some(spaced.join(name)));
        assert!(!runtime::managed(&spaced.join(name)), "a folder with spaces is not a nix one");
        assert!(!runtime::managed(Path::new(r"C:\Program Files\h0x\h0x.exe")));
        #[cfg(windows)]
        {
            let quoted = std::ffi::OsString::from(format!("C:\\nowhere;\"{}\"", spaced.display()));
            assert_eq!(first(&quoted), Some(spaced.join(name)), "a quoted PATH entry is the same folder");
            let bare = root.join("bare");
            std::fs::create_dir_all(&bare).unwrap();
            std::fs::write(bare.join("h0x"), b"").unwrap();
            assert_eq!(first(bare.as_os_str()), None, "on Windows only h0x.exe is the program");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_unreadable_runtime_version_is_not_reported_every_hour() {
        let root = std::env::temp_dir().join(format!("h0x-ade-runtime-badversion-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Not a program at all, so `--version` gives nothing usable (and nothing runs).
        let bin = root.join(if cfg!(windows) { "h0x.exe" } else { "h0x" });
        std::fs::write(&bin, b"not a program").unwrap();
        let key = format!("{}: h0x --version doesn't run", bin.display());
        assert_eq!(check_runtime_of(Some(bin.clone())), Ok(()), "a runtime problem never fails the check round");
        assert!(!first_report(key.clone()), "the first check already reported it");
        assert_eq!(check_runtime_of(Some(bin)), Ok(()));
        assert!(!first_report(key), "an hour later it is still the same problem, reported once");
        assert!(first_report("another binary: another problem".into()), "a different problem is reported");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unknown_versions_stay_out_of_texts_and_events() {
        assert_eq!(known(None), "unknown");
        assert_eq!(known(Some("")), "unknown");
        assert_eq!(known(Some("0.1.2")), "0.1.2");
        assert_eq!(rolled_back_text("Core", "", "0.1.1"), "Core update failed, Hyper-0x ADE went back to 0.1.1. A report was sent.");
        assert_eq!(rolled_back_text("Core", "0.1.2", ""), "Core update to 0.1.2 failed, Hyper-0x ADE went back. A report was sent.");
        assert!(!rolled_back_text("Runtime", "", "").contains("the latest"));
    }

    #[test]
    fn the_runtime_reply_skips_trailing_text_lines() {
        let u = runtime::parse(b"{\"updated\":true,\"to\":\"0.9.6\"}\nnote: restart your shell\n[1, 2]\n").unwrap();
        assert!(u.updated && u.to.as_deref() == Some("0.9.6"));
        assert!(runtime::parse(b"[1]\n\"text\"\n").is_err(), "only a JSON object is a reply");
    }

    #[test]
    fn a_checked_runtime_is_the_one_that_updates_and_a_nix_one_is_refused_at_apply_time() {
        {
            let mut r = RUNTIME.lock().unwrap();
            r.ready = Some("9.9.9".into());
            r.bin = Some(PathBuf::from("/nix/store/abc-h0x/bin/h0x"));
            r.updating = false;
        }
        update_runtime();
        let r = RUNTIME.lock().unwrap();
        assert!(!r.updating, "nix took it over after the check: nothing runs");
    }

    #[test]
    fn sha256_is_hex() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn previous_goes_only_after_three_ok_starts() {
        let mut state = State::default();
        state.swapped("0.2.0");
        assert_eq!(state.trying.as_deref(), Some("0.2.0"));
        assert!(!state.started("0.2.0"));
        assert!(state.trying.is_none(), "one OK start ends the trial");
        assert!(!state.started("0.2.0"));
        assert!(state.started("0.2.0"), "the third OK start drops previous");
        // A newer swap starts the count again.
        state.swapped("0.3.0");
        assert!(!state.started("0.3.0"));
        assert_eq!(state.ok, 1);
        // A state file that never saw a swap counts too (an empty or older file).
        let mut fresh = State::default();
        assert!(!fresh.started("0.1.0") && !fresh.started("0.1.0") && fresh.started("0.1.0"));
    }

    #[test]
    fn a_version_that_failed_twice_in_a_row_is_skipped_until_a_newer_one() {
        let mut state = State::default();
        assert!(!state.skips("0.2.0"), "nothing is skipped at first");
        state.swapped("0.2.0");
        assert_eq!(state.rolled_back("0.2.0"), 1);
        assert!(!state.skips("0.2.0"), "one failure still retries");
        state.swapped("0.2.0");
        assert_eq!(state.rolled_back("0.2.0"), 2);
        assert!(state.skips("0.2.0"));
        assert!(state.skips("0.1.9"), "older than the bad one is skipped too");
        assert!(!state.skips("0.2.1"), "a newer release is tried");
        assert!(!state.skips("0.3.0"));
    }

    #[test]
    fn failures_must_be_in_a_row_for_the_same_version() {
        let mut state = State::default();
        assert_eq!(state.rolled_back("0.2.0"), 1);
        assert_eq!(state.rolled_back("0.2.1"), 1, "another version starts the count over");
        assert!(state.bad.is_none());
        state.swapped("0.2.1");
        assert!(!state.started("0.2.1"));
        assert!(state.failed.is_none(), "a good start clears the failure");
        assert_eq!(state.rolled_back("0.2.1"), 1);
    }

    #[test]
    fn a_launch_that_neither_started_ok_nor_quit_is_a_crash() {
        let mut state = State::default();
        assert!(!state.launch("0.2.0"), "a version that was not swapped in is not watched");
        state.swapped("0.2.0");
        assert!(!state.launch("0.2.0"), "the first start of a new version");
        assert!(state.launch("0.2.0"), "the next one finds it never ended well");
        // A clean quit (launching cleared) is not a crash.
        let mut quit = State::default();
        quit.swapped("0.2.0");
        assert!(!quit.launch("0.2.0"));
        quit.launching = None;
        assert!(!quit.launch("0.2.0"));
        // Started OK ends the watch.
        let mut ok = State::default();
        ok.swapped("0.2.0");
        assert!(!ok.launch("0.2.0"));
        ok.started("0.2.0");
        assert!(!ok.launch("0.2.0"));
        // Another version's record does not count.
        let mut other = State::default();
        other.swapped("0.2.0");
        assert!(!other.launch("0.2.0"));
        assert!(!other.launch("0.1.9"));
    }

    #[test]
    fn state_survives_a_round_trip_and_garbage_is_empty() {
        let mut state = State::default();
        state.swapped("0.2.0");
        state.rolled_back("0.2.0");
        state.rolled_back("0.2.0");
        let text = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<State>(&text).unwrap(), state);
        assert_eq!(serde_json::from_str::<State>("{}").unwrap(), State::default(), "missing fields default");
        assert!(serde_json::from_str::<State>("[1]").is_err());
        assert!(serde_json::from_str::<State>("").is_err());
    }

    #[test]
    fn roll_back_keeps_each_failed_install_and_restores_previous() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-roll-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("My Apps").join("it's h0x-ade");
        let previous = beside(&root, ".previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(root.join("which"), "new").unwrap();
        std::fs::write(previous.join("which"), "old").unwrap();
        let failed = roll_back(&root).unwrap();
        assert_eq!(failed, failed_path(&root, 1));
        assert_eq!(std::fs::read_to_string(root.join("which")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(failed.join("which")).unwrap(), "new");
        assert!(!previous.exists());
        // Nothing left to go back to: an error, and the install stays as it is.
        assert!(roll_back(&root).is_err());
        assert_eq!(std::fs::read_to_string(root.join("which")).unwrap(), "old");
        // A second failure does not overwrite the first.
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("which"), "older").unwrap();
        assert_eq!(roll_back(&root).unwrap(), failed_path(&root, 2));
        assert!(failed.is_dir());
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn pending_rollback_is_read_once_and_deleted() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pending-rollback.json");
        assert!(take_pending(&path).is_none(), "no file, no rollback");
        write_pending(&path, "0.2.0", "0.1.9", "it \"crashed\"");
        let pending = take_pending(&path).unwrap();
        assert_eq!((pending.from.as_str(), pending.to.as_str(), pending.reason.as_str()), ("0.2.0", "0.1.9", "it \"crashed\""));
        assert!(!path.exists());
        assert!(take_pending(&path).is_none());
        // Not ours, or missing a field: ignored and still deleted.
        for text in ["", "[]", "{\"from\":\"0.2.0\"}", "{\"from\":1,\"to\":2,\"reason\":3}"] {
            std::fs::write(&path, text).unwrap();
            assert!(take_pending(&path).is_none(), "{text}");
            assert!(!path.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plain_versions_are_safe_to_type_into_a_script() {
        for v in ["0.2.0", "0.2.0-rc.1", "1_2"] {
            assert!(plain_version(v), "{v}");
        }
        for v in ["", "0.2.0\"", "a b", "$(x)", "0.2.0'", "a;b", "0.2.0\n", "1".repeat(41).as_str()] {
            assert!(!plain_version(v), "{v:?}");
        }
    }

    fn watch_of(root: &str, previous: &str, marker: &str, pending: &str) -> Watch {
        Watch {
            root: PathBuf::from(root),
            previous: PathBuf::from(previous),
            exe: PathBuf::from(root).join("h0x-ade.exe"),
            marker: PathBuf::from(marker),
            quit: PathBuf::from(marker).with_file_name("quit-0.2.0"),
            pending: PathBuf::from(pending),
            new: "0.2.0".into(),
            old: "0.1.9".into(),
        }
    }

    #[test]
    fn watch_script_quotes_every_path_even_with_spaces_quotes_and_non_ascii() {
        let w = watch_of(
            "C:/Users/O\u{2019}Neil/My Apps/it's here/h0x-ade",
            "C:/Users/O\u{2019}Neil/My Apps/it's here/h0x-ade.previous",
            "C:/Users/Zo\u{eb} \u{4e2d}\u{6587}/h0x-ade/started-0.2.0",
            "C:/Users/Zo\u{eb} \u{4e2d}\u{6587}/h0x-ade/pending-rollback.json",
        );
        let script = watch_script(42, &w);
        let head = script.lines().next().unwrap();
        // The exe is joined onto the root with the platform's own separator.
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            head,
            format!("$old = 42; $exe = 'C:/Users/O\u{2019}\u{2019}Neil/My Apps/it''s here/h0x-ade{sep}h0x-ade.exe'; \
             $root = 'C:/Users/O\u{2019}\u{2019}Neil/My Apps/it''s here/h0x-ade'; \
             $previous = 'C:/Users/O\u{2019}\u{2019}Neil/My Apps/it''s here/h0x-ade.previous'; \
             $marker = 'C:/Users/Zo\u{eb} \u{4e2d}\u{6587}/h0x-ade/started-0.2.0'; \
             $pending = 'C:/Users/Zo\u{eb} \u{4e2d}\u{6587}/h0x-ade/pending-rollback.json'; \
             $newVersion = '0.2.0'; $oldVersion = '0.1.9'; \
             $quit = 'C:/Users/Zo\u{eb} \u{4e2d}\u{6587}/h0x-ade{sep}quit-0.2.0'")
        );
        // After the values only fixed text: no path can reach it.
        assert!(script.ends_with(WATCH_PS));
        assert!(!WATCH_PS.contains("C:/"));
    }

    #[test]
    fn watch_script_cannot_be_broken_out_of_by_a_hostile_path() {
        let w = watch_of("C:/a'; Remove-Item -Recurse C:/ ; '", "C:/p$(calc)", "C:/m`n", "C:/q\u{201b}x");
        let script = watch_script(1, &w);
        let head = script.lines().next().unwrap();
        assert!(head.contains("$root = 'C:/a''; Remove-Item -Recurse C:/ ; '''; "), "{head}");
        assert!(head.contains("$previous = 'C:/p$(calc)'; "), "single quotes keep $( literal");
        assert!(head.contains("$pending = 'C:/q\u{201b}\u{201b}x'; "), "{head}");
        assert_eq!(script.lines().count(), 1 + WATCH_PS.lines().count());
    }

    #[test]
    fn watch_script_waits_60_seconds_kills_moves_back_and_leaves_the_note() {
        let ps = WATCH_PS;
        assert!(ps.contains("AddSeconds(60)"));
        assert!(ps.contains("Test-Path -LiteralPath $marker"));
        assert!(ps.contains("Stop-Process -Id $p.Id -Force"), "a hung new process is killed");
        assert!(ps.contains("$root + '.failed-' + $n"));
        let failed = ps.find("Move-Retry $root $failed").unwrap();
        let restore = ps.find("Move-Retry $previous $root").unwrap();
        let note = ps.find("WriteAllText($pending").unwrap();
        let start_old = ps.rfind("Start-Process -FilePath $exe").unwrap();
        assert!(failed < restore && restore < note && note < start_old, "the note is written before the old version starts");
        assert!(ps.contains("UTF8Encoding($false)"), "no byte order mark: the reader is serde_json");
        assert!(ps.contains("exit 0"), "a marker ends the watch");
        assert!(!ps.contains('"'), "no double quote to escape through the command line");
    }

    #[test]
    fn watch_sh_takes_every_path_as_an_argument() {
        let sh = WATCH_SH;
        for arg in ["$0", "$1", "$2", "$3", "$4", "$5", "$6", "$7", "$8"] {
            assert!(sh.contains(arg), "{arg}");
        }
        // Every expansion is double-quoted, so a path with spaces or a quote stays one word.
        for line in sh.lines() {
            for arg in ["$1", "$2", "$3", "$4", "$5", "$8"] {
                for (at, _) in line.match_indices(arg) {
                    assert!(line[..at].ends_with('"'), "{arg} unquoted in: {line}");
                }
            }
        }
        assert!(sh.contains("-lt 60"), "waits 60 seconds");
        assert!(sh.contains("kill \"$new\"") && sh.contains("kill -9 \"$new\""));
        assert!(sh.contains("\"$1.failed-$i\""));
        let failed = sh.find("mv \"$1\" \"$1.failed-$i\"").unwrap();
        let restore = sh.find("mv \"$2\" \"$1\"").unwrap();
        let note = sh.find("> \"$5\"").unwrap();
        let start_old = sh.rfind("exec \"$3\"").unwrap();
        assert!(failed < restore && restore < note && note < start_old, "the note is written before the old version starts");
        // The command line never carries path text.
        assert!(!sh.contains("eval") && !sh.contains("sh -c"));
    }

    #[test]
    fn rollback_text_and_report_wording() {
        assert_eq!(rolled_back_text("App", "0.2.0", "0.1.9"), "App update to 0.2.0 failed, Hyper-0x ADE went back to 0.1.9. A report was sent.");
    }

    #[test]
    fn plain_version_takes_forty_ascii_characters_and_build_metadata() {
        assert!(plain_version(&"1".repeat(40)), "40 characters is the limit, not past it");
        assert!(plain_version("0.2.0-RC_1.2"));
        assert!(plain_version("0.2.0+build.1"), "build metadata is allowed");
        assert!(plain_version("0.2.0-rc.1+b.5"));
        for v in ["0.2.0+b ild", "\u{ff10}.2.0", "0.2.0\u{2011}rc", "0.2.0\t", "0.2.0/x", "0.2.0\\x"] {
            assert!(!plain_version(v), "{v:?}");
        }
    }

    #[test]
    fn a_bad_pre_release_is_skipped_but_its_final_release_is_tried() {
        let mut state = State::default();
        state.rolled_back("0.2.0-rc.1");
        assert_eq!(state.rolled_back("0.2.0-rc.1"), 2);
        assert!(state.skips("0.2.0-rc.1"));
        assert!(state.skips("0.1.9"));
        assert!(!state.skips("0.2.0-rc.2"), "a later pre-release is tried");
        assert!(!state.skips("0.2.0"), "the final release comes after its pre-release");
        let mut final_bad = State::default();
        final_bad.rolled_back("0.2.0");
        final_bad.rolled_back("0.2.0");
        assert!(final_bad.skips("0.2.0-rc.9"), "a pre-release of the bad version is older than it");
        assert!(final_bad.skips("v0.2.0"), "a v prefix is the same version");
        assert_eq!(final_bad.rolled_back("0.2.0"), 3, "a third failure keeps counting");
        assert_eq!(final_bad.bad.as_deref(), Some("0.2.0"));
    }

    #[test]
    fn two_crashed_updates_of_one_version_across_restarts_skip_it() {
        // Every start loads the state from disk, so each step goes through JSON.
        let reload = |s: &State| serde_json::from_str::<State>(&serde_json::to_string(s).unwrap()).unwrap();
        let mut state = State::default();
        assert!(!state.started("0.1.9"));
        for round in 1..=2 {
            state.swapped("0.2.0");
            state = reload(&state);
            assert!(!state.launch("0.2.0"), "round {round}: the first start is not a crash");
            state = reload(&state);
            assert!(state.launch("0.2.0"), "round {round}: the second start finds the first never ended");
            assert_eq!(state.rolled_back("0.2.0"), round);
            state = reload(&state);
            // The old version starts fine in between; the failures stay in a row for 0.2.0.
            assert!(!state.launch("0.1.9"));
            state.started("0.1.9");
            assert!(!state.launch("0.2.0"), "round {round}: a version no longer on trial is not watched");
            state = reload(&state);
        }
        assert!(state.skips("0.2.0"));
        assert!(!state.skips("0.2.1"));
    }

    #[test]
    fn only_an_error_from_a_server_that_was_not_reached_counts_as_unreached() {
        for error in [
            "https://github.com/x: curl: (6) Could not resolve host: github.com",
            "https://github.com/x: curl: (5) Could not resolve proxy: proxy.local",
            "https://github.com/x: curl: (7) Failed to connect to github.com port 443 after 3 ms: Couldn't connect to server",
            "https://github.com/x: curl: (18) end of response with 100 bytes missing",
            "https://github.com/x: curl: (28) Operation timed out after 30001 milliseconds with 0 bytes received",
            "https://github.com/x: curl: (35) schannel: next InitializeSecurityContext failed: SEC_E_UNTRUSTED_ROOT (0x80090325)",
            "https://github.com/x: curl: (52) Empty reply from server",
            "https://github.com/x: curl: (56) Recv failure: Connection reset by peer",
            "https://github.com/x: curl: (60) SSL certificate problem: self-signed certificate in certificate chain",
            "https://github.com/x: curl: (92) HTTP/2 stream 0 was not closed cleanly: PROTOCOL_ERROR (err 1)",
        ] {
            assert!(unreached(error), "{error}");
        }
        for error in [
            "",
            "https://github.com/x: curl: (22) The requested URL returned error: 403",
            "https://github.com/x: curl: (22) The requested URL returned error: 404",
            "https://github.com/x: curl: (22) The requested URL returned error: 500",
            "https://github.com/x: curl: (23) Failure writing output to destination",
            "https://github.com/x: curl: (47) Maximum (5) redirects followed",
            "https://github.com/x: not an https GitHub URL",
            "https://github.com/x: not signed by the Hyper-0x ADE release key: its signature does not match: Invalid signature",
            "https://github.com/x: not signed by the Hyper-0x ADE release key: it has no signature",
            "the download is damaged (checksum mismatch)",
            r"C:\Apps\h0x-ade.download: There is not enough space on the disk. (os error 112)",
            "cannot put the new version in place: Access is denied. (os error 5)",
            "exit code (7)",
        ] {
            assert!(!unreached(error), "{error}");
        }
    }

    /// What the real curl says for each loopback server that fails in its own way.
    #[test]
    fn curls_own_words_tell_a_server_that_was_not_reached_from_one_that_answered() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                std::thread::spawn(move || {
                    let mut request = Vec::new();
                    let mut byte = [0];
                    while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                        request.push(byte[0]);
                    }
                    let request = String::from_utf8_lossy(&request).into_owned();
                    let answer = match request.split(' ').nth(1).unwrap_or_default() {
                        "/half" => "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nabc",
                        "/404" => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        "/500" => "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        "/late" => {
                            std::thread::sleep(Duration::from_secs(20));
                            ""
                        }
                        _ => "",
                    };
                    let _ = stream.write_all(answer.as_bytes());
                });
            }
        });
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let file = std::env::temp_dir().join(format!("h0x-ade-unreached-{}", std::process::id()));
        for (url, seconds, offline) in [
            (format!("http://127.0.0.1:{port}/closed"), "10", true),
            (format!("{base}/cut"), "10", true),
            (format!("{base}/half"), "10", true),
            (format!("{base}/late"), "1", true),
            (format!("{base}/404"), "10", false),
            (format!("{base}/500"), "10", false),
        ] {
            let err = download(&url, &file, seconds).unwrap_err();
            assert_eq!(unreached(&err), offline, "{err}");
        }
        let _ = std::fs::remove_file(&file);
    }

    /// Runs `curl_text` on a GitHub address with a `curl` first on PATH that runs the shell lines
    /// `list` for the file and `sig` for its signature.
    #[cfg(unix)]
    fn curl_text_with(list: &str, sig: &str) -> Result<String, String> {
        let curl = crate::mods::app_dir().join("bin").join("curl");
        fake_exe(&curl, &format!("case \"$*\" in *.minisig*)\n{sig}\n;;\n*)\n{list}\n;;\nesac"));
        // SAFETY: the child process runs this test alone.
        unsafe { std::env::set_var("PATH", format!("{}:/usr/bin:/bin", curl.parent().unwrap().display())) };
        curl_text("https://github.com/hyper-0x/x/releases/latest/download/latest.json")
    }

    /// The shell line for a curl that got `body` (no quotes in it) from GitHub.
    #[cfg(unix)]
    fn got(body: &str) -> String {
        format!("printf '%s\\nhttps://github.com/x' '{body}'")
    }

    #[cfg(unix)]
    #[test]
    fn a_release_list_that_did_not_come_from_our_server_is_unreached_and_a_wrong_one_is_not() {
        if !in_own_home("a_release_list_that_did_not_come_from_our_server_is_unreached_and_a_wrong_one_is_not") {
            return;
        }
        let fails = |code: u32, said: &str| format!("echo 'curl: ({code}) {said}' >&2; exit {code}");
        let (offline, missing) = (fails(6, "Could not resolve host: github.com"), fails(22, "The requested URL returned error: 404"));
        let page = got("<!DOCTYPE html><title>Sign in to the Wi-Fi</title>");
        let list = got("{\"version\":\"9.9.9\"}");
        for (name, list, sig, want) in [
            ("no network", &offline, &offline, true),
            ("cut before the signature", &list, &offline, true),
            ("a portal answers everything", &page, &page, true),
            ("a portal page, no signature", &page, &missing, true),
            ("no list there", &missing, &missing, false),
            ("no signature there", &list, &missing, false),
            ("an unreadable signature", &list, &got("nonsense"), false),
            ("an empty list", &got(""), &missing, false),
        ] {
            let err = curl_text_with(list, sig).unwrap_err();
            assert_eq!(unreached(&err), want, "{name}: {err}");
            assert_eq!(err.contains("not signed by"), list != &offline && list != &missing, "{name}: a refusal still says so: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_web_page_is_one_with_space_or_a_byte_order_mark_before_it_too() {
        if !in_own_home("a_web_page_is_one_with_space_or_a_byte_order_mark_before_it_too") {
            return;
        }
        for before in ["\n", "\r\n  ", "\u{feff}"] {
            let page = got(&format!("{before}<html><body>Sign in</body></html>"));
            let err = curl_text_with(&page, &page).unwrap_err();
            assert!(unreached(&err), "{before:?}: {err}");
        }
    }

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn the_same_failure_is_due_once_a_day_and_another_at_once() {
        let mut state = State::default();
        let now = 2_000 * DAY;
        assert!(state.report_due("update_failed", "check", "app.download-4242: no space after 1200 ms", now));
        // The same one with other numbers of four digits or more, until a whole day after the first.
        for later in [0, 1, DAY - 1] {
            assert!(!state.report_due("update_failed", "check", "app.download-31337: no space after 987654321 ms", now + later), "{later}");
        }
        for (kind, step, error) in [
            ("core_update_failed", "check", "app.download-4242: no space after 1200 ms"),
            ("update_failed", "swap", "app.download-4242: no space after 1200 ms"),
            // Up to three digits are part of what failed, at the end of the text too.
            ("update_failed", "check", "app.download-999: no space after 1200 ms"),
            ("update_failed", "check", "app.download-998: no space after 1200 ms"),
            ("update_failed", "check", "app.download-4242: no space after 1200 ms, code 5"),
            ("update_failed", "check", "app.download-4242: no space after 1200 ms, code 32"),
            ("update_failed", "check", "the download is damaged (checksum mismatch)"),
            ("update_failed", "check", ""),
        ] {
            assert!(state.report_due(kind, step, error, now + 1), "{kind} {step} {error}");
            assert!(!state.report_due(kind, step, error, now + 1), "{kind} {step} {error}");
        }
        assert!(state.report_due("update_failed", "check", "app.download-5555: no space after 6666 ms", now + DAY));
        assert!(!state.report_due("update_failed", "check", "app.download-7777: no space after 8888 ms", now + DAY + 1));
        // What is over a day old is forgotten.
        assert!(state.report_due("update_failed", "check", "new", now + 9 * DAY));
        assert_eq!(state.reported.len(), 1);
    }

    #[test]
    fn another_error_code_is_another_failure() {
        for (one, other) in [
            ("https://github.com/x: curl: (22) The requested URL returned error: 404", "https://github.com/x: curl: (22) The requested URL returned error: 500"),
            ("cannot put the new version in place: failed (os error 5)", "cannot put the new version in place: failed (os error 32)"),
        ] {
            let mut state = State::default();
            assert!(state.report_due("update_failed", "check", one, DAY));
            assert!(state.report_due("update_failed", "check", other, DAY), "{other}");
        }
    }

    #[test]
    fn a_report_noted_in_the_future_does_not_hold_the_next_ones_back_for_good() {
        // The clock was years ahead, then set right: a day later at most the failure is due again.
        for noted in [2_001 * DAY + 1, 20_000 * DAY, u64::MAX] {
            let mut state = State::default();
            assert!(state.report_due("update_failed", "check", "no space", noted));
            let now = 2_000 * DAY;
            let first = state.report_due("update_failed", "check", "no space", now);
            let next = state.report_due("update_failed", "check", "no space", now + DAY);
            assert!(first || next, "{noted}");
        }
        // A clock that says 1970.
        let mut state = State::default();
        assert!(state.report_due("update_failed", "check", "no space", 0));
        assert!(state.report_due("update_failed", "check", "no space", DAY));
    }

    #[test]
    fn the_noted_reports_stay_small_however_many_and_long_they_are() {
        let mut state = State::default();
        // 1,500 failures in one day, each with its own words of 2,000 characters.
        for n in 0..1_500_u32 {
            let word: String = n.to_string().chars().map(|c| (b'a' + c as u8 - b'0') as char).collect();
            state.report_due("update_failed", "check", &format!("{word} {}", "x".repeat(2_000)), 2_000 * DAY);
        }
        let size = serde_json::to_string(&state).unwrap().len();
        assert!(size < 256 * 1024, "{size} bytes, {} reports", state.reported.len());
    }

    #[test]
    fn a_failure_is_noted_in_the_state_file_once_and_an_unreached_server_never() {
        if !in_own_home("a_failure_is_noted_in_the_state_file_once_and_an_unreached_server_never") {
            return;
        }
        let file = crate::mods::app_dir().join("update-state.json");
        let offline = "https://github.com/x: curl: (6) Could not resolve host: github.com";
        let fail = |error: &str| report_failure("update_failed", "check", error);
        fail(offline);
        assert!(!file.exists(), "nothing sent, nothing noted");
        // Missing, damaged, and written before reports were noted: each loads and keeps what it had.
        for (text, bad) in [(None, None), (Some("{ half"), None), (Some(""), None), (Some(r#"{"current":"0.2.0","ok":2,"trying":"0.2.1","bad":"0.2.2"}"#), Some("0.2.2"))] {
            let _ = std::fs::remove_file(&file);
            if let Some(text) = text {
                std::fs::write(&file, text).unwrap();
            }
            let before = State::load();
            assert_eq!(before.bad.as_deref(), bad, "{text:?}");
            fail(offline);
            assert_eq!(State::load(), before, "{text:?}: unreached");
            fail("no space");
            let mut after = State::load();
            assert_eq!(after.reported.len(), 1, "{text:?}");
            after.reported.clear();
            assert_eq!(after, before, "{text:?}: the rest is as it was");
        }
        // The next start reads the file: an hour old is not sent again and keeps its time, a day old is.
        let noted = || State::load().reported.into_values().collect::<Vec<_>>();
        for (age, again) in [(DAY / 24, false), (DAY, true)] {
            let mut state = State::load();
            let at = unix_now() - age;
            state.reported.values_mut().for_each(|t| *t = at);
            state.save();
            fail("no space");
            assert_eq!(noted().len(), 1);
            assert_eq!(noted()[0] != at, again, "{age} seconds old");
        }
        fail("the download is damaged (checksum mismatch)");
        assert_eq!(noted().len(), 2, "a different failure at once");
    }

    #[test]
    fn the_state_file_names_no_folder_person_or_secret_of_a_failure() {
        if !in_own_home("the_state_file_names_no_folder_person_or_secret_of_a_failure") {
            return;
        }
        let home = crate::mods::home().display().to_string();
        for error in [
            format!("{}: Permission denied", Path::new(&home).join("apps").join("h0x-ade").display()),
            "/home/janedoe/apps/h0x-ade.download: No space left on device".to_owned(),
            r"C:\Users\janedoe\Apps\h0x-ade.download: Access is denied.".to_owned(),
            "https://github.com/x?token=topsecret: not signed by the Hyper-0x ADE release key: it has no signature".to_owned(),
        ] {
            report_failure("update_failed", "check", &error);
        }
        let noted: Vec<String> = State::load().reported.into_keys().collect();
        assert!(!noted.is_empty());
        for private in [home.as_str(), "janedoe", "topsecret"] {
            assert!(!noted.iter().any(|n| n.contains(private)), "{private} in {noted:?}");
        }
    }

    /// Two windows, or two threads of one, note failures while another reads what the updater knows.
    #[test]
    fn failures_noted_at_the_same_time_never_lose_the_rest_of_the_state() {
        if !in_own_home("failures_noted_at_the_same_time_never_lose_the_rest_of_the_state") {
            return;
        }
        let known = State { bad: Some("9.9.9".into()), failures: 2, ..State::default() };
        known.save();
        std::thread::scope(|s| {
            for thread in ["a", "b", "c", "d"] {
                s.spawn(move || {
                    for n in 1..=100 {
                        report_failure("update_failed", "check", &format!("{thread} {}", "x".repeat(n)));
                        let state = State::load();
                        assert_eq!((state.bad.as_deref(), state.failures), (Some("9.9.9"), 2), "{thread} {n}");
                    }
                });
            }
        });
    }

    #[test]
    fn changes_made_to_the_state_at_the_same_time_are_all_kept() {
        if !in_own_home("changes_made_to_the_state_at_the_same_time_are_all_kept") {
            return;
        }
        std::thread::scope(|s| {
            for thread in ["a", "b"] {
                s.spawn(move || {
                    for n in 1..=20 {
                        State::change(|state| state.failures += 1);
                        assert!(report_failure("update_failed", "check", &format!("{thread} {}", "x".repeat(n))));
                    }
                });
            }
        });
        let state = State::load();
        assert_eq!((state.failures, state.reported.len()), (40, 40));
    }

    #[test]
    fn a_rollback_notice_says_a_report_was_sent_only_when_one_was() {
        if !in_own_home("a_rollback_notice_says_a_report_was_sent_only_when_one_was") {
            return;
        }
        for (from, reason, sent) in [
            ("99.0.0", "it did not start", true),
            ("99.0.0", "it did not start", false),
            ("99.0.0", "it crashed", true),
            ("99.0.1", "it crashed", true),
        ] {
            write_pending(&pending_path(), from, "98.0.0", reason);
            after_start();
            let said: Vec<_> = take_notices().into_iter().map(|n| n.text).collect();
            let end = if sent { " A report was sent." } else { "" };
            assert_eq!(said, [format!("App update to {from} failed, Hyper-0x ADE went back to 98.0.0.{end}")], "{reason}");
        }
    }

    /// The core says in its own words why it failed; its release list on a loopback server tells whether that was the network.
    #[test]
    fn a_failed_core_update_is_reported_unless_its_release_list_cannot_be_reached() {
        if !in_own_home("a_failed_core_update_is_reported_unless_its_release_list_cannot_be_reached") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        // SAFETY: this child process runs only this test, and no other thread reads the environment yet.
        unsafe { std::env::set_var("H0X_CORE_RELEASES_URL", format!("http://{}/core", listener.local_addr().unwrap())) };
        let routes = Routes::default();
        let asked = release_server(listener, routes.clone());
        let list = "/core/latest/download/latest.json";
        let dir = crate::mods::app_dir().join("cores");
        std::fs::create_dir_all(&dir).unwrap();
        let run_update = |name: &str, reply: &str| {
            #[cfg(unix)]
            let bin = {
                let bin = dir.join(name);
                fake_exe(&bin, &format!("echo '{reply}' >&2\nexit 1"));
                bin
            };
            #[cfg(windows)]
            let bin = {
                let bin = dir.join(format!("{name}.cmd"));
                std::fs::write(&bin, format!("@echo off\r\n>&2 echo {reply}\r\nexit /b 1\r\n")).unwrap();
                bin
            };
            crate::core_bin::use_core(bin);
            update_core();
            let deadline = std::time::Instant::now() + Duration::from_secs(60);
            while core().updating {
                assert!(std::time::Instant::now() < deadline, "the core update never finished");
                std::thread::sleep(Duration::from_millis(50));
            }
            let asked = std::mem::take(&mut *asked.lock().unwrap()).iter().filter(|p| *p == list).count();
            (State::load().reported.len(), asked, take_notices().into_iter().map(|n| n.text).collect::<Vec<_>>())
        };
        set_core(Some("0.1.0".into()), None);
        CORE.lock().unwrap().ready = Some("0.2.0".into());
        let failed = r#"{"error":{"message":"cannot download it","hint":"check your connection"}}"#;
        // The connection is cut, the list is not there (the server answered), the list is there.
        for (answer, reports) in [(Some(None), 0), (None, 1), (Some(Some(b"{}".to_vec())), 1)] {
            let _ = std::fs::remove_file(dir.with_file_name("update-state.json"));
            match answer.clone() {
                Some(answer) => routes.lock().unwrap().insert(list.into(), answer),
                None => routes.lock().unwrap().remove(list),
            };
            assert_eq!(run_update("failed", failed), (reports, 1, vec![]), "{answer:?}");
            assert_eq!(core().error.as_deref(), Some("cannot download it (check your connection)"), "{answer:?}: the page says it either way");
        }
        // A core that was put back had its download: reported without asking for the list, and once a day.
        let _ = std::fs::remove_file(dir.with_file_name("update-state.json"));
        routes.lock().unwrap().insert(list.into(), None);
        let back = "Core update to 0.2.0 failed, Hyper-0x ADE went back to 0.1.0.";
        for text in [format!("{back} A report was sent."), back.to_owned()] {
            assert_eq!(run_update("back", r#"{"rolled_back":true,"error":"smoke test failed"}"#), (1, 0, vec![text]));
        }
    }

    #[test]
    fn state_written_by_a_newer_version_still_loads_and_wrong_types_do_not() {
        let state: State = serde_json::from_str(r#"{"current":"0.2.0","ok":2,"trying":null,"bad":"0.2.1","schema":3,"history":[1]}"#).unwrap();
        assert_eq!((state.current.as_str(), state.ok, state.trying, state.bad.as_deref()), ("0.2.0", 2, None, Some("0.2.1")));
        for text in [r#"{"ok":-1}"#, r#"{"ok":4294967296}"#, r#"{"trying":5}"#, "null"] {
            assert!(serde_json::from_str::<State>(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn roll_back_takes_the_first_free_failed_slot_and_refuses_a_previous_that_is_a_file() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-roll-back-slots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("Zo\u{eb} \u{4e2d}\u{6587}").join("h0x-ade");
        let previous = beside(&root, ".previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("which"), "new").unwrap();
        // A file where the old version should be: an error, and nothing moves.
        std::fs::write(&previous, "not a folder").unwrap();
        assert!(roll_back(&root).unwrap_err().contains("is not there"));
        assert_eq!(std::fs::read_to_string(root.join("which")).unwrap(), "new");
        assert!(!failed_path(&root, 1).exists());
        std::fs::remove_file(&previous).unwrap();
        // Slots 1 (a folder) and 3 (a file) are taken: the first gap is used.
        std::fs::create_dir_all(failed_path(&root, 1)).unwrap();
        std::fs::write(failed_path(&root, 3), "kept").unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::write(previous.join("which"), "old").unwrap();
        assert_eq!(roll_back(&root).unwrap(), failed_path(&root, 2));
        assert_eq!(std::fs::read_to_string(root.join("which")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(failed_path(&root, 2).join("which")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(failed_path(&root, 3)).unwrap(), "kept");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn failed_path_keeps_windows_and_verbatim_paths_intact() {
        for (root, want) in [
            (r"C:\Users\Zoë Q\AppData\Local\h0x-ade", r"C:\Users\Zoë Q\AppData\Local\h0x-ade.failed-2"),
            (r"\\?\C:\Program Files\HyperOx\h0x-ade", r"\\?\C:\Program Files\HyperOx\h0x-ade.failed-2"),
            (r"\\server\share\it's here\h0x-ade", r"\\server\share\it's here\h0x-ade.failed-2"),
            ("/opt/my apps/h0x-ade", "/opt/my apps/h0x-ade.failed-2"),
        ] {
            assert_eq!(failed_path(Path::new(root), 2), PathBuf::from(want));
        }
    }

    #[test]
    fn watch_script_keeps_windows_backslash_and_verbatim_paths_literal() {
        let w = watch_of(
            r"C:\Users\Zoë Q\AppData\Local\h0x-ade",
            r"C:\Users\Zoë Q\AppData\Local\h0x-ade.previous",
            r"\\?\C:\Users\Zoë Q\.config\h0x-ade\started-0.2.0",
            r"\\server\share\$env:TEMP\pending-rollback.json",
        );
        let script = watch_script(u32::MAX, &w);
        let head = script.lines().next().unwrap();
        assert!(head.starts_with("$old = 4294967295; "), "{head}");
        assert!(head.contains(r"$root = 'C:\Users\Zoë Q\AppData\Local\h0x-ade'; "), "{head}");
        assert!(head.contains(r"$previous = 'C:\Users\Zoë Q\AppData\Local\h0x-ade.previous'; "), "{head}");
        assert!(head.contains(r"$marker = '\\?\C:\Users\Zoë Q\.config\h0x-ade\started-0.2.0'; "), "{head}");
        assert!(head.contains(r"$pending = '\\server\share\$env:TEMP\pending-rollback.json'; "), "single quotes keep $env: literal");
    }

    #[test]
    fn pending_rollback_reads_what_both_helpers_write() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-pending-formats-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pending-rollback.json");
        assert!(take_pending(&dir.join("missing").join("pending-rollback.json")).is_none(), "no folder, no rollback");
        let cases = [
            // WATCH_SH's printf.
            (r#"{"from":"0.2.0-rc.1","to":"0.1.9","reason":"the new version exited before it started OK"}"#, "0.2.0-rc.1", "0.1.9", "the new version exited before it started OK"),
            // WATCH_PS's ConvertTo-Json -Compress: a hashtable, so any key order.
            (r#"{"reason":"the new version did not start OK within 60 seconds","to":"0.1.9","from":"0.2.0"}"#, "0.2.0", "0.1.9", "the new version did not start OK within 60 seconds"),
            // A later version may add fields.
            (r#"{"from":"0.2.0","to":"0.1.9","reason":"Zo\u00eb \"x\"","schema":2}"#, "0.2.0", "0.1.9", "Zo\u{eb} \"x\""),
        ];
        for (text, from, to, reason) in cases {
            std::fs::write(&path, text).unwrap();
            let pending = take_pending(&path).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((pending.from.as_str(), pending.to.as_str(), pending.reason.as_str()), (from, to, reason));
            assert!(!path.exists());
        }
        for text in [r#"{"from":null,"to":"0.1.9","reason":"x"}"#, r#"{"from":"0.2.0","to":"0.1.9"}"#, r#"{"to":"0.1.9","reason":"x"}"#, "{}", "null"] {
            std::fs::write(&path, text).unwrap();
            assert!(take_pending(&path).is_none(), "{text}");
            assert!(!path.exists(), "a note missing a field is still deleted: {text}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn fake_exe(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Runs `WATCH_SH` with the arguments `relaunch_expected` gives it, for an app that
    /// has already quit (no such pid), with `<root>/h0x-ade` as the executable.
    #[cfg(unix)]
    fn run_watch_sh(root: &Path, marker: &Path, pending: &Path) -> std::process::ExitStatus {
        run_watch_text(WATCH_SH, root, marker, pending)
    }

    #[cfg(unix)]
    fn run_watch_text(script: &str, root: &Path, marker: &Path, pending: &Path) -> std::process::ExitStatus {
        let mut previous = root.as_os_str().to_os_string();
        previous.push(".previous");
        Command::new("sh")
            .current_dir(root.parent().unwrap())
            .arg("-c")
            .arg(script)
            .arg("999999999")
            .arg(root)
            .arg(&previous)
            .arg(root.join("h0x-ade"))
            .arg(marker)
            .arg(pending)
            .arg("0.2.0")
            .arg("0.1.9")
            .arg(marker.with_file_name("quit-0.2.0"))
            .env(RELAUNCHED, "1")
            .env("H0X_TEST_MARKER", marker)
            .env("H0X_TEST_QUIT", marker.with_file_name("quit-0.2.0"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn watch_sh_puts_previous_back_when_the_new_version_exits_before_it_starts_ok() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-watch-sh-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        // Spaces, quotes, shell syntax and non-ASCII in the install path stay one word.
        let base = parent.join("it's \"my\" $(touch pwned) `touch pwned` Zo\u{eb} \u{4e2d}\u{6587}");
        let root = base.join("h0x-ade");
        let mut previous = root.as_os_str().to_os_string();
        previous.push(".previous");
        let previous = PathBuf::from(previous);
        let mark = "printf %s \"$H0X_ADE_RELAUNCHED\" > \"$(dirname \"$0\")/mark\"";
        fake_exe(&root.join("h0x-ade"), &format!("{mark}; exit 3"));
        fake_exe(&previous.join("h0x-ade"), &format!("{mark}; touch \"$(dirname \"$0\")/old-ran\""));
        // A failure kept from before is not overwritten.
        std::fs::create_dir_all(failed_path(&root, 1)).unwrap();
        let marker = base.join("started-0.2.0");
        let pending = base.join("pending-rollback.json");
        let began = std::time::Instant::now();
        assert!(run_watch_sh(&root, &marker, &pending).success(), "the old version ran in the helper's place");
        assert!(began.elapsed() < Duration::from_secs(10), "an exit is noticed without waiting out the 60 seconds");
        assert!(root.join("old-ran").exists(), "the old version was started from the install path");
        assert!(!previous.exists());
        assert!(failed_path(&root, 2).join("h0x-ade").exists(), "the new version is kept at the next free .failed-<n>");
        for (which, dir) in [("new", failed_path(&root, 2)), ("old", root.clone())] {
            assert_eq!(std::fs::read_to_string(dir.join("mark")).unwrap(), "1", "the {which} version is told that the helper started it");
        }
        assert!(std::fs::read_dir(failed_path(&root, 1)).unwrap().next().is_none(), "the earlier failure is untouched");
        let note = take_pending(&pending).expect("the helper leaves a note");
        assert_eq!((note.from.as_str(), note.to.as_str(), note.reason.as_str()), ("0.2.0", "0.1.9", "the new version exited before it started OK"));
        assert!(!parent.join("pwned").exists() && !base.join("pwned").exists(), "no path text ran as a command");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[cfg(unix)]
    #[test]
    fn watch_sh_leaves_a_new_version_that_starts_ok_in_place() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-watch-sh-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("my apps").join("h0x-ade");
        let previous = parent.join("my apps").join("h0x-ade.previous");
        fake_exe(&root.join("h0x-ade"), "touch \"$H0X_TEST_MARKER\"");
        fake_exe(&previous.join("h0x-ade"), "exit 0");
        let marker = parent.join("started-0.2.0");
        let pending = parent.join("pending-rollback.json");
        assert!(run_watch_sh(&root, &marker, &pending).success());
        assert!(root.join("h0x-ade").exists() && previous.join("h0x-ade").exists(), "nothing moved");
        assert!(!failed_path(&root, 1).exists());
        assert!(!pending.exists(), "no rollback, no note");
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[cfg(unix)]
    #[test]
    fn watch_sh_without_previous_keeps_the_new_install_and_writes_no_note() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-watch-sh-no-previous-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("my apps").join("h0x-ade");
        fake_exe(&root.join("h0x-ade"), "exit 3");
        let marker = parent.join("started-0.2.0");
        let pending = parent.join("pending-rollback.json");
        assert_eq!(run_watch_sh(&root, &marker, &pending).code(), Some(1));
        assert_eq!(std::fs::read_to_string(root.join("h0x-ade")).unwrap(), "#!/bin/sh\nexit 3\n", "the install is put back, not lost");
        assert!(!failed_path(&root, 1).exists());
        assert!(!pending.exists(), "nothing was rolled back, so nothing to report");
        let _ = std::fs::remove_dir_all(&parent);
    }

    // The helper of the version before waits for the marker only: a core update may take longer than its 60
    // seconds (3 here) once the marker is there.
    #[cfg(unix)]
    #[test]
    fn watch_sh_lets_a_new_version_work_on_past_the_deadline_once_the_marker_is_there() {
        assert_eq!(WATCH_SH.matches("-lt 60").count(), 1);
        let short = WATCH_SH.replace("-lt 60", "-lt 3");
        // Works on until the test says "go", for 60 seconds at most.
        let works_on = "sleep 1; touch \"$H0X_TEST_MARKER\"; cd \"$(dirname \"$0\")\"; n=0; \
            while [ $n -lt 600 ]; do [ -e go ] && { touch went-on; exit; }; n=$((n+1)); sleep 0.1; done";
        for (name, body, kept) in [
            ("in-time", works_on, true),
            ("never", "exec sleep 30", false),
            ("too-late", "sleep 9; touch \"$H0X_TEST_MARKER\"", false),
        ] {
            let parent = std::env::temp_dir().join(format!("h0x-ade-watch-sh-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&parent);
            let root = parent.join("my apps").join("h0x-ade");
            let previous = parent.join("my apps").join("h0x-ade.previous");
            fake_exe(&root.join("h0x-ade"), body);
            fake_exe(&previous.join("h0x-ade"), "touch \"$(dirname \"$0\")/old-ran\"");
            let (marker, pending) = (parent.join("started-0.2.0"), parent.join("pending-rollback.json"));
            let began = std::time::Instant::now();
            assert!(run_watch_text(&short, &root, &marker, &pending).success(), "{name}");
            if kept {
                assert!(began.elapsed() < Duration::from_secs(50), "the helper is done with the marker");
                // Past the deadline the new version is still there.
                std::thread::sleep(Duration::from_secs(5).saturating_sub(began.elapsed()));
                std::fs::write(root.join("go"), "").unwrap();
                let said = std::time::Instant::now();
                while !root.join("went-on").exists() {
                    assert!(said.elapsed() < Duration::from_secs(30), "the new version was stopped");
                    std::thread::sleep(Duration::from_millis(100));
                }
            } else {
                let note = take_pending(&pending).expect("the helper leaves a note");
                assert_eq!((note.from.as_str(), note.to.as_str(), note.reason.as_str()), ("0.2.0", "0.1.9", "the new version did not start OK within 60 seconds"), "{name}");
                assert!(root.join("old-ran").exists() && !marker.exists(), "{name}");
            }
            assert_eq!((previous.exists(), failed_path(&root, 1).exists(), pending.exists()), (kept, !kept, false), "{name}");
            let _ = std::fs::remove_dir_all(&parent);
        }
    }

    /// The same with the PowerShell helper and a deadline of 5 seconds.
    #[cfg(windows)]
    #[test]
    fn watch_ps_lets_a_new_version_work_on_past_the_deadline_once_the_marker_is_there() {
        // `ping -n N` takes N - 1 seconds.
        for (name, body, kept) in [
            ("in-time", "@ping -n 2 127.0.0.1 >nul\r\n@type nul >\"%H0X_TEST_MARKER%\"\r\n@ping -n 10 127.0.0.1 >nul\r\n@type nul >\"%~dp0went-on\"\r\n", true),
            ("never", "@ping -n 31 127.0.0.1 >nul\r\n", false),
            ("too-late", "@ping -n 16 127.0.0.1 >nul\r\n@type nul >\"%H0X_TEST_MARKER%\"\r\n", false),
        ] {
            let parent = std::env::temp_dir().join(format!("h0x-ade-watch-ps-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&parent);
            let base = parent.join("it's my apps");
            let (root, previous) = (base.join("h0x-ade"), base.join("h0x-ade.previous"));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::create_dir_all(&previous).unwrap();
            std::fs::write(root.join("h0x-ade.cmd"), body).unwrap();
            std::fs::write(previous.join("h0x-ade.cmd"), "@type nul >\"%~dp0old-ran\"\r\n").unwrap();
            let w = Watch {
                root: root.clone(),
                previous: previous.clone(),
                exe: root.join("h0x-ade.cmd"),
                marker: base.join("started-0.2.0"),
                quit: base.join("quit-0.2.0"),
                pending: base.join("pending-rollback.json"),
                new: "0.2.0".into(),
                old: "0.1.9".into(),
            };
            let script = watch_script(999_999_999, &w);
            assert_eq!(script.matches("AddSeconds(60)").count(), 1);
            let script = script.replace("AddSeconds(60)", "AddSeconds(5)");
            let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
            let status = Command::new(powershell)
                .current_dir(&parent)
                .env(RELAUNCHED, "1")
                .env("H0X_TEST_MARKER", &w.marker)
                .args(["-NoProfile", "-NonInteractive", "-Command", script.as_str()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "{name}");
            let ran = root.join(if kept { "went-on" } else { "old-ran" });
            let began = std::time::Instant::now();
            while !ran.exists() {
                assert!(began.elapsed() < Duration::from_secs(30), "{name}: {} never came", ran.display());
                std::thread::sleep(Duration::from_millis(100));
            }
            let note = take_pending(&w.pending).map(|n| (n.from, n.to, n.reason));
            let want = (!kept).then(|| ("0.2.0".to_owned(), "0.1.9".to_owned(), "the new version did not start OK within 60 seconds".to_owned()));
            assert_eq!(note, want, "{name}");
            assert_eq!((previous.exists(), failed_path(&root, 1).exists(), w.marker.exists()), (kept, !kept, kept), "{name}");
            let _ = std::fs::remove_dir_all(&parent);
        }
    }

    #[test]
    fn newer_compares_pre_releases_per_semver() {
        assert!(newer("1.0.0-rc.10", "1.0.0-rc.9"), "numbers compare as numbers");
        assert!(!newer("1.0.0-rc.9", "1.0.0-rc.10"));
        assert!(newer("1.0.0-rc.1", "1.0.0-beta.5"), "words compare as text");
        assert!(newer("1.0.0-rc", "1.0.0-1"), "a number is before a word");
        assert!(!newer("1.0.0-1", "1.0.0-rc"));
        assert!(newer("1.0.0-rc.1.1", "1.0.0-rc.1"), "more parts are later");
        assert!(!newer("1.0.0-rc.1", "1.0.0-rc.1.1"));
        assert!(!newer("1.0.0-rc.1", "1.0.0-rc.1"));
        assert!(newer("1.0.0", "1.0.0-rc.99"));
        assert!(!newer("1.0.0-rc.99", "1.0.0"));
        assert!(newer("1.0.1-alpha", "1.0.0"), "the core numbers come first");
        assert!(!newer("1.0.0+build.2", "1.0.0+build.1"), "build metadata is ignored");
        assert!(newer("v1.0.0+b", "1.0.0-rc.1"));
    }

    #[test]
    fn the_app_notice_says_the_previous_version_when_the_old_one_is_not_known() {
        assert_eq!(rolled_back_text("App", "0.2.0", "the previous version"), "App update to 0.2.0 failed, Hyper-0x ADE went back to the previous version. A report was sent.");
    }

    #[test]
    fn quit_and_started_markers_are_per_version() {
        assert_ne!(quit_marker("0.2.0"), quit_marker("0.2.1"));
        assert_ne!(quit_marker("0.2.0"), started_marker("0.2.0"));
        assert!(quit_marker("0.2.0").ends_with("quit-0.2.0"));
    }

    #[cfg(unix)]
    #[test]
    fn watch_sh_leaves_a_new_version_that_was_quit_on_purpose_without_rolling_back() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-watch-sh-quit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("my apps").join("h0x-ade");
        let previous = parent.join("my apps").join("h0x-ade.previous");
        // Quit from the setup screen: no started marker, only the quit marker.
        fake_exe(&root.join("h0x-ade"), "touch \"$H0X_TEST_QUIT\"; exit 0");
        fake_exe(&previous.join("h0x-ade"), "exit 0");
        let marker = parent.join("started-0.2.0");
        let pending = parent.join("pending-rollback.json");
        assert!(run_watch_sh(&root, &marker, &pending).success());
        assert!(root.join("h0x-ade").exists() && previous.join("h0x-ade").exists(), "nothing moved");
        assert!(!failed_path(&root, 1).exists());
        assert!(!pending.exists(), "a clean quit leaves no note");
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// What the loopback release server answers per path: a body, or None to drop the connection.
    type Routes = std::sync::Arc<Mutex<std::collections::HashMap<String, Option<Vec<u8>>>>>;

    /// A plain-http release server on `listener` (the loopback stub only unit tests trust; a
    /// release is unsigned unless its `.minisig` route is set): answers each GET from `routes`, 404 for a path not there, and
    /// records the paths asked for. Runs until the process ends.
    fn release_server(listener: std::net::TcpListener, routes: Routes) -> std::sync::Arc<Mutex<Vec<String>>> {
        use std::io::{Read, Write};
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                }
                let path = String::from_utf8_lossy(&request).split(' ').nth(1).unwrap_or_default().to_owned();
                log.lock().unwrap().push(path.clone());
                let answer = routes.lock().unwrap().get(&path).cloned();
                match answer {
                    Some(Some(body)) => {
                        let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        let _ = stream.write_all(&body);
                    }
                    Some(None) => {}
                    None => {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        asked
    }

    /// Runs the unit test `name` again in a child process on a fresh app home (`H0X_ADE_HOME`
    /// holding settings `{"share_analytics": false}`) with no releases site set: the updater's
    /// state, markers, notices and core are process-wide. True in the child, which then runs
    /// the test; false in the parent once the child passed.
    fn in_own_home(name: &str) -> bool {
        const CHILD: &str = "H0X_TEST_UPDATE_OWN_HOME";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = std::env::temp_dir().join(format!("h0x-ade-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("settings.json"), r#"{"share_analytics": false}"#).unwrap();
        let test = format!("update::tests::{name}");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"]).env(CHILD, "1").env("H0X_ADE_HOME", &home);
        for key in ["H0X_ADE_RELEASES_URL", "H0X_CORE_RELEASES_URL", "H0X_RUNTIME_RELEASES_URL", "H0X_ADE_UPDATE_EXPECTED"] {
            child.env_remove(key);
        }
        let out = child.output().unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    /// `latest.json` offering `version` for this platform at `url` with checksum `sha`.
    fn latest_json(version: &str, url: &str, sha: &str) -> Option<Vec<u8>> {
        Some(format!(r#"{{"version":"{version}","targets":{{"{}":{{"url":"{url}","sha256":"{sha}"}}}}}}"#, target()).into_bytes())
    }

    /// A release tarball like CI's (built in `dir`): the `h0x-ade` folder with its icon and
    /// an executable running `body`.
    #[cfg(target_os = "linux")]
    fn release_tarball(dir: &Path, body: &str) -> Vec<u8> {
        let _ = std::fs::remove_dir_all(dir);
        fake_exe(&dir.join("h0x-ade").join("h0x-ade"), body);
        std::fs::write(dir.join("h0x-ade").join("h0x-ade.svg"), "<svg/>").unwrap();
        let tarball = dir.join("release.tar.gz");
        run(Command::new("tar").arg("-czf").arg(&tarball).arg("-C").arg(dir).arg("h0x-ade")).unwrap();
        std::fs::read(&tarball).unwrap()
    }

    /// The running version installed in the app home; started, it leaves `old-ran` beside itself.
    #[cfg(target_os = "linux")]
    fn old_install() -> PathBuf {
        let root = crate::mods::app_dir().join("install").join("h0x-ade");
        let v = env!("CARGO_PKG_VERSION");
        fake_exe(&root.join("h0x-ade"), &format!(r#"case "$1" in --version) echo "h0x-ade {v}";; *) touch "$(dirname "$0")/old-ran";; esac"#));
        std::fs::write(root.join("h0x-ade.svg"), "<svg/>").unwrap();
        root
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_newer_release_is_downloaded_checked_staged_once_and_swapped_in_with_the_old_one_kept() {
        if !in_own_home("a_newer_release_is_downloaded_checked_staged_once_and_swapped_in_with_the_old_one_kept") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let root = old_install();
        let bytes = release_tarball(&crate::mods::app_dir().join("release"), r#"case "$1" in --version) echo "h0x-ade 99.0.0";; *) exit 0;; esac"#);
        let file = "/download/v99.0.0/h0x-ade-linux.tar.gz";
        let routes = Routes::default();
        // The checksum compares case-blind. No changelog is published: notes are optional.
        routes.lock().unwrap().insert("/latest/download/latest.json".into(), latest_json("99.0.0", &format!("{url}{file}"), &sha256(&bytes).to_ascii_uppercase()));
        routes.lock().unwrap().insert(file.into(), Some(bytes));
        let asked = release_server(listener, routes);
        let asked = || asked.lock().unwrap().clone();
        assert_eq!(check_from(&root, &url), Ok(Some("99.0.0".to_owned())));
        // Under cfg(test) the loopback stub is checked against the test key when it serves a
        // signature, so each signed file (latest.json, the tarball) is followed by a `.minisig` request.
        assert_eq!(
            asked(),
            vec![
                "/latest/download/latest.json",
                "/latest/download/latest.json.minisig",
                "/download/v99.0.0/changelog.md",
                file,
                "/download/v99.0.0/h0x-ade-linux.tar.gz.minisig"
            ]
        );
        assert_eq!(version_of(&beside(&root, ".new")).as_deref(), Some("99.0.0"), "the checked release is staged");
        assert_eq!(std::fs::read_to_string(beside(&root, ".new.json")).unwrap(), r#"{"version":"99.0.0"}"#);
        assert!(!beside(&root, ".download").exists(), "the work folder is cleaned up");
        assert_eq!(version_of(&root).as_deref(), Some(env!("CARGO_PKG_VERSION")), "the install is untouched until the swap");
        // A later check finds it staged and does not download it again.
        assert_eq!(check_from(&root, &url), Ok(Some("99.0.0".to_owned())));
        assert_eq!(asked().iter().filter(|p| *p == file).count(), 1);
        // Applied on quit: the install holds the new version, `.previous` the old one.
        assert!(swap(&root, "99.0.0").is_ok());
        assert_eq!(version_of(&root).as_deref(), Some("99.0.0"));
        assert_eq!(version_of(&beside(&root, ".previous")).as_deref(), Some(env!("CARGO_PKG_VERSION")));
        assert!(!beside(&root, ".new").exists() && !beside(&root, ".new.json").exists());
        assert!(marker().exists(), "the next start brings the core up to date");
        let state = State::load();
        assert_eq!((state.current.as_str(), state.ok, state.trying.as_deref()), ("99.0.0", 0, Some("99.0.0")));
        // The relaunch helper watches the new version and has the old one to go back to.
        let w = watch(&root).expect("a watch with a previous version");
        assert_eq!((w.new.as_str(), w.old.as_str()), ("99.0.0", env!("CARGO_PKG_VERSION")));
        assert_eq!((w.exe, w.previous, w.marker, w.pending), (root.join("h0x-ade"), beside(&root, ".previous"), started_marker("99.0.0"), pending_path()));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_version_that_dies_at_start_is_rolled_back_reported_and_skipped_after_two_tries() {
        if !in_own_home("a_new_version_that_dies_at_start_is_rolled_back_reported_and_skipped_after_two_tries") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let root = old_install();
        let old = env!("CARGO_PKG_VERSION");
        // It says its version, so it is staged, but exits at once when started.
        let bytes = release_tarball(&crate::mods::app_dir().join("release"), r#"case "$1" in --version) echo "h0x-ade 99.0.0";; *) exit 3;; esac"#);
        let file = "/download/v99.0.0/h0x-ade-linux.tar.gz";
        let routes = Routes::default();
        routes.lock().unwrap().insert("/latest/download/latest.json".into(), latest_json("99.0.0", &format!("{url}{file}"), &sha256(&bytes)));
        routes.lock().unwrap().insert(file.into(), Some(bytes));
        let asked = release_server(listener, routes);
        for round in 1..=2u32 {
            assert_eq!(check_from(&root, &url), Ok(Some("99.0.0".to_owned())), "round {round}");
            assert!(swap(&root, "99.0.0").is_ok(), "round {round}");
            let w = watch(&root).expect("a watch with a previous version");
            // What `relaunch_expected` runs, for an app that has already quit (no such pid).
            let status = Command::new("sh")
                .arg("-c")
                .arg(WATCH_SH)
                .arg("999999999")
                .args([w.root.as_os_str(), w.previous.as_os_str(), w.exe.as_os_str(), w.marker.as_os_str(), w.pending.as_os_str()])
                .args([w.new.as_str(), w.old.as_str()])
                .arg(&w.quit)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "round {round}: the old version ran in the helper's place");
            assert_eq!(version_of(&root).as_deref(), Some(old), "round {round}: the old version is back");
            assert!(root.join("old-ran").exists(), "round {round}: and was started");
            assert!(!beside(&root, ".previous").exists(), "round {round}");
            assert_eq!(version_of(&failed_path(&root, round)).as_deref(), Some("99.0.0"), "round {round}: the failed version is kept");
            assert!(pending_path().exists(), "round {round}: the helper left a note");
            // The old version's next start reports it, once.
            let _ = take_notices();
            after_start();
            let notices: Vec<_> = take_notices().into_iter().map(|n| (n.level, n.text)).collect();
            // The same failure on the same day: only the first is sent, and only its notice says so.
            assert_eq!(notices, [("error", told(rolled_back_text("App", "99.0.0", old), round == 1))], "round {round}");
            assert!(!pending_path().exists(), "round {round}: the note is read once");
            let state = State::load();
            assert_eq!((state.failed.as_deref(), state.failures, state.trying.as_deref()), (Some("99.0.0"), round, None), "round {round}");
            std::fs::remove_file(root.join("old-ran")).unwrap();
        }
        // Failed twice in a row: skipped until a newer release, and not downloaded again.
        assert_eq!(State::load().bad.as_deref(), Some("99.0.0"));
        assert_eq!(check_from(&root, &url), Ok(None));
        assert!(!beside(&root, ".new").exists());
        assert_eq!(version_of(&root).as_deref(), Some(old));
        assert_eq!(asked.lock().unwrap().iter().filter(|p| *p == file).count(), 2);
    }

    #[test]
    fn a_deleted_install_folder_does_not_block_the_download_and_leaves_no_work_folder() {
        if !in_own_home("a_deleted_install_folder_does_not_block_the_download_and_leaves_no_work_folder") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let root = crate::mods::app_dir().join("gone").join("h0x-ade");
        assert!(!root.parent().unwrap().exists(), "neither the install nor its folder is there");
        let file = "/download/v99.0.0/h0x-ade.tar.gz";
        let bytes = b"a release file".to_vec();
        let routes = Routes::default();
        routes.lock().unwrap().insert("/latest/download/latest.json".into(), latest_json("99.0.0", &format!("{url}{file}"), &sha256(&bytes)));
        routes.lock().unwrap().insert(file.into(), Some(bytes));
        let asked = release_server(listener, routes);
        // Not a tarball: it fails only after the space check let the download go ahead.
        let result = check_from(&root, &url);
        assert!(result.as_ref().is_err_and(|e| !e.starts_with("not enough space")), "{result:?}");
        assert_eq!(asked.lock().unwrap().iter().filter(|p| *p == file).count(), 1, "the download was made");
        for suffix in [".new", ".new.json", ".download"] {
            assert!(!beside(&root, suffix).exists(), "{suffix} was left");
        }
        assert!(!root.exists(), "the install is not made up");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_download_leaves_an_earlier_staged_update_intact() {
        if !in_own_home("a_failed_download_leaves_an_earlier_staged_update_intact") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let root = old_install();
        fake_exe(&beside(&root, ".new").join("h0x-ade"), r#"echo "h0x-ade 98.0.0""#);
        std::fs::write(beside(&root, ".new.json"), r#"{"version":"98.0.0"}"#).unwrap();
        assert_eq!(staged_version(&root).as_deref(), Some("98.0.0"), "an earlier download is staged");
        let file = "/download/v99.0.0/h0x-ade-linux.tar.gz";
        let bytes = b"a release file".to_vec();
        let routes = Routes::default();
        routes.lock().unwrap().insert("/latest/download/latest.json".into(), latest_json("99.0.0", &format!("{url}{file}"), &sha256(&bytes)));
        routes.lock().unwrap().insert(file.into(), Some(bytes));
        let _asked = release_server(listener, routes);
        let result = check_from(&root, &url);
        assert!(result.is_err(), "{result:?}");
        assert_eq!(staged_version(&root).as_deref(), Some("98.0.0"), "the staged update is neither removed nor replaced");
        assert_eq!(std::fs::read_to_string(beside(&root, ".new.json")).unwrap(), r#"{"version":"98.0.0"}"#);
        assert!(!beside(&root, ".download").exists(), "the work folder is cleaned up");
        assert_eq!(version_of(&root).as_deref(), Some(env!("CARGO_PKG_VERSION")), "the install is untouched");
    }

    #[test]
    fn the_error_kind_comes_back_with_the_error() {
        if !in_own_home("the_error_kind_comes_back_with_the_error") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let root = crate::mods::app_dir().join("install").join("h0x-ade");
        std::fs::create_dir_all(&root).unwrap();
        let latest = "/latest/download/latest.json";
        let file = "/download/v99.0.0/h0x-ade.tar.gz";
        let routes = Routes::default();
        let _asked = release_server(listener, routes.clone());
        let serve = |path: &str, body: Option<Vec<u8>>| {
            routes.lock().unwrap().insert(path.to_owned(), body);
        };
        let kind = |root: &Path| check_inner(root, &url).unwrap_err().0;
        // A manifest that is empty, garbage, has no version, or is missing: the check failed.
        for body in [Some(Vec::new()), Some(b"not json".to_vec()), Some(b"{}".to_vec()), None] {
            serve(latest, body.clone());
            assert_eq!(kind(&root), "check", "{body:?}");
        }
        // A damaged tarball: the check worked and the download did not.
        let at = format!("{url}{file}");
        serve(file, Some(b"a release file".to_vec()));
        serve(latest, latest_json("99.0.0", &at, &sha256(b"another release file")));
        assert_eq!(kind(&root), "download");
        // Too little space is a download error too.
        let space = ensure_space_with(Some(1), &beside(&root, ".download"), "99.0.0");
        set_app_error_kind("download", &space.map(|()| None));
        assert_eq!(app_error_kind(), Some("download"));
        set_app_error_kind("check", &Err("offline".into()));
        assert_eq!(app_error_kind(), Some("check"));
        assert_eq!(status()["app"]["error_kind"], "check");
        set_app_error_kind("check", &Ok(None));
        assert_eq!(app_error_kind(), None);
    }

    #[test]
    fn a_damaged_dropped_or_unusable_release_is_refused_and_nothing_is_staged() {
        if !in_own_home("a_damaged_dropped_or_unusable_release_is_refused_and_nothing_is_staged") {
            return;
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let home = crate::mods::app_dir();
        let root = home.join("install").join("h0x-ade");
        std::fs::create_dir_all(&root).unwrap();
        let latest = "/latest/download/latest.json";
        let file = "/download/v99.0.0/h0x-ade.tar.gz";
        let at = format!("{url}{file}");
        let routes = Routes::default();
        let asked = release_server(listener, routes.clone());
        let serve = |path: &str, body: Option<Vec<u8>>| {
            routes.lock().unwrap().insert(path.to_owned(), body);
        };
        let downloads = || asked.lock().unwrap().iter().filter(|p| *p == file).count();
        let nothing_staged = |case: &str| {
            for suffix in [".new", ".new.json", ".download"] {
                assert!(!beside(&root, suffix).exists(), "{case}: {suffix} was left");
            }
            let sealed = std::fs::read_dir(&home).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("sealed-")).count();
            assert_eq!(sealed, 0, "{case}: a sealed copy was left");
            assert!(std::fs::read_dir(&root).unwrap().next().is_none(), "{case}: the install changed");
        };
        let bytes = b"a release file".to_vec();
        serve(file, Some(bytes.clone()));
        // Another file's checksum, or none at all.
        for sha in [sha256(b"another release file"), String::new()] {
            serve(latest, latest_json("99.0.0", &at, &sha));
            assert_eq!(check_from(&root, &url), Err("the download is damaged (checksum mismatch)".to_owned()), "sha {sha:?}");
            nothing_staged("checksum");
        }
        assert_eq!(downloads(), 2);
        // The right checksum, but not a tarball: extracting it fails.
        serve(latest, latest_json("99.0.0", &at, &sha256(&bytes)));
        let unpacked = check_from(&root, &url);
        assert!(unpacked.is_err(), "{unpacked:?}");
        nothing_staged("not a tarball");
        // The download breaks off, or the file is not there.
        serve(file, None);
        let dropped = check_from(&root, &url);
        assert!(dropped.as_ref().is_err_and(|e| e.starts_with(&format!("{at}: "))), "{dropped:?}");
        nothing_staged("dropped");
        routes.lock().unwrap().remove(file);
        let missing = check_from(&root, &url);
        assert!(missing.as_ref().is_err_and(|e| e.starts_with(&format!("{at}: "))), "{missing:?}");
        nothing_staged("missing");
        // No build for this platform, the running version, or an older one: nothing is downloaded.
        let before = downloads();
        serve(latest, Some(br#"{"version":"99.0.0","targets":{}}"#.to_vec()));
        assert_eq!(check_from(&root, &url), Ok(None));
        for version in [env!("CARGO_PKG_VERSION"), "0.0.1"] {
            serve(latest, latest_json(version, &at, &sha256(&bytes)));
            assert_eq!(check_from(&root, &url), Ok(None), "{version}");
        }
        // An unreadable manifest is an error.
        for body in [&b""[..], &b"not json"[..], &br#"{"version":1}"#[..], &br#"["99.0.0"]"#[..]] {
            serve(latest, Some(body.to_vec()));
            let read = check_from(&root, &url);
            assert!(read.as_ref().is_err_and(|e| e.starts_with("latest/download/latest.json: ")), "{body:?}: {read:?}");
        }
        assert_eq!(downloads(), before);
        nothing_staged("manifests");
        // A tarball whose program says another version than the manifest.
        #[cfg(target_os = "linux")]
        {
            let other = release_tarball(&home.join("release"), r#"echo "h0x-ade 98.0.0""#);
            serve(latest, latest_json("99.0.0", &at, &sha256(&other)));
            serve(file, Some(other));
            assert_eq!(check_from(&root, &url), Err("the download doesn't run as 99.0.0".to_owned()));
            nothing_staged("another version");
        }
    }

    #[test]
    fn an_unreachable_release_site_changes_nothing_and_the_next_check_recovers() {
        if !in_own_home("an_unreachable_release_site_changes_nothing_and_the_next_check_recovers") {
            return;
        }
        // A port nothing listens on: the site is unreachable.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let app = format!("{url}/app");
        // SAFETY: this child process runs only this test, and no other thread reads the environment yet.
        unsafe { std::env::set_var("H0X_CORE_RELEASES_URL", format!("{url}/core")) };
        let root = crate::mods::app_dir().join("install").join("h0x-ade");
        std::fs::create_dir_all(&root).unwrap();
        set_core(Some("0.1.0".into()), None);
        let app_check = check_from(&root, &app);
        assert!(app_check.as_ref().is_err_and(|e| e.starts_with(&format!("{app}/latest/download/latest.json: "))), "{app_check:?}");
        let core_check = check_core();
        assert!(core_check.as_ref().is_err_and(|e| e.starts_with(&format!("{url}/core/latest/download/latest.json: "))), "{core_check:?}");
        assert_eq!(checked_at(app_check.is_ok() && core_check.is_ok(), 100), None, "a failed check clears the last-checked time");
        assert_eq!(core().ready, None);
        assert!(std::fs::read_dir(&root).unwrap().next().is_none(), "the install is untouched");
        for suffix in [".new", ".new.json", ".download"] {
            assert!(!beside(&root, suffix).exists(), "{suffix}");
        }
        assert!(take_notices().is_empty(), "an offline check shows nothing");
        // Back online at the same address.
        let routes = Routes::default();
        let asked = release_server(std::net::TcpListener::bind(("127.0.0.1", port)).unwrap(), routes.clone());
        let serve = |path: &str, body: Option<Vec<u8>>| {
            routes.lock().unwrap().insert(path.to_owned(), body);
        };
        let core_latest = "/core/latest/download/latest.json";
        let core_release = |version: &str, generation: u64| Some(format!(r#"{{"version":"{version}","generation":{generation}}}"#).into_bytes());
        serve("/app/latest/download/latest.json", Some(format!(r#"{{"version":"{}"}}"#, env!("CARGO_PKG_VERSION")).into_bytes()));
        serve(core_latest, core_release("0.2.0", crate::core_link::GENERATION));
        let app_check = check_from(&root, &app);
        assert_eq!(app_check, Ok(None));
        let core_check = check_core();
        assert_eq!(core_check, Ok(()));
        assert_eq!(checked_at(app_check.is_ok() && core_check.is_ok(), 300), Some(300));
        assert_eq!(core().ready.as_deref(), Some("0.2.0"), "the newer core is offered");
        // Another generation, or nothing newer, is not offered.
        for (version, generation) in [("0.3.0", crate::core_link::GENERATION + 1), ("0.1.0", crate::core_link::GENERATION)] {
            serve(core_latest, core_release(version, generation));
            assert_eq!(check_core(), Ok(()));
            assert_eq!(core().ready, None, "{version} generation {generation}");
        }
        // A core a package manager owns is still checked, to report a release (never installed here)...
        let before = asked.lock().unwrap().len();
        set_core(Some("0.1.0".into()), Some("homebrew".into()));
        assert_eq!(check_core(), Ok(()));
        let managed = asked.lock().unwrap().len();
        assert!(managed > before, "a managed core's release check is made");
        // ...but none connected is never checked.
        set_core(None, None);
        assert_eq!(check_core(), Ok(()));
        assert_eq!(asked.lock().unwrap().len(), managed);
        assert!(take_notices().is_empty());
    }

    #[test]
    fn a_core_update_that_rolls_back_shows_the_notice_and_is_not_retried_on_its_own() {
        if !in_own_home("a_core_update_that_rolls_back_shows_the_notice_and_is_not_retried_on_its_own") {
            return;
        }
        // Stand-ins for `h0x-core`: only `h0x-core update --json` and `--version` are run.
        let dir = crate::mods::app_dir().join("cores");
        std::fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        let stub = |name: &str, sh: &[&str], _cmd: &[&str]| {
            let path = dir.join(name);
            fake_exe(&path, &sh.join("\n"));
            path
        };
        #[cfg(windows)]
        let stub = |name: &str, _sh: &[&str], cmd: &[&str]| {
            let path = dir.join(format!("{name}.cmd"));
            std::fs::write(&path, format!("@echo off\r\n{}\r\n", cmd.join("\r\n"))).unwrap();
            path
        };
        let run_update = |bin: PathBuf| {
            crate::core_bin::use_core(bin);
            update_core();
            let deadline = std::time::Instant::now() + Duration::from_secs(20);
            while core().updating {
                assert!(std::time::Instant::now() < deadline, "the core update never finished");
                std::thread::sleep(Duration::from_millis(50));
            }
            take_notices().into_iter().map(|n| (n.level, n.text)).collect::<Vec<_>>()
        };
        set_core(Some("0.1.0".into()), None);
        CORE.lock().unwrap().ready = Some("0.2.0".into());
        // Warning lines first, then the reply: the new core failed and the old one is back.
        let rolled_back = stub(
            "rolled-back",
            &[
                r#"echo "warning: an old setting was ignored" >&2"#,
                r#"echo 'WARN h0x_core: slow disk' >&2"#,
                r#"echo '{"rolled_back":true,"error":"smoke test failed"}' >&2"#,
                "exit 1",
            ],
            &[">&2 echo warning: an old setting was ignored", r#">&2 echo {"rolled_back":true,"error":"smoke test failed"}"#, "exit /b 1"],
        );
        let notices = run_update(rolled_back);
        assert_eq!(notices, [("error", "Core update to 0.2.0 failed, Hyper-0x ADE went back to 0.1.0. A report was sent.".to_owned())]);
        let c = core();
        assert_eq!((c.version.as_deref(), c.ready.as_deref(), c.error.as_deref()), (Some("0.1.0"), Some("0.2.0"), Some("smoke test failed")));
        assert!(!core_waiting(&c), "a failed core update is tried again only by hand");
        // A plain failure, nothing rolled back: no rollback notice.
        let failed = stub("failed", &["echo 'no space left on device' >&2", "exit 1"], &[">&2 echo no space left on device", "exit /b 1"]);
        assert!(run_update(failed).is_empty());
        assert_eq!(core().error.as_deref(), Some("no space left on device"));
        // Tried again by hand, and it works.
        let works = stub(
            "works",
            &[r#"case "$1" in --version) echo "h0x-core 0.2.0";; *) echo '{"now":"h0x-core 0.2.0"}';; esac"#],
            &[r#"if "%~1"=="--version" goto version"#, r#"echo {"now":"h0x-core 0.2.0"}"#, "exit /b 0", ":version", "echo h0x-core 0.2.0"],
        );
        assert_eq!(run_update(works), [("success", "Core updated to 0.2.0".to_owned())]);
        let c = core();
        assert_eq!((c.version.as_deref(), c.ready, c.error, c.updating), (Some("0.2.0"), None, None, false));
    }

    #[cfg(windows)]
    #[test]
    fn watch_ps_puts_previous_back_when_the_new_version_exits_before_it_starts_ok() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-watch-ps-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        // A space and an apostrophe in the install path stay one literal.
        let base = parent.join("it's my apps");
        let root = base.join("h0x-ade");
        let previous = base.join("h0x-ade.previous");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&previous).unwrap();
        // The new version exits at once; the old one leaves a file beside itself. Both note the helper's mark.
        let mark = "@>\"%~dp0mark\" echo [%H0X_ADE_RELAUNCHED%]\r\n";
        std::fs::write(root.join("h0x-ade.cmd"), format!("{mark}@exit /b 3\r\n")).unwrap();
        std::fs::write(previous.join("h0x-ade.cmd"), format!("{mark}@echo ran> \"%~dp0old-ran\"\r\n")).unwrap();
        // A failure kept from before is not overwritten.
        std::fs::create_dir_all(failed_path(&root, 1)).unwrap();
        let w = Watch {
            root: root.clone(),
            previous: previous.clone(),
            exe: root.join("h0x-ade.cmd"),
            marker: base.join("started-0.2.0"),
            quit: base.join("quit-0.2.0"),
            pending: base.join("pending-rollback.json"),
            new: "0.2.0".into(),
            old: "0.1.9".into(),
        };
        // No process has this id (Windows ids are multiples of 4): the app has already quit.
        let script = watch_script(999_999_999, &w);
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32").join("WindowsPowerShell").join("v1.0").join("powershell.exe");
        let began = std::time::Instant::now();
        let status = Command::new(powershell)
            .current_dir(&parent)
            .env(RELAUNCHED, "1")
            .args(["-NoProfile", "-NonInteractive", "-Command", script.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        let ran = root.join("old-ran");
        while !ran.exists() && began.elapsed() < Duration::from_secs(25) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(ran.exists(), "the old version was started from the install path within 25 s, not after the 60 s wait");
        assert!(!previous.exists());
        assert!(failed_path(&root, 2).join("h0x-ade.cmd").exists(), "the new version is kept at the next free .failed-<n>");
        for (which, dir) in [("new", failed_path(&root, 2)), ("old", root.clone())] {
            assert_eq!(std::fs::read_to_string(dir.join("mark")).unwrap().trim(), "[1]", "the {which} version is told that the helper started it");
        }
        assert!(std::fs::read_dir(failed_path(&root, 1)).unwrap().next().is_none(), "the earlier failure is untouched");
        let note = take_pending(&w.pending).expect("the helper leaves a note");
        assert_eq!((note.from.as_str(), note.to.as_str(), note.reason.as_str()), ("0.2.0", "0.1.9", "the new version exited before it started OK"));
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// RT-APP-OWN edge cases: the runtime beside the app, which the app updates itself.
    mod runtime_own_edges {
        use super::*;

        const NEW: &str = "0.9.17";

        /// Like `in_own_home`, for a test in this module.
        fn own_home(name: &str) -> bool {
            const CHILD: &str = "H0X_TEST_UPDATE_OWN_HOME";
            if std::env::var_os(CHILD).is_some() {
                return true;
            }
            let home = std::env::temp_dir().join(format!("h0x-ade-rt-own-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(&home).unwrap();
            std::fs::write(home.join("settings.json"), r#"{"share_analytics": false}"#).unwrap();
            let test = format!("update::tests::runtime_own_edges::{name}");
            let mut child = Command::new(std::env::current_exe().unwrap());
            child.args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"]).env(CHILD, "1").env("H0X_ADE_HOME", &home);
            for key in ["H0X_ADE_RELEASES_URL", "H0X_CORE_RELEASES_URL", "H0X_RUNTIME_RELEASES_URL", "H0X_ADE_UPDATE_EXPECTED"] {
                child.env_remove(key);
            }
            let out = child.output().unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            false
        }

        fn read(path: &Path) -> Option<String> {
            std::fs::read_to_string(path).ok()
        }

        fn rename(a: &Path, b: &Path) -> std::io::Result<()> {
            std::fs::rename(a, b)
        }

        /// A loopback release site serving `body` at `/dl/<name>`, unsigned (the stub's rule).
        fn serve(name: &str, body: &[u8]) -> (String, std::sync::Arc<Mutex<Vec<String>>>) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let routes = Routes::default();
            routes.lock().unwrap().insert(format!("/dl/{name}"), Some(body.to_vec()));
            let asked = release_server(listener, routes);
            (format!("{base}/dl/{name}"), asked)
        }

        // AC: a sibling is exactly <app root parent or core dir parent>/runtime/h0x(.exe).
        #[test]
        fn a_sibling_is_only_runtime_h0x_beside_an_install_parent() {
            let base = PathBuf::from(if cfg!(windows) { r"C:\Apps\Hyper Ox" } else { "/opt/Hyper Ox" });
            let (app, core) = (base.join("h0x-ade"), base.join("core"));
            let bin = base.join("runtime").join(runtime::program());
            assert!(runtime::sibling(&bin, &[app.as_path()]));
            assert!(runtime::sibling(&bin, &[core.as_path()]), "beside the core's folder counts too");
            let trailing = PathBuf::from(format!("{}/", app.display()));
            assert!(runtime::sibling(&bin, &[trailing.as_path()]), "a trailing slash on the install is the same folder");
            assert!(!runtime::sibling(&runtime::previous(&bin), &[app.as_path()]), "the kept previous is not the runtime");
            assert!(!runtime::sibling(&base.join("runtime").join("h0x.download").join(runtime::program()), &[app.as_path()]), "nor the download");
            assert!(!runtime::sibling(&base.join("runtime").join("h0x-core"), &[app.as_path()]));
            assert!(!runtime::sibling(&base.join("runtime"), &[app.as_path()]), "the folder itself");
            assert!(!runtime::sibling(&app.join("runtime").join(runtime::program()), &[app.as_path()]), "inside the install, not beside it");
            assert!(!runtime::sibling(&bin, &[Path::new("/")]), "a root install has no parent");
            assert!(!runtime::sibling(Path::new(""), &[app.as_path()]));
            assert!(!runtime::sibling(Path::new(""), &[Path::new("")]));
            assert_eq!(runtime::sibling(&base.join("Runtime").join(runtime::program()), &[app.as_path()]), cfg!(windows), "case counts only off Windows");
            if cfg!(windows) {
                assert!(!runtime::sibling(&base.join("runtime").join("h0x"), &[app.as_path()]), "Windows needs h0x.exe");
            }
            // Spaces and non-ASCII names.
            let intl = base.join("Jürgen Ölçer アプリ");
            let intl_app = intl.join("h0x-ade");
            assert!(runtime::sibling(&intl.join("runtime").join(runtime::program()), &[intl_app.as_path()]));
            assert_eq!(runtime::sibling(&base.join("JÜRGEN ÖLÇER アプリ").join("runtime").join(runtime::program()), &[intl_app.as_path()]), cfg!(windows));
        }

        #[cfg(windows)]
        #[test]
        fn a_windows_sibling_ignores_verbatim_prefixes_on_either_side_and_mixed_slashes() {
            let app = Path::new(r"\\?\C:\Apps\Hyper Ox\h0x-ade");
            assert!(runtime::sibling(Path::new("c:/apps/hyper ox/runtime/H0X.exe"), &[app]));
            assert!(runtime::sibling(Path::new(r"C:\Apps/Hyper Ox\runtime/h0x.exe"), &[Path::new(r"C:/Apps\Hyper Ox/h0x-ade")]));
            assert!(!runtime::sibling(Path::new(r"D:\Apps\Hyper Ox\runtime\h0x.exe"), &[app]), "another drive");
        }

        // AC: "\\?\-insensitive" -- `inside_install` already treats `\\?\UNC\srv\share` as `\\srv\share`.
        #[cfg(windows)]
        #[test]
        fn a_verbatim_unc_runtime_is_the_same_sibling_as_its_plain_unc_spelling() {
            let app = Path::new(r"\\srv\share\Hyper Ox\h0x-ade");
            assert!(runtime::sibling(Path::new(r"\\?\UNC\srv\share\Hyper Ox\runtime\h0x.exe"), &[app]));
            assert!(runtime::sibling(Path::new(r"\\srv\share\Hyper Ox\runtime\h0x.exe"), &[Path::new(r"\\?\UNC\srv\share\Hyper Ox\h0x-ade")]));
        }

        /// A PATH entry that links (symlink / junction) to the sibling folder: the sibling spelling
        /// comes first, so it is the one checked and updated; the linked spelling is not a sibling.
        #[test]
        fn a_path_entry_linked_to_the_sibling_folder_does_not_take_its_place() {
            let dir = runtime_dir("own link");
            let real = dir.join("Hyper Ox");
            let runtime_folder = real.join("runtime");
            std::fs::create_dir_all(&runtime_folder).unwrap();
            std::fs::write(runtime_folder.join(runtime::program()), "h0x").unwrap();
            let link = dir.join("on path");
            #[cfg(unix)]
            let linked = std::os::unix::fs::symlink(&runtime_folder, &link).is_ok();
            #[cfg(windows)]
            let linked = Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&runtime_folder).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
            if !linked {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            let app = real.join("h0x-ade");
            let path = std::env::join_paths([&link]).unwrap();
            let found = runtime::candidates(&path, &[app.as_path()]);
            assert_eq!(found.first(), Some(&runtime_folder.join(runtime::program())), "{found:?}");
            assert!(runtime::sibling(&found[0], &[app.as_path()]));
            assert!(!runtime::sibling(&link.join(runtime::program()), &[app.as_path()]), "the linked spelling is not compared through the link");
            let _ = std::fs::remove_dir_all(&dir);
        }

        // AC: any other location -> `h0x update --yes --json`; its unmanaged refusal is no failure.
        #[test]
        fn only_the_runtime_refusal_is_quiet_and_every_other_reply_keeps_its_meaning() {
            let reply = |text: &str| ended(runtime::parse(text.as_bytes()));
            assert_eq!(reply(r#"{"updated":false,"rolled_back":true,"error":"h0x in /x is not managed by the h0x installer"}"#), Ended::Current);
            assert_eq!(reply(r#"{"updated":false,"error":{"message":"h0x in /x is not managed by the h0x installer"}}"#), Ended::Current);
            assert_eq!(reply(r#"{"updated":false,"error":"h0x Is Not Managed By The H0X Installer"}"#), Ended::Failed("h0x Is Not Managed By The H0X Installer".into()));
            assert_eq!(reply(r#"{"updated":true}"#), Ended::Updated(None));
            assert_eq!(reply(r#"{"updated":true,"error":"half done"}"#), Ended::Failed("half done".into()));
            assert_eq!(reply(r#"{"updated":false,"rolled_back":true}"#), Ended::RolledBack("rolled back".into()));
            assert_eq!(reply(""), Ended::Failed("h0x update printed nothing".into()));
            assert_eq!(reply("  \n"), Ended::Failed("h0x update printed nothing".into()));
            assert_eq!(reply("Segmentation fault"), Ended::Failed("h0x update: unreadable reply".into()));
            assert_eq!(reply("[1,2]"), Ended::Failed("h0x update: unreadable reply".into()));
            assert!(!runtime::unmanaged(""));
        }

        // Edges: leading `v`, `h0x 0.9.17`, prerelease vs release, equal, garbage, nothing.
        #[test]
        fn runtime_versions_read_only_h0x_x_y_z_and_compare_like_semver() {
            assert_eq!(runtime::version_in("h0x 0.9.17").as_deref(), Some("0.9.17"));
            assert_eq!(runtime::version_in("h0x 0.9.17\r\n").as_deref(), Some("0.9.17"));
            assert_eq!(runtime::version_in("  h0x 0.9.17 (abc123 2026-12-01)").as_deref(), Some("0.9.17"));
            assert_eq!(runtime::version_in("h0x 0.9.18-rc.1").as_deref(), Some("0.9.18-rc.1"));
            for garbage in ["", "\n", "garbage", "h0x", "h0x ", "0.9.17", "h0x v0.9.17", "h0x 0.9", "h0x 0.9.17.1", "h0x 0.9.x", "h0x-core 0.9.17", "H0X 0.9.17", "h0x .9.17"] {
                assert_eq!(runtime::version_in(garbage), None, "{garbage:?}");
            }
            assert!(newer("0.9.18-rc.1", "0.9.17"), "a prerelease of the next version is newer");
            assert!(!newer("0.9.17", "0.9.18-rc.1"));
            assert!(!newer("0.9.17-rc.1", "0.9.17"), "a prerelease is older than its release");
            assert!(!newer(NEW, NEW), "equal versions: nothing to do");
            assert!(newer("v0.9.18", "0.9.17") && !newer("v0.9.17", "0.9.17") && !newer("0.9.17", "v0.9.17"), "a leading v is ignored");
            assert!(newer("0.10.0", "0.9.17"), "numbers, not text");
        }

        // A runtime binary that prints nothing, garbage, or fails is not a version.
        #[cfg(unix)]
        #[test]
        fn a_runtime_that_prints_nothing_garbage_or_fails_has_no_version() {
            let dir = runtime_dir("own says");
            let cases = [
                ("echo 'h0x 0.9.17'", Some("0.9.17")),
                ("exit 0", None),
                ("echo garbage", None),
                ("echo 'h0x 0.9.17' >&2", None),
                ("echo 'h0x 0.9.17'; exit 1", None),
                ("echo 'h0x v0.9.17'", None),
            ];
            for (i, (body, says)) in cases.into_iter().enumerate() {
                let bin = dir.join(format!("h0x-{i}"));
                fake_exe(&bin, body);
                assert_eq!(runtime::version(&bin).as_deref(), says, "{body}");
            }
            assert_eq!(runtime::version(&dir.join("missing")), None);
            std::fs::remove_dir_all(dir).unwrap();
        }

        fn manifest(json: &str) -> Result<runtime::Asset, String> {
            runtime::asset(json, "windows-x86_64")
        }

        // Edges: target key missing, extra targets, sha256 uppercase/short/missing, bad shapes.
        #[test]
        fn the_runtime_manifest_needs_a_version_url_and_checksum_for_the_target() {
            let full = r#"{"version":"0.9.17","assets":{"linux-x86_64":"https://github.com/a","windows-x86_64":"https://github.com/w.zip","future-os":"x"},"sha256":{"linux-x86_64":"11","windows-x86_64":"ABCDEF","future-os":"x"},"extra":1}"#;
            let asset = manifest(full).unwrap();
            assert_eq!((asset.version.as_str(), asset.url.as_str(), asset.sha.as_str()), ("0.9.17", "https://github.com/w.zip", "ABCDEF"));
            for broken in [
                r#"{"version":"0.9.17","assets":{"windows-x86_64":"https://github.com/w.zip"},"sha256":{}}"#,
                r#"{"version":"0.9.17","assets":{},"sha256":{"windows-x86_64":"ab"}}"#,
                r#"{"version":"0.9.17","assets":{"windows-x86_64":"https://github.com/w.zip"}}"#,
                r#"{"assets":{"windows-x86_64":"https://github.com/w.zip"},"sha256":{"windows-x86_64":"ab"}}"#,
                r#"{"version":917,"assets":{"windows-x86_64":"https://github.com/w.zip"},"sha256":{"windows-x86_64":"ab"}}"#,
                r#"{"version":"0.9.17","assets":{"windows-x86_64":null},"sha256":{"windows-x86_64":"ab"}}"#,
                r#"{"version":"0.9.17","assets":["https://github.com/w.zip"],"sha256":["ab"]}"#,
                r#"{"version":"0.9.17","assets":{"WINDOWS-X86_64":"https://github.com/w.zip"},"sha256":{"WINDOWS-X86_64":"ab"}}"#,
                "[]",
                "null",
                "not json",
                "",
            ] {
                assert!(manifest(broken).is_err(), "{broken}");
            }
        }

        // Edge: a url that is not https or not on GitHub is refused by download(), before curl runs.
        #[test]
        fn a_runtime_asset_off_https_github_is_refused_and_nothing_is_written() {
            let work = runtime_dir("own untrusted");
            for url in [
                "http://github.com/o/r/releases/download/v0.9.17/h0x",
                "https://evil.example/h0x",
                "https://github.com.evil.example/h0x",
                "https://github.com@evil.example/h0x",
                "https://github.com:8443/h0x",
                "file:///etc/passwd",
                "ftp://github.com/h0x",
                "http://127.0.0.1:0/h0x",
                "",
            ] {
                let asset = runtime::Asset { version: NEW.into(), url: url.into(), sha: sha256(b"") };
                let err = unpack_runtime(&asset, &work).unwrap_err();
                assert!(err.ends_with("not an https GitHub URL"), "{url}: {err}");
            }
            assert!(std::fs::read_dir(&work).unwrap().next().is_none(), "nothing was written");
            std::fs::remove_dir_all(work).unwrap();
        }

        // AC: manifest sha256 per target. Edges: short, empty, padded, another file's.
        #[test]
        fn a_short_empty_padded_or_foreign_checksum_is_a_damaged_download() {
            let (url, _) = serve(NAME, PAYLOAD);
            let work = runtime_dir("own sha");
            let good = sha256(PAYLOAD);
            for sha in [good[..32].to_owned(), String::new(), format!(" {good}"), format!("{good}\n"), sha256(b"other"), format!("{good}00")] {
                let asset = runtime::Asset { version: NEW.into(), url: url.clone(), sha: sha.clone() };
                assert_eq!(unpack_runtime(&asset, &work).unwrap_err(), "the download is damaged (checksum mismatch)", "{sha:?}");
                assert!(!work.join(runtime::program()).exists(), "{sha:?}");
            }
            std::fs::remove_dir_all(work).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn an_uppercase_checksum_matches_and_the_runtime_is_written_executable() {
            use std::os::unix::fs::PermissionsExt;
            let (url, _) = serve(NAME, PAYLOAD);
            let work = runtime_dir("own sha upper");
            let asset = runtime::Asset { version: NEW.into(), url, sha: sha256(PAYLOAD).to_ascii_uppercase() };
            let exe = unpack_runtime(&asset, &work).unwrap();
            assert_eq!(exe, work.join("h0x"));
            assert_eq!(std::fs::read(&exe).unwrap(), PAYLOAD);
            assert_ne!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o111, 0);
            std::fs::remove_dir_all(work).unwrap();
        }

        /// A zip archive with `entries` stored uncompressed.
        #[cfg(windows)]
        fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
            fn crc32(data: &[u8]) -> u32 {
                let mut c = !0u32;
                for &b in data {
                    c ^= u32::from(b);
                    for _ in 0..8 {
                        c = if c & 1 == 1 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
                    }
                }
                !c
            }
            fn put(out: &mut Vec<u8>, parts: &[&[u8]]) {
                for part in parts {
                    out.extend_from_slice(part);
                }
            }
            let (mut out, mut central) = (Vec::new(), Vec::new());
            for &(name, data) in entries {
                let (offset, crc, size, len) = ((out.len() as u32).to_le_bytes(), crc32(data).to_le_bytes(), (data.len() as u32).to_le_bytes(), (name.len() as u16).to_le_bytes());
                let (zero16, zero32, v20, date) = (0u16.to_le_bytes(), 0u32.to_le_bytes(), 20u16.to_le_bytes(), 0x21u16.to_le_bytes());
                // Local header: version 2.0, no flags, stored, 1980-01-01.
                put(&mut out, &[&0x0403_4b50u32.to_le_bytes(), &v20, &zero16, &zero16, &zero16, &date, &crc, &size, &size, &len, &zero16, name.as_bytes(), data]);
                put(&mut central, &[&0x0201_4b50u32.to_le_bytes(), &v20, &v20, &zero16, &zero16, &zero16, &date, &crc, &size, &size, &len, &zero16, &zero16, &zero16, &zero16, &zero32, &offset, name.as_bytes()]);
            }
            let (at, size, count) = ((out.len() as u32).to_le_bytes(), (central.len() as u32).to_le_bytes(), (entries.len() as u16).to_le_bytes());
            out.extend_from_slice(&central);
            put(&mut out, &[&0x0605_4b50u32.to_le_bytes(), &0u16.to_le_bytes(), &0u16.to_le_bytes(), &count, &count, &size, &at, &0u16.to_le_bytes()]);
            out
        }

        // Edges: zip without h0x.exe, zip-slip `..` entries, a file that is not a zip, a good zip;
        // the sealed copy in the app home is always removed.
        #[cfg(windows)]
        #[test]
        fn windows_runtime_zips_unpack_only_inside_the_work_folder() {
            if !own_home("windows_runtime_zips_unpack_only_inside_the_work_folder") {
                return;
            }
            let dir = runtime_dir("own zip");
            let work = dir.join("runtime").join("h0x.download");
            let unpack = |body: &[u8]| {
                let _ = std::fs::remove_dir_all(&work);
                std::fs::create_dir_all(&work).unwrap();
                let (url, _) = serve("h0x-windows-x86_64.zip", body);
                unpack_runtime(&runtime::Asset { version: NEW.into(), url, sha: sha256(body) }, &work)
            };
            let new: &[u8] = b"MZ new";
            let dll: &[u8] = b"dll";
            let exe = unpack(zip(&[("h0x.exe", new), ("conpty/conpty.dll", dll)]).as_slice()).unwrap();
            assert_eq!(exe, work.join("h0x.exe"));
            assert_eq!(std::fs::read(&exe).unwrap(), new);
            assert_eq!(unpack(zip(&[("conpty/conpty.dll", dll)]).as_slice()).unwrap_err(), "the download holds no h0x");
            assert!(unpack(PAYLOAD).is_err(), "not a zip");
            assert!(!work.join("h0x.exe").exists(), "not a zip leaves no runtime");
            let x: &[u8] = b"x";
            let slip = zip(&[("h0x.exe", new), ("../escape-fwd.txt", x), ("..\\escape-back.txt", x), ("conpty/../../escape-mid.txt", x), ("../../escape-up2.txt", x)]);
            let slipped = unpack(slip.as_slice());
            for outside in [dir.join("runtime"), dir.clone()] {
                for name in ["escape-fwd.txt", "escape-back.txt", "escape-mid.txt", "escape-up2.txt"] {
                    assert!(!outside.join(name).exists(), "zip-slip wrote {} ({slipped:?})", outside.join(name).display());
                }
            }
            let home = crate::mods::app_dir();
            let sealed: Vec<_> = std::fs::read_dir(&home).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("sealed-")).collect();
            assert!(sealed.is_empty(), "sealed copies left in {}", home.display());
            let _ = std::fs::remove_dir_all(dir);
        }

        // Edge: letters outside the ANSI code page in the work folder, and in the app home the sealed copy is in.
        #[cfg(windows)]
        #[test]
        fn an_app_update_unpacks_under_letters_outside_the_ansi_code_page() {
            let dir = runtime_dir("own odd app");
            let work = dir.join("\u{10d}\u{65e5} user");
            std::fs::create_dir_all(&work).unwrap();
            let good = packed(&dir.join("source"), b"new app");
            let unpack = |body: &[u8]| unpack(&serve("app.tar.gz", body).0, &sha256(body), &work);
            for broken in [b"no archive".as_slice(), &good[..good.len() / 2]] {
                let err = unpack(broken).unwrap_err();
                assert!(err.starts_with(&format!("{:?}: ", system("tar"))), "{err}");
            }
            assert_eq!(unpack(&good), Ok(work.join(PACKED)));
            assert_eq!(std::fs::read(work.join(PACKED).join("data")).unwrap(), b"new app");
            let _ = std::fs::remove_dir_all(dir);
        }

        #[cfg(windows)]
        #[test]
        fn a_runtime_zip_unpacks_under_letters_outside_the_ansi_code_page() {
            if !own_home("a_runtime_zip_unpacks_under_letters_outside_the_ansi_code_page") {
                return;
            }
            let dir = runtime_dir("own odd zip");
            let (home, work) = (dir.join("\u{10d}\u{65e5} home"), dir.join("\u{10d}\u{65e5} user").join("h0x.download"));
            std::fs::create_dir_all(&work).unwrap();
            // SAFETY: this process runs only this test.
            unsafe { std::env::set_var("H0X_ADE_HOME", &home) };
            let unpack = |body: &[u8]| {
                let result = unpack_runtime(&runtime::Asset { version: NEW.into(), url: serve("h0x-windows-x86_64.zip", body).0, sha: sha256(body) }, &work);
                let sealed = std::fs::read_dir(&home).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("sealed-")).count();
                assert_eq!(sealed, 0, "a sealed copy stays: {result:?}");
                result
            };
            let (new, dll): (&[u8], &[u8]) = (b"MZ new", b"dll");
            let err = unpack(PAYLOAD).unwrap_err();
            assert!(err.starts_with(&format!("{:?}: ", system("tar"))), "not a zip: {err}");
            assert_eq!(unpack(&zip(&[("conpty/conpty.dll", dll)])).unwrap_err(), "the download holds no h0x");
            let slipped = unpack(&zip(&[("h0x.exe", new), ("../escaped.txt", dll), ("conpty/../../escaped.txt", dll)]));
            assert!(!work.parent().unwrap().join("escaped.txt").exists(), "{slipped:?}");
            let exe = unpack(&zip(&[("h0x.exe", new), ("conpty/conpty.dll", dll)])).unwrap();
            assert_eq!((exe.as_path(), std::fs::read(&exe).unwrap().as_slice()), (work.join("h0x.exe").as_path(), new));
            assert_eq!(std::fs::read(work.join("conpty").join("conpty.dll")).unwrap(), dll);
            let _ = std::fs::remove_dir_all(dir);
        }

        // Edge: h0x.previous(.exe) exists and is read-only, or is a folder left behind.
        #[test]
        fn a_read_only_or_folder_previous_is_replaced_by_the_old_runtime() {
            let dir = runtime_dir("own previous");
            let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
            let seen = |p: &Path| read(p).filter(|t| t == "new").map(|_| NEW.to_owned());
            let previous = runtime::previous(&bin);
            for folder in [false, true] {
                let _ = std::fs::remove_file(&previous);
                std::fs::write(&bin, "old").unwrap();
                std::fs::write(&staged, "new").unwrap();
                let stale = if folder { previous.join("stale.txt") } else { previous.clone() };
                std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
                std::fs::write(&stale, "stale").unwrap();
                let mut perms = std::fs::metadata(&stale).unwrap().permissions();
                perms.set_readonly(true);
                std::fs::set_permissions(&stale, perms).unwrap();
                assert_eq!(swap_runtime(&bin, &staged, NEW, seen, rename), Ended::Updated(Some(NEW.into())), "folder: {folder}");
                assert_eq!(read(&bin).as_deref(), Some("new"));
                assert_eq!(read(&previous).as_deref(), Some("old"), "folder: {folder}");
            }
            std::fs::remove_dir_all(dir).unwrap();
        }

        // AC: run --version, roll back on wrong version. Edges: prerelease, garbage, nothing.
        #[test]
        fn only_the_exact_release_version_is_kept() {
            let dir = runtime_dir("own version");
            let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
            let cases = [("0.9.18-rc.1", Some("0.9.18-rc.1"), true), (NEW, Some("0.9.18-rc.1"), false), (NEW, Some("garbage"), false), (NEW, Some(""), false), (NEW, None, false), (NEW, Some("0.9.16"), false)];
            for (wanted, says, kept) in cases {
                std::fs::write(&bin, "old").unwrap();
                std::fs::write(&staged, "new").unwrap();
                let ended = swap_runtime(&bin, &staged, wanted, |_| says.map(str::to_owned), rename);
                if kept {
                    assert_eq!(ended, Ended::Updated(Some(wanted.to_owned())));
                    assert_eq!(read(&bin).as_deref(), Some("new"));
                } else {
                    assert_eq!(ended, Ended::RolledBack(format!("the new runtime doesn't run as {wanted}")), "{says:?}");
                    assert_eq!(read(&bin).as_deref(), Some("old"), "{says:?}");
                    assert!(!runtime::previous(&bin).exists());
                }
                let _ = std::fs::remove_file(runtime::previous(&bin));
            }
            std::fs::remove_dir_all(dir).unwrap();
        }

        // AC: roll back on failure -- when the old one cannot come back it is a failure, and the
        // old runtime is still kept as previous, not lost.
        #[test]
        fn a_rollback_that_cannot_put_the_old_runtime_back_fails_and_keeps_it_as_previous() {
            let dir = runtime_dir("own stuck");
            let (bin, staged) = (dir.join(runtime::program()), dir.join("staged"));
            std::fs::write(&bin, "old").unwrap();
            std::fs::write(&staged, "new").unwrap();
            let previous = runtime::previous(&bin);
            let stuck = |a: &Path, b: &Path| if a == previous.as_path() { Err(std::io::ErrorKind::PermissionDenied.into()) } else { std::fs::rename(a, b) };
            let ended = swap_runtime(&bin, &staged, NEW, |_| None, stuck);
            assert!(matches!(ended, Ended::Failed(ref e) if e.starts_with("the new runtime doesn't run as 0.9.17, and the previous one is not back")), "{ended:?}");
            assert_eq!(read(&previous).as_deref(), Some("old"));
            std::fs::remove_dir_all(dir).unwrap();
        }

        // Edge: the sibling folder is read-only: nothing changes and nothing is reported as updated.
        #[cfg(unix)]
        #[test]
        fn a_read_only_runtime_folder_changes_nothing() {
            use std::os::unix::fs::PermissionsExt;
            let dir = runtime_dir("own ro dir");
            let folder = dir.join("runtime");
            let (bin, staged) = (folder.join("h0x"), folder.join("h0x.download").join("h0x"));
            std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
            std::fs::write(&bin, "old").unwrap();
            std::fs::write(&staged, "new").unwrap();
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
            let root = std::fs::write(folder.join("probe"), "").is_ok();
            let ended = (!root).then(|| swap_runtime(&bin, &staged, NEW, |_| panic!("not run"), rename));
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
            if let Some(ended) = ended {
                assert!(matches!(ended, Ended::Busy | Ended::Failed(_)), "{ended:?}");
                assert_eq!(read(&bin).as_deref(), Some("old"));
                assert_eq!(read(&staged).as_deref(), Some("new"));
                assert!(!runtime::previous(&bin).exists());
            }
            std::fs::remove_dir_all(dir).unwrap();
        }

        /// A runtime site at `H0X_RUNTIME_RELEASES_URL` whose latest.json offers `NEW` (with an
        /// uppercase checksum and an extra target) as an executable that says `h0x <says>`.
        #[cfg(unix)]
        fn runtime_site(says: &str) -> std::sync::Arc<Mutex<Vec<String>>> {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let payload = format!("#!/bin/sh\ncase \"$1\" in --version) echo \"h0x {says}\";; esac\n").into_bytes();
            let (target, sha) = (target(), sha256(&payload).to_ascii_uppercase());
            let manifest = format!(r#"{{"version":"{NEW}","assets":{{"{target}":"{base}/rt/dl/h0x-new","future-os":"https://github.com/x"}},"sha256":{{"{target}":"{sha}","future-os":"00"}}}}"#);
            let routes = Routes::default();
            routes.lock().unwrap().insert("/rt/latest/download/latest.json".into(), Some(manifest.into_bytes()));
            routes.lock().unwrap().insert("/rt/dl/h0x-new".into(), Some(payload));
            let asked = release_server(listener, routes);
            // A child process (own home), set before any update thread runs.
            unsafe { std::env::set_var("H0X_RUNTIME_RELEASES_URL", format!("{base}/rt")) };
            asked
        }

        /// `<dir>/runtime/h0x` (or `<dir>/elsewhere/h0x`) at 0.9.16, the core at `<dir>/core`;
        /// `h0x update` prints `reply` and leaves `h0x.asked`.
        #[cfg(unix)]
        fn installed_runtime(name: &str, beside: bool, reply: &str) -> (PathBuf, PathBuf) {
            let dir = runtime_dir(name);
            crate::core_bin::use_core(dir.join("core").join("h0x-core"));
            let bin = dir.join(if beside { "runtime" } else { "elsewhere" }).join("h0x");
            fake_exe(&bin, &format!("case \"$1\" in --version) echo \"h0x 0.9.16\";; update) touch \"$0.asked\"; echo '{reply}';; esac"));
            assert_eq!(runtime::beside_app(&bin), beside);
            (dir, bin)
        }

        /// Waits for the background update to end.
        #[cfg(unix)]
        fn settle() {
            let began = std::time::Instant::now();
            while RUNTIME.lock().unwrap().updating {
                assert!(began.elapsed() < Duration::from_secs(120), "the runtime update never ended");
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        #[cfg(unix)]
        fn texts() -> Vec<(&'static str, String)> {
            take_notices().into_iter().map(|n| (n.level, n.text)).collect()
        }

        #[cfg(unix)]
        #[test]
        fn a_failed_runtime_update_is_reported_unless_its_release_list_cannot_be_reached() {
            if !own_home("a_failed_runtime_update_is_reported_unless_its_release_list_cannot_be_reached") {
                return;
            }
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            // SAFETY: a child process of its own, set before any update thread runs.
            unsafe { std::env::set_var("H0X_RUNTIME_RELEASES_URL", format!("http://{}/rt", listener.local_addr().unwrap())) };
            let routes = Routes::default();
            let list = "/rt/latest/download/latest.json";
            let _asked = release_server(listener, routes.clone());
            let (dir, bin) = installed_runtime("own e2e unreached", false, r#"{"updated":false,"error":"failed to fetch update manifest"}"#);
            let (plain, sent) = ("Runtime update failed.", "Runtime update failed. A report was sent.");
            // The connection is cut; the list is not there (the server answered), twice in a day; a day later it is there.
            for (answer, fresh, reports, text) in [(Some(None), true, 0, plain), (None, true, 1, sent), (None, false, 1, plain), (Some(Some(b"{}".to_vec())), true, 1, sent)] {
                if fresh {
                    State::change(|state| state.reported.clear());
                }
                match answer.clone() {
                    Some(answer) => routes.lock().unwrap().insert(list.into(), answer),
                    None => routes.lock().unwrap().remove(list),
                };
                {
                    let mut r = RUNTIME.lock().unwrap();
                    (r.ready, r.bin) = (Some(NEW.to_owned()), Some(bin.clone()));
                }
                update_runtime();
                settle();
                assert!(bin.with_file_name("h0x.asked").exists(), "it was asked to update itself");
                assert_eq!(texts(), vec![("error", text.to_owned())], "{answer:?}");
                assert_eq!(State::load().reported.len(), reports, "{answer:?}");
            }
            let _ = std::fs::remove_dir_all(dir);
        }

        // A `.previous` that cannot be removed (a read-only folder) is a real failure, not "in
        // use": one notice, no retry of that version. A download folder left by a crashed run is cleared.
        #[cfg(unix)]
        #[test]
        fn a_read_only_previous_folder_fails_once_and_is_not_retried() {
            use std::os::unix::fs::PermissionsExt;
            if !own_home("a_read_only_previous_folder_fails_once_and_is_not_retried") {
                return;
            }
            let asked = runtime_site(NEW);
            let (dir, bin) = installed_runtime("own e2e previous", true, "{}");
            let previous = runtime::previous(&bin);
            std::fs::create_dir_all(&previous).unwrap();
            std::fs::write(previous.join("held"), "").unwrap();
            std::fs::set_permissions(&previous, std::fs::Permissions::from_mode(0o555)).unwrap();
            if std::fs::write(previous.join("probe"), "").is_ok() {
                return; // root ignores the mode
            }
            let work = bin.with_file_name("h0x.download");
            std::fs::create_dir_all(work.join("crashed")).unwrap();
            std::fs::write(work.join("crashed").join("h0x"), "half").unwrap();
            check_runtime_of(Some(bin.clone())).unwrap();
            assert_eq!(RUNTIME.lock().unwrap().ready.as_deref(), Some(NEW));
            update_runtime();
            settle();
            assert_eq!(texts(), vec![("error", "Runtime update failed. A report was sent.".to_owned())]);
            assert_eq!(RUNTIME.lock().unwrap().failed.as_deref(), Some(NEW));
            assert_eq!(runtime::version(&bin).as_deref(), Some("0.9.16"), "the old runtime stays");
            assert!(previous.is_dir() && !work.exists(), "nothing else changed, the download folder is gone");
            let downloads = || asked.lock().unwrap().iter().filter(|p| p.as_str() == "/rt/dl/h0x-new").count();
            let before = downloads();
            for round in 0..3 {
                check_runtime_of(Some(bin.clone())).unwrap();
                assert_eq!(RUNTIME.lock().unwrap().ready, None, "round {round}: the failed version is not offered again");
                update_runtime();
                settle();
                let said = texts();
                assert!(said.is_empty(), "round {round}: {said:?}");
            }
            assert_eq!(downloads(), before, "no retry loop");
            assert!(!bin.with_file_name("h0x.asked").exists(), "a sibling is never asked to update itself");
            std::fs::set_permissions(&previous, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::remove_dir_all(dir);
        }

        /// One failed sibling update for `NEW`: one notice, then no retry of that version.
        #[cfg(unix)]
        fn fails_once(name: &str, says: &str) {
            let asked = runtime_site(says);
            let (dir, bin) = installed_runtime(name, true, "{}");
            let work = bin.with_file_name("h0x.download");
            check_runtime_of(Some(bin.clone())).unwrap();
            update_runtime();
            settle();
            assert_eq!(texts(), vec![("error", "Runtime update failed. A report was sent.".to_owned())]);
            assert_eq!(RUNTIME.lock().unwrap().failed.as_deref(), Some(NEW));
            assert_eq!(runtime::version(&bin).as_deref(), Some("0.9.16"), "the old runtime stays");
            assert!(!runtime::previous(&bin).exists());
            assert!(!work.is_dir(), "no download folder is left");
            let downloads = || asked.lock().unwrap().iter().filter(|p| p.as_str() == "/rt/dl/h0x-new").count();
            let before = downloads();
            for round in 0..3 {
                check_runtime_of(Some(bin.clone())).unwrap();
                assert_eq!(RUNTIME.lock().unwrap().ready, None, "round {round}: the failed version is not offered again");
                update_runtime();
                settle();
                let said = texts();
                assert!(said.is_empty(), "round {round}: {said:?}");
            }
            assert_eq!(downloads(), before, "no retry loop");
            let _ = std::fs::remove_dir_all(dir);
        }

        // Edge: Failed once per version (a download that runs as the wrong version).
        #[cfg(unix)]
        #[test]
        fn a_sibling_download_of_the_wrong_version_fails_once_and_is_not_retried() {
            if own_home("a_sibling_download_of_the_wrong_version_fails_once_and_is_not_retried") {
                fails_once("own e2e wrong", "0.9.99");
            }
        }

        // Edge: `runtime/h0x.download` left behind as a file is removed and the update completes.
        #[cfg(unix)]
        #[test]
        fn a_download_path_left_as_a_file_is_removed_and_the_update_completes() {
            if !own_home("a_download_path_left_as_a_file_is_removed_and_the_update_completes") {
                return;
            }
            runtime_site(NEW);
            let (dir, bin) = installed_runtime("own e2e file", true, "{}");
            let work = bin.with_file_name("h0x.download");
            std::fs::write(&work, "left by a crash").unwrap();
            check_runtime_of(Some(bin.clone())).unwrap();
            update_runtime();
            settle();
            assert_eq!(texts(), vec![("success", format!("Runtime updated to {NEW}"))]);
            assert_eq!(runtime::version(&bin).as_deref(), Some(NEW));
            assert!(!work.exists(), "the leftover is gone");
            let _ = std::fs::remove_dir_all(dir);
        }

        // AC: another location -> `h0x update --yes --json`; its unmanaged refusal: no notice, no failure.
        #[cfg(unix)]
        #[test]
        fn a_runtime_elsewhere_is_asked_to_update_itself_and_its_refusal_is_quiet() {
            if !own_home("a_runtime_elsewhere_is_asked_to_update_itself_and_its_refusal_is_quiet") {
                return;
            }
            let asked = runtime_site(NEW);
            let refusal = r#"{"updated":false,"error":"h0x in /x is not managed by the h0x installer; update it with what installed it"}"#;
            let (dir, bin) = installed_runtime("own e2e elsewhere", false, refusal);
            check_runtime_of(Some(bin.clone())).unwrap();
            assert_eq!(RUNTIME.lock().unwrap().ready.as_deref(), Some(NEW));
            update_runtime();
            settle();
            assert!(PathBuf::from(format!("{}.asked", bin.display())).exists(), "h0x update ran");
            let said = texts();
            assert!(said.is_empty(), "{said:?}");
            assert_eq!(RUNTIME.lock().unwrap().failed, None);
            assert!(!asked.lock().unwrap().iter().any(|p| p == "/rt/dl/h0x-new"), "the app downloads nothing for it");
            assert_eq!(runtime::version(&bin).as_deref(), Some("0.9.16"));
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// This test program again, from a folder that looks installed (`root` is None in cargo's own).
    #[test]
    fn marking_a_quit_writes_only_this_versions_marker_and_keeps_launching() {
        const CHILD: &str = "H0X_TEST_MARK_QUIT";
        if std::env::var_os(CHILD).is_none() {
            let parent = std::env::temp_dir().join(format!("h0x-ade-mark-quit-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&parent);
            let home = parent.join("home");
            let bin = if cfg!(target_os = "macos") { parent.join("T.app/Contents/MacOS") } else { parent.join("installed") };
            std::fs::create_dir_all(&home).unwrap();
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("h0x-ade.svg"), "").unwrap();
            let own = std::env::current_exe().unwrap();
            let exe = bin.join(own.file_name().unwrap());
            if std::fs::hard_link(&own, &exe).is_err() {
                std::fs::copy(&own, &exe).unwrap();
            }
            let out = Command::new(&exe)
                .args(["--exact", "update::tests::marking_a_quit_writes_only_this_versions_marker_and_keeps_launching", "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&parent);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let version = env!("CARGO_PKG_VERSION");
        State::change(|state| state.launching = Some(version.into()));
        mark_quit();
        assert!(quit_marker(version).is_file());
        assert!(!started_marker(version).exists());
        assert_eq!(State::load().launching.as_deref(), Some(version), "the window that stays is still starting");
        std::fs::remove_file(quit_marker(version)).unwrap();
        clean_exit();
        assert!(quit_marker(version).is_file());
        assert_eq!(State::load().launching, None);
    }

    #[test]
    fn a_failed_core_update_stays_on_show_until_another_version_is_out_or_running() {
        use std::io::{Read, Write};
        if !in_own_home("a_failed_core_update_stays_on_show_until_another_version_is_out_or_running") {
            return;
        }
        let offered = std::sync::Arc::new(Mutex::new("0.1.20"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn({
            let offered = offered.clone();
            move || {
                for mut stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let (mut request, mut byte) = (Vec::new(), [0]);
                    while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                        request.push(byte[0]);
                    }
                    let body = format!(r#"{{"version":"{}","generation":1}}"#, offered.lock().unwrap());
                    let status = if request.starts_with(b"GET /latest/download/latest.json ") { "200 OK" } else { "404 Not Found" };
                    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                }
            }
        });
        // SAFETY: this child process runs only this test, and the server's thread reads no environment.
        unsafe { std::env::set_var("H0X_CORE_RELEASES_URL", &url) };
        crate::core_bin::use_core(PathBuf::from("/nonexistent/h0x-core"));
        let fail = || CORE.lock().unwrap().error = Some("no space left".into());
        let shown = || (core().ready.clone(), core().error.clone());
        let failed = Some("no space left".to_owned());

        set_core(Some("0.1.18".into()), None);
        check_core().unwrap();
        assert_eq!(shown(), (Some("0.1.20".into()), None));
        fail();
        check_core().unwrap();
        assert_eq!(shown(), (Some("0.1.20".into()), failed.clone()), "the same version failed");
        *offered.lock().unwrap() = "0.1.21";
        check_core().unwrap();
        assert_eq!(shown(), (Some("0.1.21".into()), None), "another version may work");
        fail();
        // A core that came nearer is still behind; one that reached it is done.
        set_core(Some("0.1.20".into()), None);
        assert_eq!(shown(), (Some("0.1.21".into()), failed));
        set_core(Some("0.1.21".into()), None);
        assert_eq!(shown(), (None, None));
        check_core().unwrap();
        assert_eq!(shown(), (None, None), "nothing newer");
        set_core(None, None);
        check_core().unwrap();
        assert_eq!(shown(), (None, None), "no core, no check");
    }

    /// The notice about old phone access: level, text, action.
    fn phone_notices() -> Vec<(&'static str, String, Option<serde_json::Value>)> {
        take_notices().into_iter().map(|n| (n.level, n.text, n.action)).collect()
    }

    /// One `phone::tell_old` against a core that answers `status` and lists `terminals`; gives the methods it was asked.
    fn tell_old(status: Result<serde_json::Value, serde_json::Value>, terminals: Result<serde_json::Value, serde_json::Value>) -> Vec<String> {
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let core = crate::core_link::answering(move |method, _| {
            seen.lock().unwrap().push(method.to_owned());
            Some(match method {
                "server.status" => status.clone(),
                "terminal.list" => terminals.clone(),
                _ => Ok(serde_json::json!({})),
            })
        });
        crate::phone::tell_old(core);
        let asked = asked.lock().unwrap();
        asked.clone()
    }

    /// The panel and the bot, both started by the core `by`.
    fn phone_bridges(by: &str) -> serde_json::Value {
        let bridge = |kind: &str, sub: &str| {
            serde_json::json!({"address": "t1", "name": format!("h0x-bridge-{kind}"), "state": "live", "argv": ["h0x-core", "bridge", sub],
                "labels": {"h0x-bridge": kind, "h0x-bridge-core": by}})
        };
        serde_json::json!({ "terminals": [bridge("web", "web"), bridge("telegram", "run")] })
    }

    /// Never told, the phone stays on old code; told at each app start, it is noise.
    #[test]
    fn old_phone_access_is_told_once_per_core_version_and_nothing_is_restarted() {
        if !in_own_home("old_phone_access_is_told_once_per_core_version_and_nothing_is_restarted") {
            return;
        }
        // No `old_told`: written by the app before this one.
        let file = crate::mods::app_dir().join("update-state.json");
        std::fs::write(&file, r#"{"current":"0.2.0","ok":2,"trying":"0.2.1","failures":3,"bad":"0.2.2","reported":{"ab":7}}"#).unwrap();
        let before = State::load();
        assert_eq!((before.old_told.as_deref(), before.ok, before.bad.as_deref()), (None, 2, Some("0.2.2")));

        let notice = (
            "info",
            "Phone access still runs the old version. Restart it.".to_owned(),
            Some(serde_json::json!({"name": "app.settings", "args": {"section": "remote"}})),
        );
        // Each look reads the state file again, as the next app start does.
        for (version, by, told) in [
            ("h0x-core 9.0.0", "9.0.0", 0),
            ("h0x-core 9.0.0", "8.0.0", 1),
            ("h0x-core 9.0.0", "8.0.0", 0),
            ("9.0.0", "8.0.0", 0),
            ("h0x-core 9.0.1", "9.0.1", 0),
            ("h0x-core 9.0.1", "8.0.0", 1),
            ("h0x-core 9.0.1", "8.0.0", 0),
        ] {
            let asked = tell_old(Ok(serde_json::json!({ "version": version })), Ok(phone_bridges(by)));
            assert_eq!(asked, ["server.status", "terminal.list"], "{version}: only looked at");
            assert_eq!(phone_notices(), vec![notice.clone(); told], "{version}, bridges of {by}");
        }
        assert_eq!(State::load(), State { old_told: Some("9.0.1".into()), ..before }, "the rest is as it was");

        notify("success", "Core updated to 9.0.1".into());
        assert_eq!(phone_notices(), [("success", "Core updated to 9.0.1".to_owned(), None)], "no click for the others");
    }

    /// Noting a check that could not look, or an old core's, would swallow the one notice of the new version.
    #[test]
    fn a_core_that_cannot_say_or_is_too_old_leaves_the_phone_notice_for_later() {
        if !in_own_home("a_core_that_cannot_say_or_is_too_old_leaves_the_phone_notice_for_later") {
            return;
        }
        let away = || Err(serde_json::json!({"kind": "unavailable", "message": "no answer"}));
        let status = |version: serde_json::Value| Ok(serde_json::json!({ "version": version }));
        let least = crate::core_link::core_min();
        for (what, status, terminals) in [
            ("no status", away(), Ok(phone_bridges("8.0.0"))),
            ("no version", Ok(serde_json::json!({})), Ok(phone_bridges("8.0.0"))),
            ("version null", status(serde_json::Value::Null), Ok(phone_bridges("8.0.0"))),
            ("version a number", status(9.into()), Ok(phone_bridges("8.0.0"))),
            ("version empty", status("".into()), Ok(phone_bridges("8.0.0"))),
            ("too old", status("h0x-core 0.0.1".into()), Ok(phone_bridges("8.0.0"))),
            ("a test build of the least", status(format!("h0x-core {least}-rc.1").into()), Ok(phone_bridges("8.0.0"))),
            ("no list", status(least.into()), away()),
            ("list null", status(least.into()), Ok(serde_json::Value::Null)),
        ] {
            tell_old(status, terminals);
            assert!(phone_notices().is_empty(), "{what}");
            assert_eq!(State::load().old_told, None, "{what}");
        }
        tell_old(status(format!("h0x-core {least}").into()), Ok(phone_bridges("0.0.1")));
        assert_eq!(phone_notices().len(), 1, "the least version is new enough");
        // Back on an old core and up again: still told for that version, and only once.
        tell_old(status("0.0.1".into()), Ok(phone_bridges("8.0.0")));
        assert_eq!(State::load().old_told.as_deref(), Some(least));
        tell_old(status(least.into()), Ok(phone_bridges("0.0.1")));
        assert!(phone_notices().is_empty());
    }

    #[test]
    fn a_runtime_that_never_answers_is_given_up_on() {
        const CHILD: &str = "H0X_ADE_TEST_SILENT_RUNTIME";
        if std::env::var_os(CHILD).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::a_runtime_that_never_answers_is_given_up_on", "--nocapture"])
                .env(CHILD, "1").output().unwrap();
            assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        let dir = std::env::temp_dir().join(format!("h0x runtime silent {}", std::process::id()));
        let bin = crate::core_bin::tests::silent(&dir, "h0x");
        let start = std::time::Instant::now();
        assert_eq!(runtime::version(&bin), None);
        let took = start.elapsed();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(took < Duration::from_secs(15), "the wait has an end: {took:?}");
    }

    /// An update may take many minutes, so its limit is read here.
    #[test]
    fn every_program_the_runtime_part_starts_has_a_time_limit() {
        let source = include_str!("update.rs");
        let part = &source[source.find("\nmod runtime {").unwrap()..source.find("\nfn check_runtime()").unwrap()];
        for call in [".output()", ".status()", ".wait()"] {
            assert!(!part.contains(call), "{call} waits without an end");
        }
        assert!(part.contains("output_within(") || part.contains("output_fed("));
    }

    #[test]
    fn the_core_can_be_asked_about_while_a_slow_one_says_its_new_version() {
        const CHILD: &str = "H0X_ADE_TEST_SLOW_NEW_CORE";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-slow-new-core-{}", std::process::id()));
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "update::tests::the_core_can_be_asked_about_while_a_slow_one_says_its_new_version", "--nocapture"])
                .env(CHILD, "1").env("H0X_ADE_HOME", &home).output().unwrap();
            let _ = std::fs::remove_dir_all(&home);
            assert!(output.status.success(), "{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        // The update is quick, its version takes 3 seconds, and it serves nobody.
        let bin = crate::core_bin::tests::stub(
            &crate::mods::app_dir().join("stub"),
            "h0x-core",
            "case \"$1\" in\nupdate) echo '{\"now\":\"h0x-core 9.9.9\"}' ;;\n--version) sleep 3; echo h0x-core 9.9.9 ;;\n*) exit 1 ;;\nesac",
            "if \"%1\"==\"update\" goto update\r\nif \"%1\"==\"--version\" goto version\r\nexit /b 1\r\n:update\r\necho {\"now\":\"h0x-core 9.9.9\"}\r\nexit /b 0\r\n:version\r\nping -n 4 127.0.0.1 >nul\r\necho h0x-core 9.9.9",
        );
        crate::core_bin::use_core(bin);
        set_core(Some("9.9.8".into()), None);
        update_core();
        let start = std::time::Instant::now();
        let mut longest = Duration::ZERO;
        let after = loop {
            let asked = std::time::Instant::now();
            let now = core();
            longest = longest.max(asked.elapsed());
            if !now.updating || start.elapsed() > Duration::from_secs(15) {
                break now;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((after.updating, after.error.as_deref(), after.version.as_deref()), (false, None, Some("9.9.9")));
        assert!(longest < Duration::from_secs(1), "the window asks for this while it draws: {longest:?}");
    }
}
