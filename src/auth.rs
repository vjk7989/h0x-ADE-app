//! HyperOx accounts (ADR-087). Sign-in happens in the user's browser on pavii.tech, which
//! form-POSTs the Firebase refresh token back to a one-shot listener on 127.0.0.1. The token
//! is proven by exchanging it at securetoken.googleapis.com, then kept in the OS secret store
//! (`secret.rs`); the non-secret profile is `<app home>/accounts.json`.
//! Several accounts can be signed in on one computer; one is current. A session that could not
//! be re-verified for 30 days stops counting (offline grace) but is kept until the user signs in.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The desktop API key of Firebase project pavii-ai3 ("HyperOx desktop"): public like any
/// browser key, limited to the Token Service and Identity Toolkit APIs and with no website
/// restriction. The website's own key only accepts requests from pavii.tech pages, so a
/// desktop app without a web referrer is refused with it.
const API_KEY: &str = "AIzaSyBoU_fZ2-5aNVDgxjLqSJq_GBUL4BfvG6o";
const PROJECT_ID: &str = "pavii-ai3";
const LOGIN_URL: &str = "https://www.pavii.tech/login/";
const GRACE_SECS: u64 = 30 * 24 * 60 * 60;
const SIGN_IN_WAIT: Duration = Duration::from_secs(15 * 60);
/// Largest callback body accepted.
const MAX_BODY: usize = 16 * 1024;
const MAX_HEAD: usize = 8 * 1024;
/// Most a local client may take to send its request, and how many may be served at once.
const CONN_DEADLINE: Duration = Duration::from_secs(5);
const MAX_CONNS: usize = 32;
/// securetoken answers that mean the session is over for good.
const REJECTED: [&str; 4] = ["TOKEN_EXPIRED", "USER_DISABLED", "USER_NOT_FOUND", "INVALID_REFRESH_TOKEN"];

/// A signed-in account (no secrets).
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    pub uid: String,
    /// "google.com" | "github.com" | "password"
    pub provider: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub picture: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    uid: String,
    provider: String,
    name: Option<String>,
    email: Option<String>,
    picture: Option<String>,
    /// Unix seconds of the last successful token check; missing means 0 (needs sign-in).
    #[serde(default)]
    last_verified: u64,
}

#[derive(Debug, Default, PartialEq, Serialize)]
struct Store {
    current: Option<String>,
    accounts: Vec<Entry>,
}

impl Entry {
    fn account(&self) -> Account {
        Account {
            uid: self.uid.clone(),
            provider: self.provider.clone(),
            name: self.name.clone(),
            email: self.email.clone(),
            picture: self.picture.clone(),
        }
    }
}

// ---- public API (the app home is `mods::app_dir()`) ----

/// The active signed-in account; `None` when none, or when its 30-day offline grace is over.
pub fn current() -> Option<Account> {
    current_in(&crate::mods::app_dir(), now())
}

/// Every account signed in on this computer.
pub fn accounts() -> Vec<Account> {
    load(&crate::mods::app_dir()).accounts.iter().map(Entry::account).collect()
}

pub fn signed_in() -> bool {
    current().is_some()
}

pub fn switch(uid: &str) -> Result<(), String> {
    switch_in(&crate::mods::app_dir(), uid)
}

/// Forgets the session of `uid` (the local profile data stays).
pub fn sign_out(uid: &str) -> Result<(), String> {
    sign_out_in(&crate::mods::app_dir(), uid)
}

/// Signs `uid` out and deletes `<app home>/profiles/<uid>/`.
pub fn remove(uid: &str) -> Result<(), String> {
    remove_in(&crate::mods::app_dir(), uid)
}

/// A sign-in that has its number but has not started yet.
pub struct Attempt(u64);

/// Takes the next sign-in's number: call it on the thread that can cancel, before the sign-in goes to another
/// thread, so that a cancel which comes first is not overtaken. It cancels any pending sign-in.
pub fn begin_sign_in() -> Attempt {
    Attempt(next_attempt())
}

impl Attempt {
    /// [`sign_in`] under the number taken by [`begin_sign_in`].
    pub fn run(self, open: impl FnOnce(&str)) -> Result<Account, String> {
        TAKEN.set(Some(self.0));
        sign_in(open)
    }
}

thread_local! {
    /// The number [`Attempt::run`] hands to the sign-in it starts.
    static TAKEN: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn next_attempt() -> u64 {
    CANCELS.fetch_add(1, Ordering::SeqCst) + 1
}

/// Makes `url` the link on offer, unless the attempt was cancelled or a newer one began. Checked under the lock, so
/// an older attempt never writes over a newer one's link.
fn publish(attempt: u64, url: &str) -> bool {
    let mut link = LINK.lock().unwrap_or_else(|e| e.into_inner());
    let current = CANCELS.load(Ordering::SeqCst) == attempt;
    if current {
        *link = Some((attempt, url.to_string()));
    }
    current
}

/// Blocks (up to 15 minutes) until the browser sign-in finishes. `open` gets the URL to show the
/// user. Errors: "cancelled", "timeout", "network: <detail>", "rejected: <reason>", or other text.
pub fn sign_in(open: impl FnOnce(&str)) -> Result<Account, String> {
    let done = sign_in_in(&crate::mods::app_dir(), open, &securetoken, SIGN_IN_WAIT);
    if done.is_ok() {
        CELEBRATE.store(true, Ordering::SeqCst);
    }
    // Every attempt, from either screen, ends here once. Only the fixed word goes out.
    crate::analytics::event("signin_result", serde_json::json!({ "result": outcome(&done) }));
    done
}

/// How a sign-in ended, as one fixed word: never the error's own text.
fn outcome<T>(done: &Result<T, String>) -> &'static str {
    let Err(e) = done else { return "ok" };
    match e.as_str() {
        "cancelled" => "cancelled",
        "timeout" => "timeout",
        e if e.starts_with("network:") => "network",
        e if e.starts_with("rejected:") => "rejected",
        e if e.starts_with("listener:") => "listener",
        e if e.starts_with("secret:") || e.starts_with("accounts:") => "storage",
        _ => "other",
    }
}

/// The browser link of the waiting sign-in, with that attempt's number. It holds the port and the
/// state value: never log it or send it anywhere.
static LINK: Mutex<Option<(u64, String)>> = Mutex::new(None);

/// The link of the sign-in being waited for; `None` once it has ended or was cancelled.
pub fn sign_in_link() -> Option<String> {
    let link = LINK.lock().unwrap_or_else(|e| e.into_inner());
    link.as_ref().filter(|(attempt, _)| *attempt == CANCELS.load(Ordering::SeqCst)).map(|(_, url)| url.clone())
}

/// Set by a completed sign-in; the window takes it to play the confetti.
static CELEBRATE: AtomicBool = AtomicBool::new(false);

pub fn take_celebration() -> bool {
    CELEBRATE.swap(false, Ordering::SeqCst)
}

/// Makes a pending [`sign_in`] stop at once with `Err("cancelled")`; nothing is stored.
pub fn cancel_sign_in() {
    CANCELS.fetch_add(1, Ordering::SeqCst);
}

/// True until this computer has signed in or skipped once (the marker `<app home>/signin-done`).
/// The sign-in screen never comes back after that: signing out or removing accounts keeps the marker.
pub fn screen_needed() -> bool {
    screen_needed_in(&crate::mods::app_dir())
}

/// Records that the person chose to skip the sign-in screen.
pub fn skip_screen() -> Result<(), String> {
    write_marker(&crate::mods::app_dir())
}

/// Once at start (before `refresh_all`): a home that already has a saved account (0.1.27)
/// gets the marker, so the screen does not appear after a later sign-out or lapsed grace.
pub fn heal_marker() {
    heal_marker_in(&crate::mods::app_dir());
}

/// Re-checks every session's token. A network failure keeps the session (grace); a definitive
/// rejection removes it. Safe to call from a background thread.
pub fn refresh_all() {
    refresh_all_in(&crate::mods::app_dir(), &securetoken, now());
}

// ---- store ----

static LOCK: Mutex<()> = Mutex::new(());
static CANCELS: AtomicU64 = AtomicU64::new(0);

fn locked<T>(f: impl FnOnce() -> T) -> T {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}


fn valid_uid(uid: &str) -> bool {
    !uid.is_empty() && uid.len() <= 128 && uid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn secret_name(uid: &str) -> String {
    format!("account.{uid}")
}

/// The saved accounts. One bad entry (no uid or provider, or a uid unsafe for paths) is dropped
/// on its own. `current` must name a kept account. None for a file that holds no list of accounts.
fn read(dir: &Path) -> std::io::Result<Option<Store>> {
    let bytes = match std::fs::read(dir.join("accounts.json")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Some(Store::default())),
        Err(e) => return Err(e),
    };
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    let Some(list) = json["accounts"].as_array() else { return Ok(None) };
    let accounts: Vec<Entry> =
        list.iter().filter_map(|e| serde_json::from_value::<Entry>(e.clone()).ok()).filter(|e| valid_uid(&e.uid)).collect();
    let current = json["current"].as_str().filter(|uid| accounts.iter().any(|e| e.uid == *uid)).map(str::to_string);
    Ok(Some(Store { current, accounts }))
}

/// The accounts to show: none while the file can't be used.
fn load(dir: &Path) -> Store {
    read(dir).ok().flatten().unwrap_or_default()
}

/// The accounts to change. An unreadable file stops the change; a damaged one is put aside first.
fn load_to_change(dir: &Path) -> Result<Store, String> {
    let path = dir.join("accounts.json");
    let read = read(dir).map_err(|e| format!("accounts: {} can't be read, so nothing was changed: {e}. Close the program that uses it, then try again.", path.display()))?;
    if let Some(store) = read {
        return Ok(store);
    }
    let kept = crate::window::aside(&path, "damaged");
    std::fs::rename(&path, &kept).map_err(|e| format!("accounts: {} is damaged and can't be put aside: {e}", path.display()))?;
    tracing::warn!("accounts.json is damaged; kept in {}", kept.display());
    crate::mods::trouble("Your sign-ins could not be read", format!("accounts.json was damaged and was put aside as {}. Sign in again to go on; your settings and sessions are unchanged.", kept.display()));
    Ok(Store::default())
}

/// A last check in the future (the clock was wrong) counts as now, so grace runs out 30 days
/// after the correction. True when anything changed.
fn clamp_future(store: &mut Store, now: u64) -> bool {
    let mut changed = false;
    for e in store.accounts.iter_mut().filter(|e| e.last_verified > now) {
        e.last_verified = now;
        changed = true;
    }
    changed
}

fn save(dir: &Path, store: &Store) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("accounts: {e}"))?;
    let json = serde_json::to_vec_pretty(store).map_err(|e| format!("accounts: {e}"))?;
    crate::persist::write_atomic(&dir.join("accounts.json"), json).map_err(|e| format!("accounts: {e}"))
}

fn within_grace(last_verified: u64, now: u64) -> bool {
    now.saturating_sub(last_verified) <= GRACE_SECS
}

fn current_in(dir: &Path, now: u64) -> Option<Account> {
    locked(|| {
        let mut store = load(dir);
        if clamp_future(&mut store, now) {
            let _ = save(dir, &store);
        }
        let uid = store.current?;
        store.accounts.iter().find(|e| e.uid == uid && within_grace(e.last_verified, now)).map(Entry::account)
    })
}

const MARKER: &str = "signin-done";

fn screen_needed_in(dir: &Path) -> bool {
    !dir.join(MARKER).exists()
}

fn write_marker(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("signin marker: {e}"))?;
    crate::persist::write_atomic(&dir.join(MARKER), "1").map_err(|e| format!("signin marker: {e}"))
}

fn heal_marker_in(dir: &Path) {
    if screen_needed_in(dir) && !locked(|| load(dir)).accounts.is_empty() {
        let _ = write_marker(dir);
    }
}

fn switch_in(dir: &Path, uid: &str) -> Result<(), String> {
    locked(|| {
        let mut store = load_to_change(dir)?;
        if !store.accounts.iter().any(|e| e.uid == uid) {
            return Err("unknown account".into());
        }
        store.current = Some(uid.to_string());
        save(dir, &store)
    })
}

fn sign_out_in(dir: &Path, uid: &str) -> Result<(), String> {
    if !valid_uid(uid) {
        return Err("invalid account id".into());
    }
    locked(|| {
        let mut store = load_to_change(dir)?;
        let before = store.accounts.len();
        store.accounts.retain(|e| e.uid != uid);
        if store.current.as_deref() == Some(uid) {
            store.current = store.accounts.first().map(|e| e.uid.clone());
        }
        if store.accounts.len() != before {
            save(dir, &store)?;
        }
        crate::secret::del(dir, &secret_name(uid)).map_err(|e| format!("secret: {e}"))
    })
}

fn remove_in(dir: &Path, uid: &str) -> Result<(), String> {
    sign_out_in(dir, uid)?;
    match std::fs::remove_dir_all(dir.join("profiles").join(uid)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("profile: {e}")),
        _ => Ok(()),
    }
}

/// Keeps a verified session and makes it current.
fn store_session(dir: &Path, claims: &Claims, refresh_token: &str, now: u64) -> Result<Account, String> {
    locked(|| {
        let mut store = load_to_change(dir)?;
        crate::secret::put(dir, &secret_name(&claims.uid), refresh_token).map_err(|e| format!("secret: {e}"))?;
        let entry = Entry {
            uid: claims.uid.clone(),
            provider: claims.provider.clone(),
            name: claims.name.clone(),
            email: claims.email.clone(),
            picture: claims.picture.clone(),
            last_verified: now,
        };
        let account = entry.account();
        match store.accounts.iter_mut().find(|e| e.uid == entry.uid) {
            Some(slot) => *slot = entry,
            None => store.accounts.push(entry),
        }
        store.current = Some(account.uid.clone());
        save(dir, &store)?;
        let _ = write_marker(dir); // a marker failure never fails the sign-in
        Ok(account)
    })
}

// ---- tokens ----

struct Exchanged {
    id_token: String,
    refresh_token: String,
    user_id: String,
    /// From `accounts:lookup`, only when the id token has no email claim.
    email: Option<String>,
}

enum Failure {
    /// The server says this session is over.
    Rejected(String),
    /// Anything else (offline, timeout, 5xx): try again later.
    Network(String),
}

impl Failure {
    fn message(self) -> String {
        match self {
            Failure::Rejected(r) => format!("rejected: {r}"),
            Failure::Network(d) => format!("network: {d}"),
        }
    }
}

type Exchange<'a> = &'a dyn Fn(&str) -> Result<Exchanged, Failure>;

/// Reads securetoken's `body\n<http code>` answer.
fn parse_exchange(out: &str) -> Result<Exchanged, Failure> {
    let net = |d: &str| Failure::Network(d.to_string());
    let (body, code) = out.rsplit_once('\n').ok_or_else(|| net("no answer"))?;
    let code: u16 = code.trim().parse().map_err(|_| net("no answer"))?;
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
    if (200..300).contains(&code) {
        let field = |k: &str| json[k].as_str().filter(|s| !s.is_empty()).map(str::to_string);
        return match (field("id_token"), field("refresh_token"), field("user_id")) {
            (Some(id_token), Some(refresh_token), Some(user_id)) => Ok(Exchanged { id_token, refresh_token, user_id, email: None }),
            _ => Err(net("incomplete answer")),
        };
    }
    let message = json["error"]["message"].as_str().unwrap_or("");
    match REJECTED.iter().find(|r| message.starts_with(**r)) {
        Some(reason) if code == 400 => Err(Failure::Rejected((*reason).to_string())),
        _ => Err(Failure::Network(format!("HTTP {code}"))),
    }
}

fn form_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Exchanges a refresh token at securetoken.googleapis.com (curl, https only, body on stdin).
fn securetoken(refresh_token: &str) -> Result<Exchanged, Failure> {
    let net = |e: String| Failure::Network(e);
    let url = format!("https://securetoken.googleapis.com/v1/token?key={API_KEY}");
    let body = format!("grant_type=refresh_token&refresh_token={}", form_encode(refresh_token));
    let mut curl = crate::spawn::command(crate::update::system("curl"));
    curl.args([
        "-sS",
        "--max-time",
        "10",
        "-H",
        "Content-Type: application/x-www-form-urlencoded",
        "--data-binary",
        "@-",
        "-w",
        "\n%{http_code}",
    ])
    .args(crate::update::CURL_HTTPS)
    .arg(&url);
    let mut child = curl
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| net(format!("curl: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(body.as_bytes()).map_err(|e| net(format!("curl: {e}")))?;
    }
    let out = child.wait_with_output().map_err(|e| net(format!("curl: {e}")))?;
    if !out.status.success() {
        return Err(net(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    let mut got = parse_exchange(&String::from_utf8_lossy(&out.stdout))?;
    // The project keeps one account per identity provider, so federated tokens carry no email.
    if let Ok(c) = decode_claims(&got.id_token)
        && c.email.is_none()
    {
        got.email = lookup_email(&got.id_token, &c.provider);
    }
    Ok(got)
}

/// The account email from Identity Toolkit `accounts:lookup`; any failure is just `None`.
/// The id token goes on stdin, never into argv or the log.
fn lookup_email(id_token: &str, provider: &str) -> Option<String> {
    let url = format!("https://identitytoolkit.googleapis.com/v1/accounts:lookup?key={API_KEY}");
    let mut curl = crate::spawn::command(crate::update::system("curl"));
    curl.args(["-sS", "--max-time", "5", "-H", "Content-Type: application/json", "--data-binary", "@-"])
        .args(crate::update::CURL_HTTPS)
        .arg(&url);
    let mut child = curl.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let body = serde_json::json!({ "idToken": id_token }).to_string();
    child.stdin.take()?.write_all(body.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_lookup(&String::from_utf8_lossy(&out.stdout), provider)
}

/// The email in an `accounts:lookup` answer: the entry of the sign-in provider, else the user's
/// own, else the first non-empty provider entry.
fn parse_lookup(body: &str, provider: &str) -> Option<String> {
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    let user = json["users"].get(0)?;
    let text = |v: &serde_json::Value| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let infos = user["providerUserInfo"].as_array().map(Vec::as_slice).unwrap_or_default();
    infos
        .iter()
        .find(|i| i["providerId"].as_str() == Some(provider))
        .and_then(|i| text(&i["email"]))
        .or_else(|| text(&user["email"]))
        .or_else(|| infos.iter().find_map(|i| text(&i["email"])))
}

#[derive(Debug, PartialEq)]
struct Claims {
    uid: String,
    provider: String,
    name: Option<String>,
    email: Option<String>,
    picture: Option<String>,
}

/// The profile in a Firebase id token. The signature is not checked: the token came straight
/// from securetoken over TLS; this only reads it and requires it to be for our project.
fn decode_claims(id_token: &str) -> Result<Claims, String> {
    let mut parts = id_token.split('.');
    let (Some(_), Some(payload), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("not a token".into());
    };
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).map_err(|_| "token payload is not base64")?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| "token payload is not JSON")?;
    let text = |v: &serde_json::Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    if json["aud"].as_str() != Some(PROJECT_ID) {
        return Err("token is for another project".into());
    }
    let uid = text(&json["user_id"]).or_else(|| text(&json["sub"])).ok_or("token has no user id")?;
    let provider = text(&json["firebase"]["sign_in_provider"]).ok_or("token has no sign-in provider")?;
    Ok(Claims { uid, provider, name: text(&json["name"]), email: text(&json["email"]), picture: text(&json["picture"]) })
}

/// Checks the refresh token with securetoken; the uid must be the one in the id token.
fn verify(refresh_token: &str, exchange: Exchange) -> Result<(Claims, String), String> {
    let got = exchange(refresh_token).map_err(Failure::message)?;
    let mut claims = decode_claims(&got.id_token).map_err(|e| format!("rejected: {e}"))?;
    claims.email = claims.email.or(got.email);
    if claims.uid != got.user_id || !valid_uid(&claims.uid) {
        return Err("rejected: account mismatch".into());
    }
    Ok((claims, got.refresh_token))
}

fn refresh_all_in(dir: &Path, exchange: Exchange, now: u64) {
    let store = match locked(|| load_to_change(dir)) {
        Ok(store) => store,
        Err(e) => {
            tracing::warn!("accounts not re-checked: {e}");
            return crate::mods::trouble("Your sign-ins can't be read now", format!("{}. You are shown as signed out until it can be read.", e.trim_start_matches("accounts: ").trim_end_matches('.')));
        }
    };
    let uids: Vec<String> = store.accounts.into_iter().map(|e| e.uid).collect();
    for uid in uids {
        let token = match crate::secret::get(dir, &secret_name(&uid)) {
            Ok(Some(token)) => token,
            Ok(None) => {
                tracing::warn!("account session has no stored token; removing it");
                let _ = sign_out_in(dir, &uid);
                continue;
            }
            Err(e) => {
                tracing::warn!("account token unreadable, keeping the session: {e}");
                continue;
            }
        };
        match exchange(&token) {
            Err(Failure::Rejected(reason)) => {
                tracing::info!("account session ended: {reason}");
                let _ = sign_out_in(dir, &uid);
            }
            Err(Failure::Network(detail)) => tracing::info!("account not re-checked (kept): {detail}"),
            Ok(got) => {
                let claims = decode_claims(&got.id_token).ok().filter(|c| c.uid == uid && got.user_id == uid);
                let looked_up = got.email.clone();
                let Some(claims) = claims else {
                    tracing::warn!("account re-check gave an unusable token (kept)");
                    continue;
                };
                locked(|| {
                    let Ok(mut store) = load_to_change(dir) else { return };
                    if let Some(slot) = store.accounts.iter_mut().find(|e| e.uid == uid) {
                        let sealed = crate::secret::put(dir, &secret_name(&uid), &got.refresh_token);
                        if let Err(e) = sealed {
                            tracing::warn!("account token not saved: {e}");
                        }
                        *slot = Entry {
                            uid: uid.clone(),
                            provider: claims.provider,
                            name: claims.name,
                            email: claims.email.or(looked_up).or_else(|| slot.email.clone()),
                            picture: claims.picture,
                            last_verified: now,
                        };
                        let _ = save(dir, &store);
                    }
                });
            }
        }
    }
}

// ---- browser callback ----

/// A fresh 43-character URL-safe state: 32 bytes from OS-seeded hashers, the clock and the pid.
fn new_state() -> String {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let mut hasher = Sha256::new();
    for _ in 0..8 {
        hasher.update(random().to_le_bytes());
    }
    hasher.update(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()).to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    URL_SAFE_NO_PAD.encode(hasher.finalize())
}

#[derive(Debug, PartialEq)]
enum Form {
    Session { refresh_token: String },
    Cancelled,
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() => {
                out.push((hex(b[i + 1]).unwrap() * 16 + hex(b[i + 2]).unwrap()) as u8);
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The callback form; `Err` is why it is not for us (the listener keeps waiting).
fn parse_form(body: &str, state: &str) -> Result<Form, &'static str> {
    let (mut got_state, mut refresh, mut error) = (None, None, None);
    for pair in body.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match percent_decode(k).as_str() {
            "state" => got_state = Some(percent_decode(v)),
            "refresh_token" => refresh = Some(percent_decode(v)),
            "error" => error = Some(percent_decode(v)),
            _ => {}
        }
    }
    if got_state.as_deref() != Some(state) {
        return Err("wrong state");
    }
    match (refresh.filter(|t| !t.is_empty()), error.as_deref()) {
        (Some(refresh_token), None) => Ok(Form::Session { refresh_token }),
        (None, Some("cancelled")) => Ok(Form::Cancelled),
        _ => Err("incomplete"),
    }
}

enum Req {
    Request { method: String, path: String, body: String },
    TooBig,
    Bad,
}

/// One read into `buf`; false when the connection ended, failed, or `stop` says to give up.
/// The stream has a short read timeout, so `stop` is looked at often even if the client is silent.
fn read_more(stream: &mut TcpStream, buf: &mut Vec<u8>, stop: &dyn Fn() -> bool) -> bool {
    let mut chunk = [0u8; 2048];
    loop {
        if stop() {
            return false;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return false,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                return true;
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
}

fn read_request(stream: &mut TcpStream, stop: &dyn Fn() -> bool) -> Req {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEAD || !read_more(stream, &mut buf, stop) {
            return Req::Bad;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let (Some(method), Some(path)) = (first.next(), first.next()) else { return Req::Bad };
    let length = lines
        .filter_map(|l| l.split_once(':'))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
        .map_or(Some(0), |(_, v)| v.trim().parse::<usize>().ok());
    let Some(length) = length else { return Req::Bad };
    if length > MAX_BODY {
        return Req::TooBig;
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        if !read_more(stream, &mut body, stop) {
            return Req::Bad;
        }
    }
    body.truncate(length);
    Req::Request { method: method.to_string(), path: path.to_string(), body: String::from_utf8_lossy(&body).into_owned() }
}

/// Where the browser ends up after a valid callback: pavii.tech's page for how it went.
const DONE_URL: &str = "https://www.pavii.tech/login/?client=hyperox-desktop&result=";

/// The 303 that sends the browser on to [`DONE_URL`]: `result` is "ok", "cancelled" or "error".
fn redirect_reply(result: &str) -> String {
    format!("HTTP/1.1 303 See Other\r\nLocation: {DONE_URL}{result}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")
}

/// How a finished sign-in reads in the redirect.
fn result_word(done: &Result<Account, String>) -> &'static str {
    match done {
        Ok(_) => "ok",
        Err(e) if e == "cancelled" => "cancelled",
        Err(_) => "error",
    }
}

fn redirect(mut stream: TcpStream, result: &str) {
    let _ = stream.write_all(redirect_reply(result).as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn respond(mut stream: TcpStream, status: &str, message: &str) {
    let html = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Hyper-0x ADE</title>\
         <body style=\"font-family:sans-serif;text-align:center;margin-top:20vh\"><p>{message}</p>"
    );
    let reply = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    let _ = stream.write_all(reply.as_bytes());
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

/// The connections being read, oldest first, each on its own thread so a slow one holds up nothing.
#[derive(Default)]
struct Conns(VecDeque<Weak<TcpStream>>);

impl Conns {
    /// Runs `job` on `stream`. With [`MAX_CONNS`] already open the oldest is closed, so a new one is always read.
    fn run(&mut self, stream: TcpStream, job: impl FnOnce(TcpStream) + Send + 'static) {
        self.0.retain(|open| open.strong_count() > 0);
        if self.0.len() >= MAX_CONNS
            && let Some(oldest) = self.0.pop_front().and_then(|open| open.upgrade())
        {
            let _ = oldest.shutdown(std::net::Shutdown::Both);
        }
        let Ok(handle) = stream.try_clone() else { return };
        // Owned by its thread: a finished connection holds no file open.
        let handle = Arc::new(handle);
        self.0.push_back(Arc::downgrade(&handle));
        std::thread::spawn(move || {
            let _handle = handle;
            job(stream);
        });
    }
}

/// Waits for the one valid callback. The browser's connection is returned open so the page can
/// say how the sign-in ended.
fn wait_for_callback(listener: &TcpListener, state: &str, wait: Duration, cancels: u64) -> Result<(TcpStream, Form), String> {
    listener.set_nonblocking(true).map_err(|e| format!("listener: {e}"))?;
    let deadline = Instant::now() + wait;
    let (tx, rx) = mpsc::channel();
    let mut conns = Conns::default();
    loop {
        if CANCELS.load(Ordering::SeqCst) != cancels {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Err("timeout".into());
        }
        let mut idle = Duration::from_millis(50);
        match listener.accept() {
            Ok((stream, _)) => {
                idle = Duration::ZERO;
                let (tx, state) = (tx.clone(), state.to_string());
                conns.run(stream, move |stream| serve(stream, &state, cancels, &tx));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(format!("listener: {e}")),
        }
        match rx.recv_timeout(idle) {
            Ok((stream, Form::Cancelled)) => {
                redirect(stream, "cancelled");
                return Err("cancelled".into());
            }
            Ok(found) => return Ok(found),
            Err(_) => {}
        }
    }
}

/// Readies an accepted connection for [`read_request`]; returns when to give it up.
fn limit(stream: &TcpStream) -> Instant {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    Instant::now() + CONN_DEADLINE
}

const ENDED: &str = "This sign-in has ended. Start it again in Hyper-0x ADE.";

/// Holds the port of an ended sign-in until the app exits, so that no other program can take it while a
/// browser tab still has it, and tells whoever calls that the attempt is over.
fn retire(listener: TcpListener) {
    std::thread::spawn(move || {
        let _ = listener.set_nonblocking(false);
        let mut conns = Conns::default();
        loop {
            match listener.accept() {
                Ok((stream, _)) => conns.run(stream, |mut stream| {
                    let give_up = limit(&stream);
                    read_request(&mut stream, &|| Instant::now() >= give_up);
                    respond(stream, "410 Gone", ENDED);
                }),
                Err(_) => std::thread::sleep(Duration::from_secs(1)),
            }
        }
    });
}

/// Reads one client (at most [`CONN_DEADLINE`]); answers anything that is not the callback and
/// hands a valid one to the waiting sign-in with its connection still open.
fn serve(mut stream: TcpStream, state: &str, cancels: u64, tx: &mpsc::Sender<(TcpStream, Form)>) {
    let give_up = limit(&stream);
    let stop = || CANCELS.load(Ordering::SeqCst) != cancels || Instant::now() >= give_up;
    match read_request(&mut stream, &stop) {
        Req::TooBig => respond(stream, "413 Payload Too Large", "Too large."),
        Req::Bad => respond(stream, "400 Bad Request", "Bad request."),
        Req::Request { method, path, body } => {
            if method != "POST" || path != "/callback" {
                return respond(stream, "404 Not Found", "Not found.");
            }
            match parse_form(&body, state) {
                Err(_) => respond(stream, "400 Bad Request", "Bad request."),
                Ok(form) => {
                    if let Err(mpsc::SendError((stream, _))) = tx.send((stream, form)) {
                        respond(stream, "410 Gone", ENDED);
                    }
                }
            }
        }
    }
}

fn sign_in_in(dir: &Path, open: impl FnOnce(&str), exchange: Exchange, wait: Duration) -> Result<Account, String> {
    // One sign-in at a time: starting one cancels any pending one.
    let cancels = TAKEN.take().unwrap_or_else(next_attempt);
    if CANCELS.load(Ordering::SeqCst) != cancels {
        return Err("cancelled".into());
    }
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("listener: {e}"))?;
    let port = listener.local_addr().map_err(|e| format!("listener: {e}"))?.port();
    if port < 1024 {
        return Err("listener: unusable port".into());
    }
    let state = new_state();
    let url = format!("{LOGIN_URL}?client=hyperox-desktop&port={port}&state={state}");
    if !publish(cancels, &url) {
        return Err("cancelled".into());
    }
    open(&url);
    let answered = wait_for_callback(&listener, &state, wait, cancels);
    retire(listener);
    let done = answered.and_then(|(stream, form)| {
        let Form::Session { refresh_token } = form else { return Err("cancelled".into()) };
        let done = verify(&refresh_token, exchange).and_then(|(claims, refresh)| {
            if CANCELS.load(Ordering::SeqCst) != cancels {
                return Err("cancelled".into());
            }
            store_session(dir, &claims, &refresh, now())
        });
        redirect(stream, result_word(&done));
        done
    });
    LINK.lock().unwrap_or_else(|e| e.into_inner()).take_if(|(attempt, _)| *attempt == cancels);
    done
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) static SIGN_IN_TESTS: Mutex<()> = Mutex::new(());

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-auth-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn jwt(payload: &serde_json::Value) -> String {
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(payload.to_string()))
    }

    fn good_payload(uid: &str) -> serde_json::Value {
        serde_json::json!({
            "aud": PROJECT_ID, "user_id": uid, "sub": uid, "name": "Ada", "email": "ada@example.test",
            "picture": "https://example.test/a.png", "firebase": {"sign_in_provider": "github.com"}
        })
    }

    fn exchange_ok(uid: &'static str) -> impl Fn(&str) -> Result<Exchanged, Failure> {
        move |rt| {
            Ok(Exchanged { id_token: jwt(&good_payload(uid)), refresh_token: format!("{rt}-new"), user_id: uid.into(), email: None })
        }
    }

    fn entry(uid: &str, last_verified: u64) -> Entry {
        Entry { uid: uid.into(), provider: "google.com".into(), name: None, email: None, picture: None, last_verified }
    }

    #[test]
    fn state_is_43_url_safe_chars_and_fresh() {
        let (a, b) = (new_state(), new_state());
        for s in [&a, &b] {
            assert_eq!(s.len(), 43);
            assert!(s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'), "{s}");
            assert_eq!(URL_SAFE_NO_PAD.decode(s).unwrap().len(), 32);
        }
        assert_ne!(a, b);
    }

    #[test]
    fn form_fields_cancel_and_wrong_state() {
        let s = "abc";
        assert_eq!(
            parse_form("state=abc&id_token=x.y.z&refresh_token=r%2Fk+1&provider=google.com", s),
            Ok(Form::Session { refresh_token: "r/k 1".into() })
        );
        assert_eq!(parse_form("state=abc&error=cancelled", s), Ok(Form::Cancelled));
        assert_eq!(parse_form("state=nope&refresh_token=r", s), Err("wrong state"));
        assert_eq!(parse_form("refresh_token=r", s), Err("wrong state"));
        assert_eq!(parse_form("state=abc", s), Err("incomplete"));
        assert_eq!(parse_form("state=abc&refresh_token=", s), Err("incomplete"));
        assert_eq!(parse_form("state=abc&error=other", s), Err("incomplete"));
        assert_eq!(parse_form("", s), Err("wrong state"));
        // A bad escape is kept as written.
        assert_eq!(parse_form("state=abc&refresh_token=a%zz%4", s), Ok(Form::Session { refresh_token: "a%zz%4".into() }));
    }

    #[test]
    fn jwt_payload_good_bad_and_missing_fields() {
        let c = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        assert_eq!(
            c,
            Claims {
                uid: "u1".into(),
                provider: "github.com".into(),
                name: Some("Ada".into()),
                email: Some("ada@example.test".into()),
                picture: Some("https://example.test/a.png".into())
            }
        );
        // Only a uid (via sub) and a provider are needed.
        let min = serde_json::json!({"aud": PROJECT_ID, "sub": "u2", "firebase": {"sign_in_provider": "password"}});
        let c = decode_claims(&jwt(&min)).unwrap();
        assert_eq!((c.uid.as_str(), c.name, c.email, c.picture), ("u2", None, None, None));
        for bad in ["", "abc", "a.b", "a.b.c.d", "a.!!!.c", &format!("a.{}.c", URL_SAFE_NO_PAD.encode("not json"))] {
            assert!(decode_claims(bad).is_err(), "{bad}");
        }
        let mut no_uid = good_payload("u1");
        no_uid.as_object_mut().unwrap().retain(|k, _| k != "user_id" && k != "sub");
        assert!(decode_claims(&jwt(&no_uid)).is_err());
        let no_provider = serde_json::json!({"aud": PROJECT_ID, "sub": "u1"});
        assert!(decode_claims(&jwt(&no_provider)).is_err());
        let mut other_project = good_payload("u1");
        other_project["aud"] = "someone-else".into();
        assert!(decode_claims(&jwt(&other_project)).is_err());
    }

    #[test]
    fn securetoken_answers_are_classified() {
        let ok = format!(
            "{{\"id_token\":\"i\",\"refresh_token\":\"r\",\"user_id\":\"u\"}}\n200"
        );
        assert!(matches!(parse_exchange(&ok), Ok(e) if e.user_id == "u" && e.refresh_token == "r"));
        for reason in REJECTED {
            let body = format!("{{\"error\":{{\"code\":400,\"message\":\"{reason}\"}}}}\n400");
            assert!(matches!(parse_exchange(&body), Err(Failure::Rejected(r)) if r == reason), "{reason}");
        }
        let other = ["{\"error\":{\"message\":\"QUOTA\"}}\n400", "{}\n500", "oops\n503", "{\"id_token\":\"i\"}\n200", "", "x\nnope"];
        for body in other {
            assert!(matches!(parse_exchange(body), Err(Failure::Network(_))), "{body}");
        }
        // TOKEN_EXPIRED on a non-400 is not definitive.
        assert!(matches!(parse_exchange("{\"error\":{\"message\":\"TOKEN_EXPIRED\"}}\n500"), Err(Failure::Network(_))));
    }

    #[test]
    fn grace_window_boundaries() {
        let day = 24 * 60 * 60;
        assert!(within_grace(1000, 1000));
        assert!(within_grace(1000, 1000 + 30 * day));
        assert!(!within_grace(1000, 1000 + 30 * day + 1));
        assert!(within_grace(5000, 1000), "a clock that went back keeps the session");
        let dir = scratch("grace");
        save(&dir, &Store { current: Some("u1".into()), accounts: vec![entry("u1", 1000)] }).unwrap();
        assert!(current_in(&dir, 1000 + 30 * day).is_some());
        assert!(current_in(&dir, 1000 + 30 * day + 1).is_none());
        assert_eq!(load(&dir).accounts.len(), 1, "an expired session is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accounts_json_round_trips_and_a_damaged_file_is_empty() {
        let dir = scratch("json");
        assert_eq!(load(&dir), Store::default());
        let store = Store {
            current: Some("u1".into()),
            accounts: vec![Entry { name: Some("Ada".into()), ..entry("u1", 7) }, entry("u2", 9)],
        };
        save(&dir, &store).unwrap();
        assert_eq!(load(&dir), store);
        std::fs::write(dir.join("accounts.json"), "{ nope").unwrap();
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switch_sign_out_and_remove_touch_only_their_account() {
        let dir = scratch("remove");
        for (uid, t) in [("u1", "t1"), ("u2", "t2")] {
            let claims = decode_claims(&jwt(&good_payload(uid))).unwrap();
            store_session(&dir, &claims, t, 100).unwrap();
            std::fs::create_dir_all(dir.join("profiles").join(uid)).unwrap();
            std::fs::write(dir.join("profiles").join(uid).join("data"), "x").unwrap();
        }
        assert_eq!(load(&dir).current.as_deref(), Some("u2"));
        switch_in(&dir, "u1").unwrap();
        assert_eq!(load(&dir).current.as_deref(), Some("u1"));
        assert!(switch_in(&dir, "nobody").is_err());
        // Sign out keeps the profile and the other account.
        sign_out_in(&dir, "u1").unwrap();
        assert!(dir.join("profiles/u1/data").exists());
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap(), None);
        assert_eq!(crate::secret::get(&dir, "account.u2").unwrap().as_deref(), Some("t2"));
        assert_eq!(load(&dir).current.as_deref(), Some("u2"), "the other account becomes current");
        sign_out_in(&dir, "u1").unwrap(); // again: fine
        // Remove deletes that profile only, even after sign-out.
        remove_in(&dir, "u1").unwrap();
        assert!(!dir.join("profiles/u1").exists());
        assert!(dir.join("profiles/u2/data").exists());
        remove_in(&dir, "u2").unwrap();
        assert!(!dir.join("profiles/u2").exists());
        assert_eq!(load(&dir), Store::default());
        for bad in ["", "..", "../u2", "a/b", "a\\b"] {
            assert!(remove_in(&dir, bad).is_err(), "{bad:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sign_in_screen_is_needed_only_until_a_skip_or_a_sign_in() {
        let dir = scratch("marker-skip");
        assert!(screen_needed_in(&dir));
        write_marker(&dir).unwrap();
        assert!(!screen_needed_in(&dir));
        write_marker(&dir).unwrap(); // twice is fine
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signing_out_or_removing_the_last_account_keeps_the_screen_away() {
        let dir = scratch("marker-out");
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        assert!(!screen_needed_in(&dir));
        sign_out_in(&dir, "u1").unwrap();
        assert!(!screen_needed_in(&dir));
        remove_in(&dir, "u1").unwrap();
        assert!(!screen_needed_in(&dir));
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_upgrader_with_any_saved_account_gets_the_marker_even_with_lapsed_grace_or_no_token() {
        let dir = scratch("marker-heal");
        heal_marker_in(&dir); // fresh home: nothing to heal
        assert!(screen_needed_in(&dir));
        // Lapsed grace, no current account, no secret stored.
        save(&dir, &Store { current: None, accounts: vec![entry("old", 1)] }).unwrap();
        assert!(screen_needed_in(&dir));
        heal_marker_in(&dir);
        assert!(!screen_needed_in(&dir));
        assert!(dir.join(MARKER).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_marker_that_cannot_be_written_is_an_error_and_the_screen_stays_needed() {
        let dir = scratch("marker-file");
        std::fs::write(&dir, "i am a file").unwrap();
        assert!(write_marker(&dir).is_err());
        assert!(screen_needed_in(&dir));
        let _ = std::fs::remove_file(&dir);
    }

    #[test]
    fn the_marker_works_in_a_path_with_spaces_and_non_ascii_characters() {
        let dir = scratch("marker Ana López ü");
        write_marker(&dir).unwrap();
        assert!(!screen_needed_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refresh_keeps_on_network_failure_removes_on_rejection_and_renews_on_success() {
        let dir = scratch("refresh");
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        refresh_all_in(&dir, &|_| Err(Failure::Network("offline".into())), 5000);
        assert_eq!(load(&dir).accounts[0].last_verified, 100);
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap().as_deref(), Some("t1"));
        refresh_all_in(&dir, &exchange_ok("u1"), 5000);
        assert_eq!(load(&dir).accounts[0].last_verified, 5000);
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap().as_deref(), Some("t1-new"));
        // A token for a different user is not accepted as a re-check.
        refresh_all_in(&dir, &exchange_ok("u9"), 9000);
        assert_eq!(load(&dir).accounts[0].last_verified, 5000);
        refresh_all_in(&dir, &|_| Err(Failure::Rejected("USER_DISABLED".into())), 9000);
        assert!(load(&dir).accounts.is_empty() && load(&dir).current.is_none());
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A browser stand-in: POSTs `body` to the callback and returns the whole reply.
    fn post(port: u16, path: &str, body: &str) -> String {
        post_declaring(port, path, body, body.len())
    }

    /// Like `post`, but the Content-Length header says `declared`.
    fn post_declaring(port: u16, path: &str, body: &str, declared: usize) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let req = format!("POST {path} HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {declared}\r\n\r\n{body}");
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    fn url_part(url: &str, key: &str) -> String {
        let q = url.split_once('?').unwrap().1;
        q.split('&').find_map(|p| p.strip_prefix(&format!("{key}="))).unwrap().to_string()
    }

    /// Runs `sign_in_in` with a fake browser thread that runs `browser(port, state)`.
    fn run_sign_in(
        dir: &Path,
        exchange: Exchange,
        wait: Duration,
        browser: impl FnOnce(u16, String) + Send + 'static,
    ) -> (Result<Account, String>, String) {
        let seen = std::cell::RefCell::new((String::new(), None));
        let result = sign_in_in(
            dir,
            |url| {
                seen.borrow_mut().0 = url.to_string();
                let (port, state) = (url_part(url, "port").parse().unwrap(), url_part(url, "state"));
                seen.borrow_mut().1 = Some(std::thread::spawn(move || browser(port, state)));
            },
            exchange,
            wait,
        );
        let (url, handle) = seen.into_inner();
        if let Some(h) = handle {
            h.join().unwrap();
        }
        (result, url)
    }

    #[test]
    fn sign_in_end_to_end_ignores_strangers_and_stores_the_account() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("e2e");
        let (result, url) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(20), |port, state| {
            assert!(post(port, "/callback", "state=wrong&refresh_token=evil").contains("400"));
            assert!(post(port, "/other", "x=1").contains("404"));
            assert!(post_declaring(port, "/callback", "", MAX_BODY + 1).contains("413"));
            let ok = post(port, "/callback", &format!("state={state}&id_token=a.b.c&refresh_token=rt0&provider=github.com"));
            assert!(ok.starts_with("HTTP/1.1 303") && ok.contains("result=ok"), "{ok}");
        });
        assert!(url.starts_with("https://www.pavii.tech/login/?client=hyperox-desktop&port="), "{url}");
        assert_eq!(url_part(&url, "state").len(), 43);
        let account = result.unwrap();
        assert_eq!((account.uid.as_str(), account.provider.as_str(), account.name.as_deref()), ("u1", "github.com", Some("Ada")));
        assert_eq!(current_in(&dir, now()), Some(account));
        // The securetoken-issued token is the one kept, never the posted one.
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap().as_deref(), Some("rt0-new"));
        assert!(!std::fs::read_to_string(dir.join("accounts.json")).unwrap().contains("rt0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_redirect_is_a_bodyless_303_to_pavii_tech_with_the_outcome() {
        for result in ["ok", "cancelled", "error"] {
            assert_eq!(
                redirect_reply(result),
                format!("HTTP/1.1 303 See Other\r\nLocation: https://www.pavii.tech/login/?client=hyperox-desktop&result={result}\r\nContent-Length: 0\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")
            );
        }
    }

    #[test]
    fn the_outcome_word_is_ok_cancelled_or_error() {
        assert_eq!(result_word(&Err("cancelled".into())), "cancelled");
        for e in ["timeout", "network: offline", "rejected: USER_DISABLED", "secret: x"] {
            assert_eq!(result_word(&Err(e.into())), "error", "{e}");
        }
    }

    #[test]
    fn sign_in_errors_are_stable_and_store_nothing() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("errors");
        let wait = Duration::from_secs(20);
        let session = |port, state: String| {
            post(port, "/callback", &format!("state={state}&refresh_token=rt"));
        };
        let (r, _) = run_sign_in(&dir, &|_| Err(Failure::Network("offline".into())), wait, session);
        assert_eq!(r.unwrap_err(), "network: offline");
        let (r, _) = run_sign_in(&dir, &|_| Err(Failure::Rejected("USER_DISABLED".into())), wait, session);
        assert_eq!(r.unwrap_err(), "rejected: USER_DISABLED");
        let (r, _) = run_sign_in(&dir, &exchange_ok("u1"), wait, |port, state| {
            let page = post(port, "/callback", &format!("state={state}&error=cancelled"));
            assert!(page.contains("303") && page.contains("result=cancelled\r\nContent-Length: 0\r\n"), "{page}");
        });
        assert_eq!(r.unwrap_err(), "cancelled");
        let (r, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_millis(200), |_, _| {});
        assert_eq!(r.unwrap_err(), "timeout");
        // A uid that differs from securetoken's user_id is refused.
        let mismatch = |rt: &str| {
            Ok::<_, Failure>(Exchanged { id_token: jwt(&good_payload("u1")), refresh_token: rt.into(), user_id: "u2".into(), email: None })
        };
        let (r, _) = run_sign_in(&dir, &mismatch, wait, session);
        assert_eq!(r.unwrap_err(), "rejected: account mismatch");
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_sign_in_stops_a_pending_sign_in_even_if_the_browser_posts_later() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("cancel");
        let result = sign_in_in(&dir, |_| cancel_sign_in(), &exchange_ok("u1"), Duration::from_secs(20));
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_link_is_the_opened_one_while_waiting_and_gone_after_every_ending() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(SIGN_IN_WAIT, Duration::from_secs(900), "15 minutes");
        assert_eq!(sign_in_link(), None, "nothing is waiting");
        let dir = scratch("link-endings");
        let offline = |_: &str| Err(Failure::Network("offline".into()));
        let rejected = |_: &str| Err(Failure::Rejected("USER_DISABLED".into()));
        let ok = exchange_ok("u1");
        let session = "refresh_token=rt";
        let long = Duration::from_secs(20);
        let cases: [(&str, Exchange, Duration, Option<&'static str>); 6] = [
            ("ok", &ok, long, Some(session)),
            ("network: offline", &offline, long, Some(session)),
            ("rejected: USER_DISABLED", &rejected, long, Some(session)),
            ("cancelled", &ok, long, Some("error=cancelled")),
            ("timeout", &ok, Duration::from_millis(200), None),
            // The browser thread cancels: the link is gone at once, before the wait has ended.
            ("cancelled", &ok, long, None),
        ];
        let mut links = Vec::new();
        for (want, exchange, wait, body) in cases {
            let (result, url) = run_sign_in(&dir, exchange, wait, move |port, state| {
                let link = sign_in_link().expect("a link while waiting");
                assert_eq!((url_part(&link, "port"), url_part(&link, "state")), (port.to_string(), state.clone()));
                match body {
                    Some(body) => {
                        post(port, "/callback", &format!("state={state}&{body}"));
                    }
                    None if wait == Duration::from_secs(20) => {
                        cancel_sign_in();
                        assert_eq!(sign_in_link(), None, "cancelled: no link");
                    }
                    None => {}
                }
            });
            assert_eq!(result.map_or_else(|e| e, |_| "ok".into()), want);
            assert_eq!(sign_in_link(), None, "{want}: no link after it");
            assert!(!links.contains(&url), "every attempt has its own link");
            links.push(url);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_attempt_that_ends_last_leaves_the_newer_link() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (a, b) = (scratch("overlap-a"), scratch("overlap-b"));
        let (tx, rx) = mpsc::channel::<String>();
        let (exchanging_tx, exchanging) = mpsc::channel::<()>();
        let (release, released) = mpsc::channel::<()>();
        std::thread::scope(|s| {
            let (tx1, a) = (tx.clone(), &a);
            let one = s.spawn(move || {
                // Held in the token exchange, where a cancel is only seen afterwards.
                let slow = |rt: &str| {
                    exchanging_tx.send(()).unwrap();
                    let _ = released.recv_timeout(Duration::from_secs(20));
                    exchange_ok("u1")(rt)
                };
                sign_in_in(a, |url| tx1.send(url.to_string()).unwrap(), &slow, Duration::from_secs(20))
            });
            let first_url = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_eq!(sign_in_link().as_ref(), Some(&first_url));
            let (port, state) = (url_part(&first_url, "port").parse().unwrap(), url_part(&first_url, "state"));
            let browser = s.spawn(move || post(port, "/callback", &format!("state={state}&refresh_token=rt")));
            exchanging.recv_timeout(Duration::from_secs(10)).unwrap();
            let b = &b;
            let two = s.spawn(move || sign_in_in(b, |url| tx.send(url.to_string()).unwrap(), &exchange_ok("u2"), Duration::from_secs(20)));
            let second_url = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_ne!(first_url, second_url);
            assert_eq!(sign_in_link().as_ref(), Some(&second_url), "the newer link, while both run");
            release.send(()).unwrap();
            assert_eq!(one.join().unwrap(), Err("cancelled".to_string()));
            assert!(!browser.join().unwrap().contains("result=ok"));
            assert_eq!(sign_in_link().as_ref(), Some(&second_url), "the older one ending does not clear it");
            cancel_sign_in();
            assert_eq!(sign_in_link(), None);
            assert_eq!(two.join().unwrap(), Err("cancelled".to_string()));
        });
        assert_eq!((load(&a), load(&b)), (Store::default(), Store::default()));
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_cancel_before_the_sign_in_has_started_keeps_the_browser_shut() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // Cancel, Skip or a closed window, then a newer attempt: each comes before the older one's thread runs.
        for overtake in [cancel_sign_in as fn(), || drop(begin_sign_in())] {
            let attempt = begin_sign_in();
            overtake();
            assert_eq!(attempt.run(|_| panic!("the browser was opened")), Err("cancelled".to_string()));
            assert_eq!(sign_in_link(), None);
        }
    }

    #[test]
    fn an_older_attempt_that_is_ready_late_does_not_take_the_newer_link() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (Attempt(older), Attempt(newer)) = (begin_sign_in(), begin_sign_in());
        assert!(publish(newer, "new"));
        assert!(!publish(older, "old"));
        assert_eq!(sign_in_link().as_deref(), Some("new"));
        cancel_sign_in();
        assert!(!publish(newer, "new"), "nor does a cancelled one publish");
        assert_eq!(sign_in_link(), None);
    }

    #[test]
    fn every_sign_in_ending_is_one_fixed_word_whatever_the_error_text_holds() {
        assert_eq!(outcome(&Ok::<(), String>(())), "ok");
        let secret = "ada@example.test https://www.pavii.tech/login/?client=hyperox-desktop&port=50123&state=abc C:\\Users\\Ada";
        for (error, want) in [
            ("cancelled".to_string(), "cancelled"),
            ("timeout".into(), "timeout"),
            ("network: curl: (6) Could not resolve host".into(), "network"),
            (format!("network: {secret}"), "network"),
            ("network:".into(), "network"),
            ("rejected: USER_DISABLED".into(), "rejected"),
            ("rejected: account mismatch".into(), "rejected"),
            (format!("rejected: {secret}"), "rejected"),
            ("listener: unusable port".into(), "listener"),
            (format!("listener: {secret}"), "listener"),
            (format!("secret: {secret}"), "storage"),
            ("accounts: No space left on device".into(), "storage"),
            // Unknown, empty, mixed case, a prefix that is not one, very long.
            (String::new(), "other"),
            (" ".into(), "other"),
            ("Cancelled".into(), "other"),
            ("cancelled by ada@example.test".into(), "other"),
            ("TIMEOUT".into(), "other"),
            ("Network: offline".into(), "other"),
            ("network offline".into(), "other"),
            (" network: offline".into(), "other"),
            (secret.into(), "other"),
            ("x".repeat(1 << 20), "other"),
            (format!("network: {}", "x".repeat(1 << 20)), "network"),
        ] {
            assert_eq!(outcome(&Err::<(), _>(error.clone())), want, "{:.80}", error);
        }
    }

    // The analytics queue belongs to the analytics module's own tests (they check that nothing is kept with sharing
    // off or the terms not agreed), so the one call that feeds it is read here.
    #[test]
    fn a_sign_in_queues_one_result_event_with_only_the_word() {
        let source = include_str!("auth.rs").split("#[cfg(test)]").next().unwrap();
        assert_eq!(source.matches("analytics::").count(), 1, "one event, in one place");
        let body = &source[source.find("pub fn sign_in(").expect("sign_in")..];
        let body = &body[..body.find("\n}").expect("its end")];
        assert!(body.contains(r#"crate::analytics::event("signin_result", serde_json::json!({ "result": outcome(&done) }));"#), "{body}");
        assert!(!body.contains("return") && !body.contains('?'), "no way out before the event: {body}");
    }

    #[test]
    fn form_values_are_decoded_once_with_plus_as_a_space_and_2b_as_a_plus() {
        let s = "st-1_x";
        let session = |t: &str| -> Result<Form, &'static str> { Ok(Form::Session { refresh_token: t.into() }) };
        assert_eq!(parse_form("state=st-1_x&refresh_token=a%2Bb%2bc+d", s), session("a+b+c d"));
        assert_eq!(parse_form("state=st-1_x&refresh_token=%252B", s), session("%2B"), "decoded once only");
        assert_eq!(parse_form("state=st-1_x&refresh_token=%C3%A9", s), session("\u{e9}"));
        assert_eq!(parse_form("state=st-1_x&refresh_token=r%2", s), session("r%2"), "a cut-off escape is kept");
        // Encoded keys and an encoded state still match.
        assert_eq!(parse_form("%73tate=st%2D1%5Fx&refresh%5Ftoken=r", s), session("r"));
        // An empty token beside a cancel is a cancel; a token beside an error is neither.
        assert_eq!(parse_form("state=st-1_x&refresh_token=&error=cancelled", s), Ok(Form::Cancelled));
        assert_eq!(parse_form("state=st-1_x&refresh_token=rt&error=cancelled", s), Err("incomplete"));
        // A repeated field: the last one counts.
        assert_eq!(parse_form("state=st-1_x&state=nope&refresh_token=r", s), Err("wrong state"));
        assert_eq!(parse_form("state=nope&state=st-1_x&refresh_token=r", s), session("r"));
    }

    #[test]
    fn verify_refuses_another_project_another_user_and_a_uid_unsafe_for_paths() {
        fn answer(payload: serde_json::Value, user_id: String) -> impl Fn(&str) -> Result<Exchanged, Failure> {
            let id_token = jwt(&payload);
            move |rt: &str| Ok(Exchanged { id_token: id_token.clone(), refresh_token: rt.to_string(), user_id: user_id.clone(), email: None })
        }
        let mut other_project = good_payload("u1");
        other_project["aud"] = "pavii-ai2".into();
        let mut no_aud = good_payload("u1");
        no_aud.as_object_mut().unwrap().remove("aud");
        let mut aud_list = good_payload("u1");
        aud_list["aud"] = serde_json::json!([PROJECT_ID]);
        for payload in [other_project, no_aud, aud_list] {
            let err = verify("rt", &answer(payload.clone(), "u1".into())).err().unwrap();
            assert!(err.starts_with("rejected: "), "{payload}: {err}");
        }
        // securetoken says 200 but for a different user than the token.
        assert_eq!(verify("rt", &answer(good_payload("u1"), "u2".into())).err().unwrap(), "rejected: account mismatch");
        // Both agree on a uid that could leave a folder: still refused.
        for uid in ["../x", "..\\x", "a/b", "C:\\x", "u 1", ""] {
            let err = verify("rt", &answer(good_payload(uid), uid.into())).err().unwrap();
            assert!(err.starts_with("rejected: "), "{uid:?}: {err}");
        }
        // 128 characters is the longest uid.
        let longest = "a".repeat(128);
        let (claims, token) = verify("rt", &answer(good_payload(&longest), longest.clone())).unwrap();
        assert_eq!((claims.uid.len(), token.as_str()), (128, "rt"));
        let too_long = "a".repeat(129);
        assert_eq!(verify("rt", &answer(good_payload(&too_long), too_long.clone())).err().unwrap(), "rejected: account mismatch");
        // A 200 answer with an empty refresh token is not a session.
        let empty = "{\"id_token\":\"i\",\"refresh_token\":\"\",\"user_id\":\"u\"}\n200";
        assert!(matches!(parse_exchange(empty), Err(Failure::Network(_))));
    }

    #[test]
    fn accounts_json_ignores_unknown_fields_and_an_entry_without_last_verified_needs_sign_in() {
        let dir = scratch("json-shape");
        std::fs::create_dir_all(&dir).unwrap();
        let want = Store { current: Some("u1".into()), accounts: vec![entry("u1", 7)] };
        let extra = r#"{"current":"u1","future":1,"accounts":[{"uid":"u1","provider":"google.com","name":null,"email":null,"picture":null,"last_verified":7,"plan":"pro"}]}"#;
        std::fs::write(dir.join("accounts.json"), extra).unwrap();
        assert_eq!(load(&dir), want, "unknown fields are ignored");
        let minimal = r#"{"current":"u1","accounts":[{"uid":"u1","provider":"google.com","last_verified":7}]}"#;
        std::fs::write(dir.join("accounts.json"), minimal).unwrap();
        assert_eq!(load(&dir), want, "missing name, email and picture are none");
        let no_time = r#"{"current":"u1","accounts":[{"uid":"u1","provider":"google.com","last_verified":7},{"uid":"u2","provider":"github.com"}]}"#;
        std::fs::write(dir.join("accounts.json"), no_time).unwrap();
        // Spec change (AUTH-A1 fix pass): the entry stays, with last_verified 0, and so do the others.
        let loaded = load(&dir);
        let u2 = Entry { provider: "github.com".into(), ..entry("u2", 0) };
        assert_eq!(loaded.accounts, vec![entry("u1", 7), u2]);
        assert_eq!(current_in(&dir, 7).map(|a| a.uid), Some("u1".into()));
        switch_in(&dir, "u2").unwrap();
        assert_eq!(current_in(&dir, GRACE_SECS + 1), None, "last_verified 0 is long out of grace");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_drops_bad_entries_one_by_one_and_current_must_name_a_kept_account() {
        let dir = scratch("json-bad");
        std::fs::create_dir_all(&dir).unwrap();
        let text = r#"{"current":"../x","accounts":[
            {"uid":"../x","provider":"p","last_verified":1},
            {"uid":"","provider":"p","last_verified":1},
            {"provider":"p","last_verified":1},
            {"uid":"u1","last_verified":1},
            {"uid":"u2","provider":"p","last_verified":"soon"},
            {"uid":"ok_1-A","provider":"p","last_verified":5}]}"#;
        std::fs::write(dir.join("accounts.json"), text).unwrap();
        let loaded = load(&dir);
        assert_eq!(loaded.accounts.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["ok_1-A"]);
        assert_eq!(loaded.current, None);
        let long = "a".repeat(129);
        let text = format!(r#"{{"current":"{long}","accounts":[{{"uid":"{long}","provider":"p"}}]}}"#);
        std::fs::write(dir.join("accounts.json"), text).unwrap();
        assert_eq!(load(&dir), Store::default());
        for not_json in ["", "[]", "null", "{\"accounts\":3}"] {
            std::fs::write(dir.join("accounts.json"), not_json).unwrap();
            assert_eq!(load(&dir), Store::default(), "{not_json:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_last_check_in_the_future_counts_as_now_so_grace_ends_30_days_after_the_correction() {
        let dir = scratch("future");
        save(&dir, &Store { current: Some("u1".into()), accounts: vec![entry("u1", 1_000_000_000_000)] }).unwrap();
        assert!(current_in(&dir, 5000).is_some());
        assert_eq!(load(&dir).accounts[0].last_verified, 5000, "the clamp is saved");
        assert!(current_in(&dir, 5000 + GRACE_SECS).is_some());
        assert!(current_in(&dir, 5001 + GRACE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_uid_unsafe_for_paths_in_accounts_json_is_never_used_as_a_path() {
        let dir = scratch("traversal");
        std::fs::create_dir_all(dir.join("x")).unwrap();
        std::fs::write(dir.join("x").join("keep"), "x").unwrap();
        std::fs::create_dir_all(dir.join("profiles")).unwrap();
        let bad = ["../x", "..\\x"];
        save(&dir, &Store { current: Some(bad[0].into()), accounts: bad.iter().map(|u| entry(u, 100)).collect() }).unwrap();
        for uid in bad {
            assert!(remove_in(&dir, uid).is_err(), "{uid:?}");
            assert!(sign_out_in(&dir, uid).is_err(), "{uid:?}");
        }
        let asked = std::cell::Cell::new(0);
        refresh_all_in(
            &dir,
            &|_| {
                asked.set(asked.get() + 1);
                Err(Failure::Network("offline".into()))
            },
            200,
        );
        assert_eq!(asked.get(), 0, "no token is looked up for such a uid");
        assert!(dir.join("x").join("keep").exists(), "nothing outside profiles/ is touched");
        assert!(!dir.join("secrets").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_an_account_without_a_profile_folder_and_signing_out_another_keep_the_rest() {
        let dir = scratch("no-profile");
        for uid in ["u1", "u2", "u3"] {
            store_session(&dir, &decode_claims(&jwt(&good_payload(uid))).unwrap(), uid, 100).unwrap();
        }
        assert_eq!(load(&dir).current.as_deref(), Some("u3"));
        // Signing out an account that is not current leaves the current one.
        sign_out_in(&dir, "u1").unwrap();
        assert_eq!(load(&dir).current.as_deref(), Some("u3"));
        // No profiles folder at all: remove still works and the next account becomes current.
        assert!(!dir.join("profiles").exists());
        remove_in(&dir, "u3").unwrap();
        assert_eq!(load(&dir).current.as_deref(), Some("u2"));
        // A well-formed uid that was never signed in: nothing to do.
        remove_in(&dir, "never-signed-in").unwrap();
        assert_eq!(load(&dir).accounts.iter().map(|e| e.uid.as_str()).collect::<Vec<_>>(), ["u2"]);
        assert_eq!(crate::secret::get(&dir, "account.u2").unwrap().as_deref(), Some("u2"));
        assert_eq!(crate::secret::get(&dir, "account.u3").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_grace_window_survives_extreme_clocks_and_a_refresh_with_a_clock_set_back() {
        assert!(within_grace(0, GRACE_SECS));
        assert!(!within_grace(0, GRACE_SECS + 1));
        assert!(!within_grace(0, u64::MAX));
        assert!(within_grace(u64::MAX, 0), "no overflow when the last check is in the future");
        let dir = scratch("clock-back");
        store_session(&dir, &decode_claims(&jwt(&good_payload("u1"))).unwrap(), "t1", 10_000).unwrap();
        refresh_all_in(&dir, &exchange_ok("u1"), 500);
        assert_eq!(load(&dir).accounts[0].last_verified, 500, "the check time is the clock's, even if earlier");
        assert!(current_in(&dir, 500 + GRACE_SECS).is_some());
        assert!(current_in(&dir, 501 + GRACE_SECS).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_secret_store_failure_during_sign_in_stores_no_account() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("no-secret");
        std::fs::create_dir_all(&dir).unwrap();
        // `secrets` is a file, so the store cannot be written.
        std::fs::write(dir.join("secrets"), "not a folder").unwrap();
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(20), |port, state| {
            let page = post(port, "/callback", &format!("state={state}&refresh_token=rt0"));
            assert!(page.contains("303") && page.contains("result=error") && !page.contains("result=ok"), "{page}");
        });
        let err = result.unwrap_err();
        assert!(err.starts_with("secret: "), "{err}");
        assert!(!dir.join("accounts.json").exists(), "no half-written account");
        assert_eq!(current_in(&dir, now()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_guessed_or_altered_state_from_another_local_process_is_refused_and_nothing_is_stored() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("guess");
        let never = |_: &str| -> Result<Exchanged, Failure> { panic!("a refused callback is never exchanged") };
        let (result, _) = run_sign_in(&dir, &never, Duration::from_secs(20), |port, state| {
            let guessed = new_state();
            assert_eq!(guessed.len(), state.len());
            assert_ne!(guessed, state);
            let mut bodies = vec![
                format!("state={guessed}&refresh_token=evil"),
                format!("state={}&refresh_token=evil", &state[..42]),
                format!("state={state}x&refresh_token=evil"),
                format!("state=%20{state}&refresh_token=evil"),
                format!("state={state}&state={guessed}&refresh_token=evil"),
                format!("state={guessed}&error=cancelled"),
            ];
            let upper = state.to_ascii_uppercase();
            if upper != state {
                bodies.push(format!("state={upper}&refresh_token=evil"));
            }
            for body in bodies {
                let page = post(port, "/callback", &body);
                assert!(page.contains("400") && !page.contains("signed in") && !page.contains("cancelled"), "{body}: {page}");
            }
            // The state in a GET query counts for nothing.
            let mut get = TcpStream::connect(("127.0.0.1", port)).unwrap();
            get.write_all(format!("GET /callback?state={state}&refresh_token=evil HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
            let mut page = String::new();
            let _ = get.read_to_string(&mut page);
            assert!(page.contains("404"), "{page}");
            // The real page ends it.
            post(port, "/callback", &format!("state={state}&error=cancelled"));
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        assert_eq!(load(&dir), Store::default());
        assert!(!dir.join("secrets").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_huge_header_a_bad_length_or_a_silent_client_is_let_go_and_the_real_callback_still_lands() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("slow");
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(60), |port, state| {
            let answered_soon = |mut s: TcpStream| {
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let start = Instant::now();
                let mut reply = String::new();
                let _ = s.read_to_string(&mut reply);
                assert!(start.elapsed() < Duration::from_secs(9), "the listener held the connection: {reply}");
                reply
            };
            // A header that never ends is cut off past MAX_HEAD.
            let mut big = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let _ = big.write_all(format!("POST /callback HTTP/1.1\r\nX-Pad: {}", "a".repeat(MAX_HEAD * 2)).as_bytes());
            let reply = answered_soon(big);
            assert!(reply.is_empty() || reply.contains("400"), "{reply}");
            // A length that is not a number.
            let mut bad = TcpStream::connect(("127.0.0.1", port)).unwrap();
            bad.write_all(b"POST /callback HTTP/1.1\r\nContent-Length: lots\r\n\r\n").unwrap();
            assert!(answered_soon(bad).contains("400"));
            // A client that connects and says nothing is dropped after the read timeout.
            let silent = TcpStream::connect(("127.0.0.1", port)).unwrap();
            assert!(answered_soon(silent).contains("400"));
            // A body shorter than its length, then silence: dropped too.
            let mut short = TcpStream::connect(("127.0.0.1", port)).unwrap();
            short.write_all(b"POST /callback HTTP/1.1\r\nContent-Length: 100\r\n\r\nstate=").unwrap();
            assert!(answered_soon(short).contains("400"));
            let ok = post(port, "/callback", &format!("state={state}&refresh_token=rt0"));
            assert!(ok.contains("303") && ok.contains("result=ok"), "{ok}");
        });
        assert_eq!(result.unwrap().uid, "u1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_sign_in_cancels_the_first_and_nothing_is_stored_for_it() {
        // Spec change (AUTH-A1 fix pass): one sign-in at a time; the newer one wins.
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let (a, b) = (scratch("twice-a"), scratch("twice-b"));
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let (first, second) = std::thread::scope(|s| {
            let tx1 = tx.clone();
            let a = &a;
            let one = s.spawn(move || {
                let exchange = exchange_ok("u1");
                sign_in_in(a, |url| tx1.send(url.to_string()).unwrap(), &exchange, Duration::from_secs(20))
            });
            let first_url = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            let b = &b;
            let two = s.spawn(move || {
                let exchange = exchange_ok("u2");
                sign_in_in(b, |url| tx.send(url.to_string()).unwrap(), &exchange, Duration::from_secs(20))
            });
            let second_url = rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert_ne!(url_part(&first_url, "port"), url_part(&second_url, "port"));
            assert_ne!(url_part(&first_url, "state"), url_part(&second_url, "state"));
            // The first is over at once; the second still takes its callback.
            let first = one.join().unwrap();
            let (port, state) = (url_part(&second_url, "port").parse().unwrap(), url_part(&second_url, "state"));
            let ok = post(port, "/callback", &format!("state={state}&refresh_token=rt"));
            assert!(ok.contains("303") && ok.contains("result=ok"), "{ok}");
            (first, two.join().unwrap())
        });
        assert_eq!(first, Err("cancelled".to_string()));
        assert_eq!(second.unwrap().uid, "u2");
        assert_eq!(load(&a), Store::default());
        assert_eq!(load(&b).accounts.len(), 1);
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn a_slow_client_never_blocks_the_real_callback() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("slowloris");
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(60), |port, state| {
            // Several clients that start a request and then stall (one drips a byte at a time).
            let mut stalled: Vec<TcpStream> = (0..4).map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap()).collect();
            stalled[0].write_all(b"POST /callback HTTP/1.1\r\nContent-Length: 100\r\n\r\nstate=").unwrap();
            stalled[1].write_all(b"POST /call").unwrap();
            let start = Instant::now();
            let ok = post(port, "/callback", &format!("state={state}&refresh_token=rt0"));
            assert!(ok.contains("303") && ok.contains("result=ok"), "{ok}");
            assert!(start.elapsed() < Duration::from_secs(3), "the real callback waited {:?}", start.elapsed());
            stalled.clear();
        });
        assert_eq!(result.unwrap().uid, "u1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_and_timeout_work_while_a_slow_client_holds_a_connection() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("slow-cancel");
        let start = Instant::now();
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(60), |port, _| {
            let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
            slow.write_all(b"POST /callback HTTP/1.1\r\nContent-Length: 100\r\n\r\nstate=").unwrap();
            std::thread::sleep(Duration::from_millis(300));
            cancel_sign_in();
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        let start = Instant::now();
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_millis(400), |port, _| {
            let mut slow = TcpStream::connect(("127.0.0.1", port)).unwrap();
            slow.write_all(b"POST /callback HTTP/1.1\r\nContent-Length: 100\r\n\r\nstate=").unwrap();
            std::thread::sleep(Duration::from_millis(600));
        });
        assert_eq!(result.unwrap_err(), "timeout");
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A client that connects and sends nothing.
    fn silent(port: u16) -> TcpStream {
        TcpStream::connect(("127.0.0.1", port)).unwrap()
    }

    /// True if the other side closes `stream` within `wait`.
    fn closed_within(stream: &mut TcpStream, wait: Duration) -> bool {
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        stream.set_read_timeout(Some(wait)).unwrap();
        !matches!(stream.read(&mut [0; 512]), Err(e) if matches!(e.kind(), WouldBlock | TimedOut))
    }

    #[test]
    fn with_every_place_taken_by_silent_clients_only_the_oldest_makes_room_for_the_real_callback() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("full");
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(20), |port, state| {
            let (soon, short) = (Duration::from_secs(2), Duration::from_millis(150));
            let start = Instant::now();
            let mut clients: Vec<TcpStream> = (0..MAX_CONNS).map(|_| silent(port)).collect();
            assert!(!closed_within(&mut clients[0], short), "{MAX_CONNS} fit");
            clients.push(silent(port));
            assert!(closed_within(&mut clients[0], soon), "one more closes the oldest");
            assert!(!closed_within(&mut clients[1], short), "and only that one");
            let ok = post(port, "/callback", &format!("state={state}&refresh_token=rt0"));
            assert!(ok.contains("303") && ok.contains("result=ok"), "{ok}");
            assert!(closed_within(&mut clients[1], soon), "the callback took the place of the next oldest");
            assert!(!closed_within(&mut clients[2], short));
            assert!(start.elapsed() < CONN_DEADLINE, "nobody was let go for being slow");
        });
        assert_eq!(result.unwrap().uid, "u1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_and_timeout_work_with_more_silent_clients_than_places() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("full-end");
        for (want, wait) in [("cancelled", Duration::from_secs(20)), ("timeout", Duration::from_millis(500))] {
            // The clients stay connected until the sign-in has ended.
            let (tx, rx) = mpsc::channel();
            let start = Instant::now();
            let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), wait, move |port, _| {
                tx.send((0..MAX_CONNS + 8).map(|_| silent(port)).collect::<Vec<_>>()).unwrap();
                if want == "cancelled" {
                    std::thread::sleep(Duration::from_millis(200));
                    cancel_sign_in();
                }
            });
            assert_eq!(result, Err(want.to_string()));
            assert!(start.elapsed() < Duration::from_secs(3), "{want}: {:?}", start.elapsed());
            drop(rx);
        }
        assert_eq!(load(&dir), Store::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const ENDED: &str = "This sign-in has ended. Start it again in Hyper-0x ADE.";

    #[test]
    fn an_ended_sign_in_keeps_its_port_and_tells_a_late_tab_while_a_new_one_works() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("ended");
        let long = Duration::from_secs(20);
        let mut old: Vec<(u16, String)> = Vec::new();
        for (want, wait, body) in [("cancelled", long, "error=cancelled"), ("cancelled", long, ""), ("timeout", Duration::from_millis(200), ""), ("ok", long, "refresh_token=rt")] {
            let start = Instant::now();
            let (result, url) = run_sign_in(&dir, &exchange_ok("u1"), wait, move |port, state| {
                if !body.is_empty() {
                    post(port, "/callback", &format!("state={state}&{body}"));
                } else if want == "cancelled" {
                    cancel_sign_in();
                }
            });
            assert!(start.elapsed() < Duration::from_secs(3), "{want}: {:?}", start.elapsed());
            assert_eq!(result.map_or_else(|e| e, |_| "ok".into()), want);
            let (port, state) = (url_part(&url, "port").parse::<u16>().unwrap(), url_part(&url, "state"));
            assert!(old.iter().all(|(other, _)| *other != port), "a port of its own");
            old.push((port, state));
            let before = load(&dir);
            for (port, state) in &old {
                assert!(TcpListener::bind(("127.0.0.1", *port)).is_err(), "{want}: the port is still held");
                let late = post(*port, "/callback", &format!("state={state}&refresh_token=late"));
                assert!(late.starts_with("HTTP/1.1 410 Gone\r\n") && late.contains(ENDED), "{want}: {late}");
            }
            assert_eq!(load(&dir), before, "{want}: a late answer changes nothing");
            assert_eq!(sign_in_link(), None);
        }
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap().as_deref(), Some("rt-new"));
        // Silent clients do not keep the message from a late tab either.
        let _clients: Vec<TcpStream> = (0..MAX_CONNS).map(|_| silent(old[0].0)).collect();
        let start = Instant::now();
        assert!(post(old[0].0, "/", "").contains(ENDED));
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_answer_during_the_check_of_the_first_is_told_the_sign_in_has_ended() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("second-answer");
        let link = std::cell::RefCell::new(String::new());
        let checked = std::cell::RefCell::new(Vec::new());
        let answer = |url: &str, token: &str| {
            let body = format!("state={}&refresh_token={token}", url_part(url, "state"));
            post(url_part(url, "port").parse().unwrap(), "/callback", &body)
        };
        let exchange = |token: &str| {
            checked.borrow_mut().push(token.to_string());
            let late = answer(&link.borrow(), "late");
            assert!(late.starts_with("HTTP/1.1 410 Gone\r\n") && late.contains(ENDED), "{late}");
            exchange_ok("u1")(token)
        };
        let open = |url: &str| {
            *link.borrow_mut() = url.to_string();
            let url = url.to_string();
            std::thread::spawn(move || answer(&url, "first"));
        };
        let result = sign_in_in(&dir, open, &exchange, Duration::from_secs(20));
        assert_eq!(result.unwrap().uid, "u1");
        assert_eq!(*checked.borrow(), ["first"]);
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap().as_deref(), Some("first-new"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tab_connected_before_the_time_limit_that_answers_after_it_is_told_the_sign_in_has_ended() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("late-tab");
        let (tx, rx) = mpsc::channel();
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_millis(300), move |port, state| {
            let mut tab = silent(port);
            std::thread::sleep(Duration::from_millis(900));
            let body = format!("state={state}&refresh_token=late");
            let _ = write!(tab, "POST /callback HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let mut reply = String::new();
            let _ = tab.read_to_string(&mut reply);
            tx.send(reply).unwrap();
        });
        assert_eq!(result, Err("timeout".to_string()));
        assert_eq!(load(&dir), Store::default());
        let reply = rx.recv().unwrap();
        assert!(reply.starts_with("HTTP/1.1 410 Gone\r\n") && reply.contains(ENDED), "{reply:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn many_attempts_in_a_row_each_get_a_port_and_the_last_one_signs_in() {
        // Every ended attempt keeps its port: in a process of its own, away from the other tests' open files.
        const ALONE: &str = "H0X_ADE_TEST_MANY_SIGN_INS";
        if std::env::var_os(ALONE).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "auth::tests::many_attempts_in_a_row_each_get_a_port_and_the_last_one_signs_in", "--nocapture"])
                .env(ALONE, "1")
                .output()
                .unwrap();
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("many");
        let mut ports = std::collections::HashSet::new();
        for n in 0..60 {
            let port = std::cell::Cell::new(0u16);
            let open = |url: &str| {
                port.set(url_part(url, "port").parse().unwrap());
                cancel_sign_in();
            };
            let result = sign_in_in(&dir, open, &exchange_ok("u1"), Duration::from_secs(20));
            assert_eq!(result, Err("cancelled".to_string()), "attempt {n}");
            assert!(ports.insert(port.get()), "attempt {n} has a port of its own");
        }
        let (result, _) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(20), |port, state| {
            post(port, "/callback", &format!("state={state}&refresh_token=rt"));
        });
        assert_eq!(result.unwrap().uid, "u1");
        for port in ports {
            assert!(post(port, "/callback", "").contains(ENDED), "{port}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_marker_path_that_is_a_directory_counts_as_done_and_nothing_panics() {
        let dir = scratch("marker-is-dir");
        std::fs::create_dir_all(dir.join(MARKER)).unwrap();
        std::fs::write(dir.join(MARKER).join("keep"), "x").unwrap();
        assert!(!screen_needed_in(&dir), "a directory at the marker path counts as done");
        // Skipping again, healing and signing in all leave it alone without a panic.
        let _ = write_marker(&dir);
        heal_marker_in(&dir);
        save(&dir, &Store { current: None, accounts: vec![entry("old", 1)] }).unwrap();
        heal_marker_in(&dir);
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        let account = store_session(&dir, &claims, "t1", 100).expect("a marker that cannot be written never fails the sign-in");
        assert_eq!(account.uid, "u1");
        assert_eq!(current_in(&dir, 100).map(|a| a.uid).as_deref(), Some("u1"));
        assert!(!screen_needed_in(&dir));
        assert!(dir.join(MARKER).is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_or_garbage_marker_file_counts_as_done_and_is_left_as_it_is() {
        let contents: [&[u8]; 5] = [b"", b"0", b"false", b"\0\xff\xfe not utf-8 \x80", b"{\"done\": false}"];
        for (i, body) in contents.into_iter().enumerate() {
            let dir = scratch(&format!("marker-garbage-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(MARKER), body).unwrap();
            assert!(!screen_needed_in(&dir), "{body:?}");
            // An upgrader's heal does not rewrite a marker that is already there.
            save(&dir, &Store { current: Some("u1".into()), accounts: vec![entry("u1", 1)] }).unwrap();
            heal_marker_in(&dir);
            assert_eq!(std::fs::read(dir.join(MARKER)).unwrap(), body, "{body:?}");
            assert!(!screen_needed_in(&dir), "{body:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn skipping_twice_keeps_one_marker_and_leaves_no_temporary_files() {
        let dir = scratch("marker-twice");
        assert!(screen_needed_in(&dir));
        write_marker(&dir).unwrap();
        write_marker(&dir).unwrap();
        assert!(!screen_needed_in(&dir));
        assert_eq!(std::fs::read_to_string(dir.join(MARKER)).unwrap(), "1");
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, [MARKER], "{names:?}");
        // Skipping after a sign-in is fine too.
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        write_marker(&dir).unwrap();
        assert!(!screen_needed_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heal_with_a_damaged_or_empty_accounts_file_writes_no_marker_and_does_not_panic() {
        let bodies = [
            "",
            "{not json",
            "null",
            "[]",
            "\"accounts\"",
            r#"{"accounts":"u1"}"#,
            r#"{"accounts":{"0":{"uid":"u1","provider":"google.com"}}}"#,
            r#"{"current":"u1","accounts":[]}"#,
            r#"{"current":"u1","accounts":[{"uid":"../evil","provider":"google.com"},{"uid":"u1"},{"provider":"google.com"},null,7]}"#,
        ];
        for (i, body) in bodies.iter().enumerate() {
            let dir = scratch(&format!("heal-damaged-{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("accounts.json"), body).unwrap();
            heal_marker_in(&dir);
            assert!(screen_needed_in(&dir), "{body}");
            assert!(!dir.join(MARKER).exists(), "{body}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        // accounts.json is a folder: unreadable, so nothing to heal.
        let dir = scratch("heal-damaged-dir");
        std::fs::create_dir_all(dir.join("accounts.json")).unwrap();
        heal_marker_in(&dir);
        assert!(screen_needed_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        // One good entry among bad ones is a saved account: healed.
        let dir = scratch("heal-damaged-mixed");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("accounts.json"), r#"{"current":"nobody","accounts":[{"uid":"../evil","provider":"x"},{"uid":"u1","provider":"google.com"}]}"#).unwrap();
        heal_marker_in(&dir);
        assert!(!screen_needed_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn heal_leaves_a_marker_that_is_already_there_even_with_a_damaged_accounts_file() {
        let dir = scratch("heal-present");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MARKER), "skipped").unwrap();
        for body in ["{not json", r#"{"current":null,"accounts":[{"uid":"u1","provider":"google.com"}]}"#] {
            std::fs::write(dir.join("accounts.json"), body).unwrap();
            heal_marker_in(&dir);
            assert!(!screen_needed_in(&dir), "{body}");
            assert_eq!(std::fs::read_to_string(dir.join(MARKER)).unwrap(), "skipped", "{body}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_screen_check_racing_refresh_all_never_panics_and_keeps_the_marker() {
        let dir = scratch("marker-race");
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        let claims = decode_claims(&jwt(&good_payload("u2"))).unwrap();
        store_session(&dir, &claims, "t2", 100).unwrap();
        let dir = &dir;
        std::thread::scope(|s| {
            let checks = s.spawn(move || {
                for _ in 0..300 {
                    assert!(!screen_needed_in(dir));
                    heal_marker_in(dir);
                }
            });
            let refresh = s.spawn(move || {
                for round in 0..20u64 {
                    refresh_all_in(dir, &|_| Err(Failure::Network("offline".into())), 200 + round);
                    refresh_all_in(dir, &exchange_ok("u1"), 300 + round);
                }
                // A definitive rejection drops every account.
                refresh_all_in(dir, &|_| Err(Failure::Rejected("USER_DISABLED".into())), 999);
            });
            checks.join().unwrap();
            refresh.join().unwrap();
        });
        assert!(load(dir).accounts.is_empty());
        assert!(!screen_needed_in(dir), "losing every account never brings the screen back");
        assert_eq!(std::fs::read_to_string(dir.join(MARKER)).unwrap(), "1");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_marker_works_under_a_windows_style_roaming_app_home_with_a_space_and_an_accent() {
        let base = scratch("winhome");
        // Like C:\Users\Ana López\AppData\Roaming\h0x-ade (a drive colon cannot be a folder name).
        let home = base.join("C").join("Users").join("Ana López").join("AppData").join("Roaming").join("h0x-ade");
        assert!(screen_needed_in(&home));
        heal_marker_in(&home); // nothing saved, and the folder does not even exist yet
        assert!(screen_needed_in(&home) && !home.exists());
        // Skip creates the whole path.
        write_marker(&home).unwrap();
        assert!(!screen_needed_in(&home));
        assert_eq!(std::fs::read_to_string(home.join(MARKER)).unwrap(), "1");
        assert!(home.join(MARKER).to_string_lossy().contains("Ana López"));
        // A sign-in then sign-out there keeps it; an upgrader there gets healed.
        let other = base.join("C").join("Users").join("Ana López").join("AppData").join("Roaming").join("h0x-ade upgrade");
        save(&other, &Store { current: Some("u1".into()), accounts: vec![entry("u1", 1)] }).unwrap();
        heal_marker_in(&other);
        assert!(!screen_needed_in(&other));
        let claims = decode_claims(&jwt(&good_payload("u1"))).unwrap();
        store_session(&home, &claims, "t1", 100).unwrap();
        sign_out_in(&home, "u1").unwrap();
        assert!(!screen_needed_in(&home));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_sign_in_that_lands_after_cancel_then_skip_stores_nothing_and_the_skip_holds() {
        let _g = SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let dir = scratch("late-landing");
        let (result, url) = run_sign_in(&dir, &exchange_ok("u1"), Duration::from_secs(20), |_, _| {
            std::thread::sleep(Duration::from_millis(200));
            cancel_sign_in();
        });
        assert_eq!(result.unwrap_err(), "cancelled");
        // The person then skips.
        write_marker(&dir).unwrap();
        // The browser finishes late: the listener is gone, or it refuses; nothing is stored.
        let (port, state): (u16, String) = (url_part(&url, "port").parse().unwrap(), url_part(&url, "state"));
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let body = format!("state={state}&refresh_token=late");
            let req = format!("POST /callback HTTP/1.1\r\nHost: x\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            let _ = s.write_all(req.as_bytes());
            let mut page = String::new();
            let _ = s.read_to_string(&mut page);
            assert!(!page.contains("result=ok"), "{page}");
        }
        assert_eq!(load(&dir), Store::default());
        assert_eq!(current_in(&dir, now()), None);
        assert!(!dir.join("secrets").exists());
        assert!(!screen_needed_in(&dir), "the skip still holds");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the test `name` again in a process of its own: what is told to the person is process-wide. True in that process.
    fn in_own_process(name: &str) -> bool {
        const CHILD: &str = "H0X_TEST_AUTH_OWN_HOME";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = scratch(&format!("home-{name}"));
        std::fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("auth::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    fn signed_in_with(dir: &Path, uid: &str) -> Result<Account, String> {
        store_session(dir, &decode_claims(&jwt(&good_payload(uid))).unwrap(), &format!("token-{uid}"), 100)
    }

    #[test]
    fn an_accounts_file_that_cannot_be_read_stops_every_change_and_stays_as_it_is() {
        if !in_own_process("an_accounts_file_that_cannot_be_read_stops_every_change_and_stays_as_it_is") {
            return;
        }
        let dir = scratch("unreadable");
        for uid in ["u1", "u2"] {
            signed_in_with(&dir, uid).unwrap();
            std::fs::create_dir_all(dir.join("profiles").join(uid)).unwrap();
        }
        let file = dir.join("accounts.json");
        let before = std::fs::read(&file).unwrap();
        {
            let _held = crate::persist::Held::unreadable(&file);
            for (what, done) in [
                ("sign in", signed_in_with(&dir, "u3").map(|_| ())),
                ("switch", switch_in(&dir, "u1")),
                ("sign out", sign_out_in(&dir, "u1")),
                ("remove", remove_in(&dir, "u2")),
            ] {
                let why = done.expect_err(what);
                assert!(why.contains(&file.display().to_string()) && why.contains("nothing was changed"), "{what}: {why}");
            }
            assert!(crate::mods::take_troubles().is_empty(), "each of these answers with the reason itself");
            refresh_all_in(&dir, &|_| panic!("no session is re-checked"), 5000);
            let told = crate::mods::take_troubles();
            assert!(told.len() == 1 && told[0].1.contains(&file.display().to_string()), "{told:?}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(crate::secret::get(&dir, "account.u3").unwrap(), None, "no token of a sign-in that failed");
        for uid in ["u1", "u2"] {
            assert_eq!(crate::secret::get(&dir, &secret_name(uid)).unwrap(), Some(format!("token-{uid}")));
            assert!(dir.join("profiles").join(uid).is_dir());
        }
        assert!(std::fs::read_dir(&dir).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().contains("damaged")), "it is not damaged");
        sign_out_in(&dir, "u1").unwrap();
        assert_eq!(load(&dir).accounts.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_in_place_of_the_accounts_file_stops_a_change_too() {
        let dir = scratch("accounts-folder");
        std::fs::create_dir_all(dir.join("accounts.json/inside")).unwrap();
        assert!(signed_in_with(&dir, "u1").is_err());
        assert!(sign_out_in(&dir, "u1").is_err());
        assert!(dir.join("accounts.json/inside").is_dir());
        assert_eq!(crate::secret::get(&dir, "account.u1").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_accounts_file_is_put_aside_whole_and_told_whatever_the_change_is() {
        if !in_own_process("a_damaged_accounts_file_is_put_aside_whole_and_told_whatever_the_change_is") {
            return;
        }
        let dir = scratch("damaged");
        signed_in_with(&dir, "u1").unwrap();
        let file = dir.join("accounts.json");
        let good = std::fs::read(&file).unwrap();
        let mut bom = b"\xef\xbb\xbf".to_vec();
        bom.extend(&good);
        let bad = [Vec::new(), good[..good.len() / 2].to_vec(), vec![0; 40], b"\xff\xfe{}".to_vec(), bom, b"null".to_vec(), b"[]".to_vec(), br#"{"accounts":{}}"#.to_vec()];
        for (i, bad) in bad.iter().enumerate() {
            std::fs::write(&file, bad).unwrap();
            assert_eq!(current_in(&dir, 100), None);
            assert_eq!(&std::fs::read(&file).unwrap(), bad, "only showing the accounts changes nothing");
            match i % 4 {
                0 => drop(signed_in_with(&dir, "u2").unwrap()),
                1 => sign_out_in(&dir, "u9").unwrap(),
                2 => remove_in(&dir, "u9").unwrap(),
                _ => refresh_all_in(&dir, &|_| panic!("there is none to re-check"), 5000),
            }
            let aside: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("accounts.json.damaged-")).collect();
            assert_eq!(aside.len(), 1, "case {i}: {aside:?}");
            assert_eq!(&std::fs::read(&aside[0]).unwrap(), bad, "case {i}");
            let told = crate::mods::take_troubles();
            assert!(told.len() == 1 && told[0].1.contains(&aside[0].display().to_string()), "case {i}: {told:?}");
            assert_eq!(load(&dir).accounts.len(), usize::from(i % 4 == 0), "case {i}");
            std::fs::remove_file(&aside[0]).unwrap();
        }
        // Two in the same second: neither replaces the other.
        for bad in ["first", "second"] {
            std::fs::write(&file, bad).unwrap();
            sign_out_in(&dir, "u9").unwrap();
        }
        let mut kept: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.file_name().unwrap().to_string_lossy().contains("damaged-")).map(|p| std::fs::read_to_string(p).unwrap()).collect();
        kept.sort();
        assert_eq!(kept, ["first", "second"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_accounts_file_is_simply_empty() {
        if !in_own_process("a_missing_accounts_file_is_simply_empty") {
            return;
        }
        let dir = scratch("missing");
        refresh_all_in(&dir, &|_| panic!("there is none to re-check"), 5000);
        sign_out_in(&dir, "u1").unwrap();
        remove_in(&dir, "u1").unwrap();
        assert_eq!(switch_in(&dir, "u1").unwrap_err(), "unknown account");
        assert!(!dir.join("accounts.json").exists());
        assert!(crate::mods::take_troubles().is_empty());
        signed_in_with(&dir, "u1").unwrap();
        assert_eq!(load(&dir).current.as_deref(), Some("u1"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod lookup_tests {
    use super::*;

    fn jwt(email: Option<&str>) -> String {
        let mut p = serde_json::json!({"aud": PROJECT_ID, "user_id": "u1", "firebase": {"sign_in_provider": "google.com"}});
        if let Some(e) = email {
            p["email"] = e.into();
        }
        format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(p.to_string()))
    }

    #[test]
    fn lookup_reads_the_email_from_provider_info_or_the_user() {
        let only_info = r#"{"users":[{"localId":"u1","providerUserInfo":[{"providerId":"google.com","email":"a@x.test"}]}]}"#;
        assert_eq!(parse_lookup(only_info, "google.com").as_deref(), Some("a@x.test"));
        let top = r#"{"users":[{"email":"top@x.test","providerUserInfo":[{"providerId":"google.com","email":"a@x.test"}]}]}"#;
        assert_eq!(parse_lookup(top, "github.com").as_deref(), Some("top@x.test"));
        let multi = r#"{"users":[{"providerUserInfo":[{"providerId":"github.com","email":"g@x.test"},{"providerId":"google.com","email":"a@x.test"}]}]}"#;
        assert_eq!(parse_lookup(multi, "google.com").as_deref(), Some("a@x.test"));
        assert_eq!(parse_lookup(multi, "password").as_deref(), Some("g@x.test"));
    }

    #[test]
    fn lookup_without_an_email_or_with_bad_answers_is_none() {
        for body in [
            r#"{"users":[{"localId":"u1","providerUserInfo":[{"providerId":"google.com"}]}]}"#,
            r#"{"users":[]}"#,
            r#"{}"#,
            r#"{"users":[{"email":"","providerUserInfo":[{"providerId":"google.com","email":""}]}]}"#,
            r#"{"error":{"message":"INVALID_ID_TOKEN"}}"#,
            "not json",
            "",
        ] {
            assert_eq!(parse_lookup(body, "google.com"), None, "{body}");
        }
    }

    fn exchange(email: Option<&'static str>, token_email: Option<&'static str>) -> impl Fn(&str) -> Result<Exchanged, Failure> {
        move |rt| {
            Ok(Exchanged {
                id_token: jwt(token_email),
                refresh_token: rt.into(),
                user_id: "u1".into(),
                email: email.map(str::to_string),
            })
        }
    }

    #[test]
    fn refresh_fills_the_email_from_the_lookup_and_keeps_the_stored_one_when_it_fails() {
        let dir = std::env::temp_dir().join(format!("h0x-auth-lookup-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let claims = decode_claims(&jwt(None)).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        assert_eq!(load(&dir).accounts[0].email, None);
        refresh_all_in(&dir, &exchange(Some("found@x.test"), None), 200);
        assert_eq!(load(&dir).accounts[0].email.as_deref(), Some("found@x.test"));
        // The lookup failed this time: the stored email stays.
        refresh_all_in(&dir, &exchange(None, None), 300);
        assert_eq!(load(&dir).accounts[0].email.as_deref(), Some("found@x.test"));
        // A claim in the token wins over the lookup.
        refresh_all_in(&dir, &exchange(Some("found@x.test"), Some("claim@x.test")), 400);
        assert_eq!(load(&dir).accounts[0].email.as_deref(), Some("claim@x.test"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_takes_the_lookup_email_only_when_the_token_has_none() {
        let (claims, _) = verify("rt", &exchange(Some("found@x.test"), None)).unwrap();
        assert_eq!(claims.email.as_deref(), Some("found@x.test"));
        let (claims, _) = verify("rt", &exchange(Some("found@x.test"), Some("claim@x.test"))).unwrap();
        assert_eq!(claims.email.as_deref(), Some("claim@x.test"));
        let (claims, _) = verify("rt", &exchange(None, None)).unwrap();
        assert_eq!(claims.email, None);
    }

    #[test]
    fn lookup_keeps_a_unicode_or_very_long_email_whole() {
        for email in ["\u{e1}na.l\u{f3}pez@ex\u{e4}mple.test", "\u{7528}\u{6237}@\u{4f8b}\u{5b50}.\u{6d4b}\u{8bd5}", "ana+tag@x.test"] {
            let body = serde_json::json!({"users":[{"providerUserInfo":[{"providerId":"google.com","email":email}]}]}).to_string();
            assert_eq!(parse_lookup(&body, "google.com").as_deref(), Some(email), "{body}");
            // The same text sent with JSON escapes.
            let escaped = format!(r#"{{"users":[{{"email":"{}"}}]}}"#, email.chars().map(|c| format!("\\u{:04x}", c as u32)).collect::<String>());
            assert_eq!(parse_lookup(&escaped, "github.com").as_deref(), Some(email), "{escaped}");
        }
        let long = format!("{}@{}.test", "a".repeat(10_000), "b".repeat(5_000));
        let body = serde_json::json!({"users":[{"email":long}]}).to_string();
        assert_eq!(parse_lookup(&body, "google.com"), Some(long));
    }

    #[test]
    fn lookup_with_odd_shapes_falls_back_or_is_none_and_never_panics() {
        let some = |body: &str, provider: &str, want: &str| assert_eq!(parse_lookup(body, provider).as_deref(), Some(want), "{body}");
        // providerUserInfo is not an array: only the user's own email counts.
        some(r#"{"users":[{"email":"top@x.test","providerUserInfo":{"providerId":"google.com","email":"a@x.test"}}]}"#, "google.com", "top@x.test");
        some(r#"{"users":[{"email":"top@x.test","providerUserInfo":"google.com"}]}"#, "google.com", "top@x.test");
        some(r#"{"users":[{"email":"top@x.test","providerUserInfo":null}]}"#, "google.com", "top@x.test");
        // Odd entries are passed over; a number email is no email.
        some(
            r#"{"users":[{"email":7,"providerUserInfo":[null,1,"x",[],{"providerId":"google.com","email":5},{"providerId":7,"email":"late@x.test"}]}]}"#,
            "google.com",
            "late@x.test",
        );
        for body in [
            r#"{"users":[{"providerUserInfo":{"providerId":"google.com","email":"a@x.test"}}]}"#,
            r#"{"users":[{"providerUserInfo":"a@x.test"}]}"#,
            r#"{"users":{"0":{"email":"a@x.test"}}}"#,
            r#"{"users":"a@x.test"}"#,
            r#"{"users":null}"#,
            r#"{"users":[null]}"#,
            r#"{"users":[42]}"#,
            r#"{"users":["a@x.test"]}"#,
            r#"{"users":[{"email":null}]}"#,
            r#"{"users":[{"email":["a@x.test"]}]}"#,
            r#"{"users":[{}, {"email":"second@x.test"}]}"#,
            r#"[{"users":[{"email":"a@x.test"}]}]"#,
            "null",
            "42",
            "\"a@x.test\"",
            "{\"users\":[{\"email\":\"a@x.test\"}",
        ] {
            assert_eq!(parse_lookup(body, "google.com"), None, "{body}");
        }
        assert_eq!(parse_lookup(r#"{"users":[{"email":"a@x.test"}]}"#, ""), Some("a@x.test".into()));
    }

    #[test]
    fn refresh_keeps_the_stored_email_when_the_lookup_errors_and_a_token_email_wins_later() {
        let dir = std::env::temp_dir().join(format!("h0x-auth-lookup-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let claims = decode_claims(&jwt(Some("first@x.test"))).unwrap();
        store_session(&dir, &claims, "t1", 100).unwrap();
        let email = || load(&dir).accounts[0].email.clone();
        assert_eq!(email().as_deref(), Some("first@x.test"));
        // Offline: nothing changes.
        refresh_all_in(&dir, &|_| Err(Failure::Network("offline".into())), 200);
        assert_eq!(email().as_deref(), Some("first@x.test"));
        // No claim and the lookup failed: the stored email stays.
        refresh_all_in(&dir, &exchange(None, None), 300);
        assert_eq!(email().as_deref(), Some("first@x.test"));
        assert_eq!(load(&dir).accounts[0].last_verified, 300);
        // A lookup that works replaces it.
        refresh_all_in(&dir, &exchange(Some("looked@x.test"), None), 400);
        assert_eq!(email().as_deref(), Some("looked@x.test"));
        // The token gains an email: it wins over the lookup, and is kept after a failed lookup.
        refresh_all_in(&dir, &exchange(Some("looked@x.test"), Some("claim@x.test")), 500);
        assert_eq!(email().as_deref(), Some("claim@x.test"));
        refresh_all_in(&dir, &exchange(None, None), 600);
        assert_eq!(email().as_deref(), Some("claim@x.test"));
        refresh_all_in(&dir, &exchange(None, Some("new-claim@x.test")), 700);
        assert_eq!(email().as_deref(), Some("new-claim@x.test"));
        // An unusable token (another user) changes nothing.
        let other = |rt: &str| Ok::<_, Failure>(Exchanged { id_token: jwt(Some("evil@x.test")), refresh_token: rt.into(), user_id: "u9".into(), email: Some("evil@x.test".into()) });
        refresh_all_in(&dir, &other, 800);
        assert_eq!(email().as_deref(), Some("new-claim@x.test"));
        assert_eq!(load(&dir).accounts[0].last_verified, 700);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
