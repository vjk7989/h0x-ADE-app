//! `h0x-ade do <command> [--arg value ... | json]`, `h0x-ade ls`, `h0x-ade commands`
//! and `h0x-ade status`: drive a running window from a shell (agents, tests)
//! over `$H0X_ADE_HOME/h0x-ade.sock`, one JSON line each way.

use crate::model::Model;
use crate::mods::{self, Request};
use serde_json::{Value, json};
use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

fn socket() -> PathBuf {
    mods::app_dir().join("h0x-ade.sock")
}

/// Serves the socket for this window. A live socket means another window owns this home.
pub fn listen(tx: async_channel::Sender<Request>) {
    let path = socket();
    // The folder is this user's alone before the socket is made in it.
    if let Err(e) = private_home() {
        return tracing::warn!("cannot serve {}: {e}", path.display());
    }
    if UnixStream::connect(&path).is_ok() {
        tracing::warn!("another Hyper-0x ADE is serving {}; `h0x-ade do` goes there", path.display());
        return;
    }
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return tracing::warn!("cannot serve {}: {e}", path.display()),
    };
    // Only this user may drive the window.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(&path);
            return tracing::warn!("cannot restrict {}: {e}", path.display());
        }
    }
    // Only this user (and SYSTEM) may drive the window.
    #[cfg(windows)]
    if let Err(e) = restrict_to_owner(&path) {
        let _ = std::fs::remove_file(&path);
        return tracing::warn!("cannot restrict {}: {e}", path.display());
    }
    let _ = std::thread::Builder::new().name("h0x-ade-control".into()).spawn(move || {
        let open = std::sync::Arc::new(AtomicUsize::new(0));
        for stream in listener.incoming().flatten() {
            let Some(slot) = Slot::take(&open) else { continue };
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _slot = slot;
                serve(stream, tx);
            });
        }
    });
}

/// The app folder, made or narrowed to 0700; on Unix an error unless it is this user's.
fn private_home() -> std::io::Result<()> {
    let _dir = mods::ensure_app_dir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: getuid has no preconditions and cannot fail.
        if std::fs::metadata(&_dir)?.uid() != unsafe { libc::getuid() } {
            return Err(std::io::Error::other("the app folder belongs to another user"));
        }
    }
    Ok(())
}

/// One of the `MAX_CONNECTIONS` places; freed when dropped, even by a panic.
struct Slot(std::sync::Arc<AtomicUsize>);

impl Slot {
    fn take(open: &std::sync::Arc<AtomicUsize>) -> Option<Slot> {
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Slot(open.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The SID of the user running this process, from `whoami /user`: names (and
/// domains) are looked up by icacls and can differ or be spoofed by the environment.
#[cfg(windows)]
fn current_user_sid() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new("whoami").args(["/user", "/fo", "csv", "/nh"]).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    sid_from_whoami(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| "no user SID".to_owned())
}

/// `"DOMAIN\user","S-1-5-21-…"` to the SID.
#[cfg(windows)]
fn sid_from_whoami(csv: &str) -> Option<String> {
    let sid = csv.trim().rsplit(',').next()?.trim_matches('"');
    // S-1-<digits>(-<digits>)+
    let parts = sid.strip_prefix("S-1-")?.split('-');
    let all_digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = parts.collect();
    (parts.len() >= 2 && parts.into_iter().all(all_digits)).then(|| sid.to_owned())
}

/// The ACL of the socket file: this user and SYSTEM only, nothing inherited.
#[cfg(windows)]
fn restrict_to_owner(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let user = current_user_sid()?;
    let icacls = |build: &dyn Fn(&mut std::process::Command)| {
        let mut command = std::process::Command::new("icacls");
        command.arg(path).creation_flags(0x0800_0000);
        build(&mut command);
        let out = command.output().map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stdout).trim().to_owned()) }
    };
    // Start from no explicit entries, then drop the inherited ones and grant the two.
    icacls(&|c| {
        c.arg("/reset");
    })?;
    icacls(&|c| {
        c.args(["/inheritance:r", "/grant:r"]).arg(format!("*{user}:F")).arg("*S-1-5-18:F").args(["/remove:g", "*S-1-5-32-544"]);
    })
}

/// A request is one JSON line; anything longer is not one.
const MAX_LINE: u64 = 64 * 1024;
const MAX_CONNECTIONS: usize = 16;

/// The request line, or why it is refused.
fn read_request(reader: impl BufRead) -> Result<String, String> {
    let mut line = String::new();
    reader.take(MAX_LINE + 1).read_line(&mut line).map_err(|e| format!("bad request: {e}"))?;
    if line.len() as u64 > MAX_LINE {
        return Err(format!("bad request: longer than {MAX_LINE} bytes"));
    }
    Ok(line)
}

/// `read_request` from a socket, which must deliver the whole line within `limit`:
/// a client sending a byte now and then does not keep its place.
fn read_request_within(stream: &UnixStream, limit: Duration) -> Result<String, String> {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Ok(late) = stream.try_clone() {
        let done = done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(limit);
            if !done.load(Ordering::SeqCst) {
                let _ = late.shutdown(std::net::Shutdown::Read);
            }
        });
    }
    let line = read_request(BufReader::new(stream));
    done.store(true, Ordering::SeqCst);
    line
}

fn serve(stream: UnixStream, tx: async_channel::Sender<Request>) {
    let line = match read_request_within(&stream, Duration::from_secs(10)) {
        Ok(line) => line,
        Err(e) => {
            let _ = (&stream).write_all(format!("{}\n", json!({ "error": e })).as_bytes());
            return;
        }
    };
    let reply = match serde_json::from_str::<Value>(&line) {
        Ok(cmd) => {
            let timeout = Duration::from_secs(if cmd.get("shot").is_some() { 30 } else { 5 });
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            let _ = tx.send_blocking(Request::Control { cmd, reply: reply_tx });
            reply_rx.recv_timeout(timeout).unwrap_or_else(|_| json!({ "error": "the window did not answer" }))
        }
        Err(e) => json!({ "error": format!("bad request: {e}") }),
    };
    let _ = (&stream).write_all(format!("{reply}\n").as_bytes());
}

/// One HyperOx per home: a second launch brings the running window to the
/// front and quits. True when one is running (even one too busy to answer:
/// a second window would ring every alert twice).
pub fn raise_running(folder: Option<&str>) -> bool {
    raise_running_at(&socket(), folder)
}

fn raise_running_at(path: &std::path::Path, folder: Option<&str>) -> bool {
    let Ok(mut stream) = UnixStream::connect(path) else { return false };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut ask = json!({ "raise": true });
    if let Some(folder) = folder {
        ask["folder"] = json!(folder);
    }
    if stream.write_all(format!("{ask}\n").as_bytes()).is_ok() {
        let _ = BufReader::new(&stream).read_line(&mut String::new());
    }
    true
}

/// What a start does when `raise_running` found no window.
pub enum Start {
    /// Open the window, keeping the lock (None: this home can't be locked).
    Open(Option<File>),
    Raised,
    Busy,
}

/// `raise_running` misses a window that does not serve its socket yet; a lock in the home does not.
pub fn one_window(folder: Option<&str>) -> Start {
    if let Err(e) = private_home() {
        eprintln!("h0x-ade: cannot lock {}: {e}", mods::app_dir().display());
        return Start::Open(None);
    }
    lock_or_raise(&mods::app_dir().join("h0x-ade.lock"), Duration::from_secs(30), || raise_running(folder))
}

fn lock_or_raise(path: &std::path::Path, patience: Duration, mut raise: impl FnMut() -> bool) -> Start {
    let unlockable = |e: std::io::Error| {
        eprintln!("h0x-ade: cannot lock {}: {e}", path.display());
        Start::Open(None)
    };
    let file = match File::options().write(true).create(true).truncate(false).open(path) {
        Ok(file) => file,
        Err(e) => return unlockable(e),
    };
    let deadline = Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return Start::Open(Some(file)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(e)) => return unlockable(e),
        }
        if raise() {
            return Start::Raised;
        }
        if Instant::now() >= deadline {
            return Start::Busy;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The client side; returns the process exit code.
pub fn client(args: &[String]) -> i32 {
    if args == ["commands"] {
        println!("{}", printable(&crate::commands::listing()));
        return 0;
    }
    let mut cmd = match args {
        [verb, rest @ ..] if verb == "shot" && rest.len() <= 1 => {
            let path = PathBuf::from(rest.first().map(String::as_str).unwrap_or("h0x-shot.png"));
            let path = match std::path::absolute(path) {
                Ok(path) => path,
                Err(e) => return fail(&format!("cannot resolve screenshot path: {e}")),
            };
            if !is_png(&path) {
                return fail("screenshot path must end in .png");
            }
            json!({ "shot": path })
        },
        [verb] if verb == "status" => json!({ "status": true }),
        [verb] if verb == "ls" => json!({ "ls": true }),
        [verb, message] if verb == "feedback" => json!({ "do": "app.feedback", "args": { "message": message, "from": "agent" } }),
        [verb, command, rest @ ..] if verb == "do" => match parse_args(rest) {
            Ok(a) => json!({ "do": command, "args": a }),
            Err(e) => return fail(&e),
        },
        _ => return fail("usage: h0x-ade ls | h0x-ade commands | h0x-ade status | h0x-ade shot [file.png] | h0x-ade do <command> [--arg value ... | json]"),
    };
    // Without a target, a command from inside a terminal is about that terminal's own pane.
    if cmd.get("do").is_some()
        && let Ok(terminal) = std::env::var("H0X_TERMINAL_ID")
        && !terminal.is_empty()
    {
        cmd["caller"] = json!(terminal);
    }
    let mut stream = match UnixStream::connect(socket()) {
        Ok(s) => s,
        Err(_) if args.first().is_some_and(|v| v == "feedback") => {
            let body = crate::feedback::draft(&args[1], "", 0, "agent", "other");
            println!("{}", printable(&body));
            eprintln!("Hyper-0x ADE must be open to review and send this feedback. Nothing was sent; core version and layout will reflect the open window.");
            return 1;
        }
        Err(e) => return fail(&format!("no Hyper-0x ADE window at {}: {e}", socket().display())),
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(35)));
    let mut line = String::new();
    if stream.write_all(format!("{cmd}\n").as_bytes()).is_err() || BufReader::new(&stream).read_line(&mut line).is_err() {
        return fail("the window hung up");
    }
    let reply: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    if args.first().is_some_and(|v| v == "shot") {
        if let Some(error) = reply.get("error") {
            return fail(error.as_str().unwrap_or("screenshot failed"));
        }
        let Some(path) = reply.get("path").and_then(Value::as_str) else {
            return fail("the window returned no screenshot path");
        };
        println!("{path}");
    } else {
        println!("{}", printable(&reply));
    }
    if reply.get("error").is_some() { 1 } else { 0 }
}

/// Pretty JSON with U+007F to U+009F escaped too: serde_json leaves them raw, and a terminal may act on them.
fn printable(value: &impl serde::Serialize) -> String {
    let mut out = String::new();
    for c in serde_json::to_string_pretty(value).unwrap_or_default().chars() {
        if ('\u{7f}'..='\u{9f}').contains(&c) {
            out.push_str(&format!("\\u{:04x}", c as u32));
        } else {
            out.push(c);
        }
    }
    out
}

/// Fills the target a command from the terminal `caller` left out with that terminal's own pane,
/// tab or space; an error when it has none here, so what the person looks at is never taken.
pub fn aim_at_caller(model: &Model, name: &str, args: &mut Value, caller: &str) -> Result<(), String> {
    let beside = matches!(args["place"].as_str(), Some("right" | "down"));
    let key = match name {
        "pane.split" | "pane.close" | "pane.zoom" | "pane.swap" | "team.only" | "terminal.show" => "pane",
        "terminal.open" | "terminal.keep" if beside => "pane",
        "terminal.open" | "terminal.keep" | "tab.new" | "agent.new" => "space",
        "tab.close" | "tab.rename" | "tab.settle" | "tab.unsettle" | "space.close" | "space.rename" => "id",
        "terminal.right_click" | "terminal.paste" | "terminal.paste_image" => "terminal",
        _ => return Ok(()),
    };
    if args.get(key).is_some_and(|v| !v.is_null()) {
        return Ok(());
    }
    let own = if key == "terminal" {
        Some(caller.to_owned())
    } else {
        model.pane_of(caller).and_then(|pane| match key {
            "pane" => Some(pane),
            "id" if name.starts_with("tab.") => model.tab_of(&pane).map(|t| t.id.clone()),
            _ => model.space_of(&pane).map(|s| s.id.clone()),
        })
    };
    match own {
        Some(own) => args[key] = json!(own),
        // A new tab takes nothing from anyone: it goes to the shown space.
        None if key == "space" => {}
        None => {
            let hint = if name.starts_with("terminal.") && beside { "use place tab".to_owned() } else { format!("pass {key}") };
            return Err(format!("{name}: your terminal {caller:?} has no pane in this window, so nothing was done; {hint}"));
        }
    }
    Ok(())
}

/// The parameters that are not text; any other value is taken as typed (`--name 1234`).
const NOT_TEXT: &[&str] = &["argv", "props", "layout", "confirmed", "pinned", "on", "choose", "remember", "index", "px", "weight", "lines", "pages"];

/// `--name api --argv '["pi"]'` (numbers, booleans, lists and objects only where the
/// parameter is not text), or one JSON object.
fn parse_args(rest: &[String]) -> Result<Value, String> {
    match rest {
        [] => Ok(Value::Null),
        [raw] if raw.trim_start().starts_with('{') => serde_json::from_str(raw).map_err(|e| format!("args are not JSON: {e}")),
        _ => {
            let mut out = serde_json::Map::new();
            let mut it = rest.iter();
            while let Some(flag) = it.next() {
                let key = flag.strip_prefix("--").ok_or_else(|| format!("expected --<arg>, got {flag:?}"))?;
                let value = it.next().ok_or_else(|| format!("--{key} needs a value"))?;
                let json = NOT_TEXT.contains(&key).then(|| serde_json::from_str::<Value>(value).ok()).flatten();
                let v = json.filter(|v| !v.is_string()).unwrap_or_else(|| Value::String(value.clone()));
                out.insert(key.to_owned(), v);
            }
            Ok(Value::Object(out))
        }
    }
}

/// `shot` writes only `.png` files (any case); the window checks again, as
/// anything this user runs can write to the socket. A `:` in the file name
/// (an NTFS stream) and network paths (`\\server`, `//server`) are refused.
pub fn is_png(path: &std::path::Path) -> bool {
    let text = path.to_string_lossy();
    !text.starts_with(r"\\")
        && !text.starts_with("//")
        && !text.rsplit(['/', '\\']).next().unwrap_or_default().contains(':')
        && path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
}

/// Encode before opening the destination: GPU errors must not truncate a good shot.
pub fn save_shot<C: gpui::AppContext>(
    window: gpui::AnyWindowHandle,
    cx: &mut C,
    path: &std::path::Path,
) -> anyhow::Result<()> {
    let image = window.render_current_to_image(cx)?;
    let mut bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut bytes, image.width(), image.height());
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.write_header()?.write_image_data(image.as_raw())?;
    }
    // A sibling temporary file keeps publication on the same filesystem.
    let temporary = path.with_file_name(format!(".h0x-shot-{}.png", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;
    let result = (|| -> anyhow::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

fn fail(message: &str) -> i32 {
    eprintln!("h0x-ade: {message}");
    2
}

#[cfg(test)]
mod shot_tests {
    use super::is_png;
    use std::path::Path;

    #[test]
    fn a_shot_path_must_end_in_png() {
        assert!(!is_png(Path::new("")), "empty");
        assert!(!is_png(Path::new("a")), "no extension");
        assert!(!is_png(Path::new("a.png.exe")), "png is not the last extension");
        assert!(!is_png(Path::new(".png")), "a dot file named png has no extension");
        assert!(!is_png(Path::new("a.pngx")));
        assert!(is_png(Path::new("a.png")));
        assert!(is_png(Path::new("a.PNG")), "any case");
        assert!(is_png(Path::new("/tmp/shots/a.Png")), "unix dirs");
        assert!(is_png(Path::new(r"C:\Users\Me\My Shots\a.png")), "windows dirs");
        assert!(!is_png(Path::new("shots.png/a")), "a .png directory does not count");
    }

    #[test]
    fn a_shot_path_is_judged_by_its_last_extension_only() {
        assert!(is_png(Path::new(".PNG.png")), "a dot file with a second extension");
        assert!(is_png(Path::new("a.exe.PNG")));
        assert!(is_png(Path::new("C:/Users/Me/shots/a.png")), "windows forward slashes");
        assert!(!is_png(Path::new("a.png.")), "a trailing period is an empty extension");
        assert!(!is_png(Path::new("a.png ")), "a trailing space is part of the extension");
        assert!(!is_png(Path::new("a.png:evil")), "an NTFS stream name is part of the extension");
        assert!(!is_png(Path::new("a.p\u{0}ng")));
        assert!(!is_png(Path::new("a.\u{ff50}ng")), "a fullwidth letter is not png");
    }

    #[test]
    fn a_shot_path_is_never_a_stream_or_a_network_path() {
        assert!(!is_png(Path::new("a.exe:x.png")), "an NTFS stream of a.exe");
        assert!(!is_png(Path::new(r"C:\a\b.exe:x.png")), "a stream inside a folder");
        assert!(!is_png(Path::new(r"\\server\share\a.png")), "UNC");
        assert!(!is_png(Path::new("//server/share/a.png")), "UNC with forward slashes");
        assert!(!is_png(Path::new(r"\\?\UNC\server\share\a.png")), "verbatim UNC");
        assert!(is_png(Path::new(r"C:\a\b.png")), "a drive letter colon is not in the file name");
        assert!(is_png(Path::new("C:/a/b.png")));
        assert!(is_png(Path::new("/a/b.png")), "one leading slash is local");
    }

    #[test]
    fn a_shot_path_at_a_drive_root_or_verbatim_is_judged_the_same_way() {
        assert!(is_png(Path::new(r"C:\a.png")), "a drive root");
        assert!(!is_png(Path::new(r"C:\")), "a drive root itself");
        assert!(!is_png(Path::new("C:a.png")), "drive-relative: the colon is in the file name");
        assert!(!is_png(Path::new(r"\\?\C:\shots\a.png")), "verbatim paths are refused like UNC");
        assert!(!is_png(Path::new(r"\\.\C:\a.png")), "a device path");
        assert!(!is_png(Path::new(r"\\")), "a bare UNC prefix");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_request_line_is_refused() {
        let ok = "{\"status\":true}\n";
        assert_eq!(read_request(ok.as_bytes()).unwrap(), ok);
        let exact = format!("{}\n", "a".repeat(MAX_LINE as usize - 1));
        assert_eq!(read_request(exact.as_bytes()).unwrap().len() as u64, MAX_LINE);
        let big = "a".repeat(MAX_LINE as usize + 10);
        assert!(read_request(big.as_bytes()).unwrap_err().contains("longer"));
        assert!(read_request(format!("{big}\n").as_bytes()).is_err());
        assert_eq!(read_request(&b""[..]).unwrap(), "");
    }

    #[test]
    fn the_line_limit_holds_however_the_bytes_arrive() {
        let max = MAX_LINE as usize;
        // Small buffers: the line reaches read_request in many pieces.
        for capacity in [1, 7, 4096, 65_535, 65_536, 65_537] {
            let read = |bytes: &[u8]| read_request(BufReader::with_capacity(capacity, bytes));
            let exact = format!("{}\n", "a".repeat(max - 1));
            assert_eq!(read(exact.as_bytes()).unwrap(), exact, "{capacity}");
            let over = format!("{}\n", "a".repeat(max));
            assert!(read(over.as_bytes()).unwrap_err().contains("longer"), "{capacity}");
            // No newline at all: exactly the limit is a request, one byte more is not.
            assert_eq!(read("a".repeat(max).as_bytes()).unwrap().len(), max, "{capacity}");
            assert!(read("a".repeat(max + 1).as_bytes()).is_err(), "{capacity}");
            // A two-byte character straddling the limit is refused, not cut in half.
            let straddle = format!("{}\u{e9}\n", "a".repeat(max - 1));
            assert!(read(straddle.as_bytes()).is_err(), "{capacity}");
            // Only the first line is the request.
            assert_eq!(read(b"{}\n{\"quit\":true}\n").unwrap(), "{}\n", "{capacity}");
        }
        // Not UTF-8: refused with the reason.
        assert!(read_request(&b"{\"a\":\"\xff\xfe\"}\n"[..]).unwrap_err().starts_with("bad request"));
        assert_eq!(read_request(&b"\n"[..]).unwrap(), "\n");
    }

    #[test]
    fn the_socket_answers_an_oversized_line_with_an_error_and_forwards_one_at_the_limit() {
        let max = MAX_LINE as usize;
        // `{"pad":"…"}\n` of exactly `len` bytes.
        let line = |len: usize| format!("{{\"pad\":\"{}\"}}\n", "a".repeat(len - 11));
        for (len, forwarded) in [(max, true), (max + 1, false), (max * 4, false)] {
            let (server, client) = UnixStream::pair().unwrap();
            let (tx, rx) = async_channel::unbounded();
            let served = std::thread::spawn(move || serve(server, tx));
            let request = line(len);
            assert_eq!(request.len(), len);
            let writer = std::thread::spawn(move || {
                // In pieces, as a slow client sends it.
                for piece in request.as_bytes().chunks(1000) {
                    if (&client).write_all(piece).is_err() {
                        break;
                    }
                }
                client
            });
            if forwarded {
                let Ok(Request::Control { cmd, reply }) = rx.recv_blocking() else { panic!("{len}: nothing forwarded") };
                assert_eq!(cmd["pad"].as_str().unwrap().len(), len - 11);
                reply.send(json!({ "ok": true })).unwrap();
            }
            served.join().unwrap();
            let client = writer.join().unwrap();
            let mut answer = String::new();
            BufReader::new(&client).read_line(&mut answer).unwrap();
            let answer: Value = serde_json::from_str(&answer).unwrap();
            if forwarded {
                assert_eq!(answer, json!({ "ok": true }));
            } else {
                assert!(answer["error"].as_str().unwrap().contains("longer"), "{len}: {answer}");
                assert!(rx.try_recv().is_err(), "{len}: an oversized line reached the window");
            }
        }
    }

    #[test]
    fn a_silent_client_is_dropped_with_an_error_and_nothing_reaches_the_window() {
        let (server, client) = UnixStream::pair().unwrap();
        let (tx, rx) = async_channel::unbounded();
        let started = std::time::Instant::now();
        // Half a request, then silence (the connection stays open).
        (&client).write_all(b"{\"status\"").unwrap();
        let served = std::thread::spawn(move || serve(server, tx));
        served.join().unwrap();
        let waited = started.elapsed();
        assert!(waited >= Duration::from_secs(9) && waited < Duration::from_secs(30), "{waited:?}");
        let mut answer = String::new();
        BufReader::new(&client).read_line(&mut answer).unwrap();
        assert!(serde_json::from_str::<Value>(&answer).unwrap()["error"].as_str().unwrap().starts_with("bad request"), "{answer}");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_slow_client_loses_its_place_after_the_limit_for_the_whole_line() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-slow-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h0x-ade.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let mut client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        // One byte every 100 ms never ends the line; each read alone is well inside the limit.
        let drip = std::thread::spawn(move || {
            for _ in 0..40 {
                if client.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let started = std::time::Instant::now();
        let result = read_request_within(&server, Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(!result.is_ok_and(|line| line.ends_with('\n')));
        drip.join().unwrap();
        // A prompt client is served.
        let mut client = UnixStream::connect(&path).unwrap();
        let (server, _) = listener.accept().unwrap();
        client.write_all(b"{}\n").unwrap();
        assert_eq!(read_request_within(&server, Duration::from_millis(500)).unwrap(), "{}\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// In a child process with its own app home: `listen` reads `H0X_ADE_HOME`.
    #[test]
    fn the_window_is_served_from_a_private_folder_of_this_user() {
        const CHILD: &str = "H0X_TEST_CONTROL_OWN_HOME";
        let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
            let root = std::env::temp_dir().join(format!("h0x-listen-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "control::tests::the_window_is_served_from_a_private_folder_of_this_user", "--nocapture", "--test-threads=1"])
                .env(CHILD, &root)
                .env("H0X_ADE_HOME", &root)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        };
        let (tx, _rx) = async_channel::unbounded();
        // The folder is missing (with its parent), private, or open to others.
        for (name, made) in [("new/home", None), ("private", Some(0o700)), ("open", Some(0o755)), ("wide", Some(0o777))] {
            let home = root.join(name);
            if let Some(_mode) = made {
                std::fs::create_dir(&home).unwrap();
                #[cfg(unix)]
                std::fs::set_permissions(&home, std::os::unix::fs::PermissionsExt::from_mode(_mode)).unwrap();
            }
            // SAFETY: the child runs this test alone, and the socket threads read no variables.
            unsafe { std::env::set_var("H0X_ADE_HOME", &home) };
            listen(tx.clone());
            assert!(UnixStream::connect(socket()).is_ok(), "{name}: served");
            #[cfg(unix)]
            {
                let mode = |path: &std::path::Path| std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(path).unwrap().permissions()) & 0o777;
                assert_eq!((mode(&home), mode(&socket())), (0o700, 0o600), "{name}");
            }
        }
        // A file where the folder should be: an error, nothing is served and the file stays.
        let file = root.join("file");
        std::fs::write(&file, "mine").unwrap();
        // SAFETY: as above.
        unsafe { std::env::set_var("H0X_ADE_HOME", &file) };
        assert!(private_home().is_err());
        listen(tx.clone());
        assert!(UnixStream::connect(socket()).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
        // /tmp is root's, and anyone may make a file in it.
        #[cfg(unix)]
        {
            // SAFETY: getuid has no preconditions and cannot fail.
            if std::os::unix::fs::MetadataExt::uid(&std::fs::metadata("/tmp").unwrap()) != unsafe { libc::getuid() } {
                // SAFETY: as above.
                unsafe { std::env::set_var("H0X_ADE_HOME", "/tmp") };
                assert_eq!(private_home().unwrap_err().to_string(), "the app folder belongs to another user");
                listen(tx);
                assert!(!socket().exists(), "no socket in another user's folder");
            }
        }
    }

    #[test]
    fn printed_json_escapes_the_upper_control_characters() {
        let name = json!({ "name": "a\u{9b}2Jb\u{7f}" });
        let printed = printable(&name);
        assert!(printed.contains("a\\u009b2Jb\\u007f"), "{printed}");
        assert_eq!(serde_json::from_str::<Value>(&printed).unwrap(), name);
    }

    #[test]
    fn a_connection_place_is_freed_even_when_the_handler_panics() {
        let open = std::sync::Arc::new(AtomicUsize::new(0));
        let slots: Vec<Slot> = (0..MAX_CONNECTIONS).map(|_| Slot::take(&open).unwrap()).collect();
        assert!(Slot::take(&open).is_none());
        assert_eq!(open.load(Ordering::SeqCst), MAX_CONNECTIONS);
        drop(slots);
        assert_eq!(open.load(Ordering::SeqCst), 0);
        let slot = Slot::take(&open).unwrap();
        let panicked = std::thread::spawn(move || {
            let _slot = slot;
            panic!("handler failed");
        })
        .join();
        assert!(panicked.is_err());
        assert_eq!(open.load(Ordering::SeqCst), 0);
        assert!(Slot::take(&open).is_some());
    }

    #[test]
    fn a_second_launch_raises_the_running_window() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-raise-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h0x-ade.sock");
        // Nothing running: this launch opens its own window.
        assert!(!raise_running_at(&path, None));
        // One running: it gets asked to come to the front.
        let listener = UnixListener::bind(&path).unwrap();
        let asked = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            (&stream).write_all(b"{\"ok\":true}\n").unwrap();
            serde_json::from_str::<Value>(&line).unwrap()
        });
        assert!(raise_running_at(&path, None));
        assert_eq!(asked.join().unwrap(), json!({ "raise": true }));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn the_socket_file_is_restricted_to_its_owner_and_a_failed_restriction_is_an_error() {
        // A home with spaces, shell characters and non-ASCII letters, as a person may have.
        let dir = std::env::temp_dir().join(format!("h0x ade & (\u{e9}\u{65e5}) {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("h0x-ade.sock");
        std::fs::write(&path, b"").unwrap();
        restrict_to_owner(&path).unwrap();
        let out = std::process::Command::new("icacls").arg(&path).output().unwrap();
        let acl = String::from_utf8_lossy(&out.stdout).to_lowercase();
        let user = std::env::var("USERNAME").unwrap().to_lowercase();
        let sid = current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        assert_eq!(sid_from_whoami("\"PC\\me\",\"S-1-5-21-1-2-3-1001\"\r\n").as_deref(), Some("S-1-5-21-1-2-3-1001"));
        assert_eq!(sid_from_whoami("ERROR: nothing"), None);
        assert_eq!(sid_from_whoami(""), None);
        assert!(acl.contains(&format!("{user}:(f)")), "{acl}");
        assert!(acl.contains("system:(f)"), "{acl}");
        for other in ["everyone", "users:", "authenticated users", "administrators", "(i)"] {
            assert!(!acl.contains(other), "{other} still has access: {acl}");
        }
        // Nothing to restrict: an error, so listen() serves nothing.
        assert!(restrict_to_owner(&dir.join("missing.sock")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sid_comes_from_odd_whoami_output_and_anything_that_is_not_a_sid_is_refused() {
        for (out, sid) in [
            // With the header row, unquoted, LF only, padded, a localized or odd account name.
            ("\"User Name\",\"SID\"\r\n\"PC\\me\",\"S-1-5-21-1-2-3-1001\"\r\n", "S-1-5-21-1-2-3-1001"),
            ("PC\\me,S-1-5-21-7-1001", "S-1-5-21-7-1001"),
            ("\"PC\\me\",\"S-1-5-21-7-1001\"\n", "S-1-5-21-7-1001"),
            ("  \"PC\\me\",\"S-1-5-21-7-1001\"  \r\n\r\n", "S-1-5-21-7-1001"),
            ("\"BÜRO\\José Müller\",\"S-1-5-21-4-1001\"\r\n", "S-1-5-21-4-1001"),
            ("\"PC\\a,\"\"b\"\"\",\"S-1-5-21-9-1001\"\r\n", "S-1-5-21-9-1001"),
            ("\"NT AUTHORITY\\SYSTEM\",\"S-1-5-18\"", "S-1-5-18"),
        ] {
            assert_eq!(sid_from_whoami(out).as_deref(), Some(sid), "{out:?}");
        }
        // Fails closed: an extra column, a lower-case or star-prefixed SID, anything icacls would read as more
        // than a SID, or no SID at all.
        for out in [
            "\"PC\\me\",\"S-1-5-21-1-1001\",\"extra\"",
            "\"PC\\me\",\"s-1-5-21-1-1001\"",
            "\"PC\\me\",\"*S-1-5-21-1-1001\"",
            "\"PC\\me\",\"S-1-5-21-1-1001:F\"",
            "\"PC\\me\",\"S-1-5-21-1-1001 /grant Everyone\"",
            "\"PC\\me\",\"S-1-5-21-1-1001\t\"x",
            "\"PC\\me\",\"\"",
            "\"PC\\me\"",
            "\"\"",
            ",",
            "\r\n",
            "INFO: Der Benutzer konnte nicht gefunden werden.",
        ] {
            assert_eq!(sid_from_whoami(out), None, "{out:?}");
        }
    }
}

/// A second launch from a shell names its folder to the running window; on
/// Windows too (`uds_windows`).
#[cfg(test)]
mod raise_tests {
    use super::*;

    /// Asks a stand-in window at a fresh socket (`name`) to come to the front with
    /// `folder`; it answers `reply` (None: hangs up without a word). What the launch
    /// returned, and the exact request the window got.
    fn ask(name: &str, folder: Option<&str>, reply: Option<&'static [u8]>) -> (bool, Value) {
        let dir = std::env::temp_dir().join(format!("h0x-rf-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let asked = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            if let Some(reply) = reply {
                (&stream).write_all(reply).unwrap();
            }
            line
        });
        let raised = raise_running_at(&path, folder);
        let line = asked.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1, "one request line: {line:?}");
        (raised, serde_json::from_str(&line).unwrap())
    }

    #[test]
    fn a_launch_with_no_folder_sends_exactly_the_old_raise() {
        let (raised, asked) = ask("none", None, Some(b"{\"ok\":true}\n"));
        assert!(raised);
        assert_eq!(asked, json!({ "raise": true }));
        assert_eq!(asked.to_string(), r#"{"raise":true}"#);
    }

    #[test]
    fn the_launch_folder_reaches_the_window_literally_whatever_it_contains() {
        for folder in [
            r"D:\work\proj",
            r"D:\",
            r"\\server\share\x",
            "/home/me/my proj",
            "/",
            "/tmp/it's \"quoted\" & <tagged>",
            "C:\\caf\u{e9}\\\u{65e5}\u{672c}\\a\tb",
        ] {
            let (raised, asked) = ask("folder", Some(folder), Some(b"{\"ok\":true,\"space\":\"sp1\"}\n"));
            assert!(raised, "{folder}");
            assert_eq!(asked, json!({ "raise": true, "folder": folder }));
            assert_eq!(asked["folder"].as_str(), Some(folder));
        }
        // On the wire, a backslash and a quote are JSON-escaped.
        let (_, asked) = ask("escaped", Some(r#"D:\a "b""#), Some(b"{\"ok\":true}\n"));
        assert!(asked.to_string().contains(r#""folder":"D:\\a \"b\"""#), "{asked}");
    }

    #[test]
    fn an_empty_folder_is_sent_as_given() {
        let (raised, asked) = ask("empty", Some(""), Some(b"{\"ok\":true}\n"));
        assert!(raised);
        assert_eq!(asked, json!({ "raise": true, "folder": "" }));
    }

    #[test]
    fn an_old_window_that_ignores_or_refuses_the_folder_still_counts_as_running() {
        // A window from before launch folders answers as it always did, or not at all.
        for (name, reply) in [
            ("old-ok", Some(&b"{\"ok\":true}\n"[..])),
            ("old-error", Some(&b"{\"error\":\"unknown request\"}\n"[..])),
            ("old-garbage", Some(&b"not json\n"[..])),
            ("old-silent", None),
        ] {
            let (raised, asked) = ask(name, Some(r"D:\proj"), reply);
            assert!(raised, "{name}");
            assert_eq!(asked["raise"], json!(true), "{name}");
        }
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    fn lock_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-lock-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("h0x-ade.lock")
    }

    #[test]
    fn a_second_start_raises_the_first_or_gives_up_and_never_opens() {
        let path = lock_file("held");
        let first = lock_or_raise(&path, Duration::ZERO, || panic!("the lock was free"));
        assert!(matches!(first, Start::Open(Some(_))));
        let mut asked = 0;
        let second = lock_or_raise(&path, Duration::from_secs(10), || {
            asked += 1;
            asked == 3
        });
        assert!(matches!(second, Start::Raised));
        assert_eq!(asked, 3);
        assert!(matches!(lock_or_raise(&path, Duration::ZERO, || false), Start::Busy));
        drop(first);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_waiting_start_takes_over_when_the_lock_is_freed() {
        let path = lock_file("freed");
        let mut first = Some(lock_or_raise(&path, Duration::ZERO, || false));
        let second = lock_or_raise(&path, Duration::from_secs(10), || {
            first.take();
            false
        });
        assert!(matches!(second, Start::Open(Some(_))));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_lock_file_that_cannot_be_made_does_not_stop_the_start() {
        let path = lock_file("unwritable").join("missing").join("h0x-ade.lock");
        assert!(matches!(lock_or_raise(&path, Duration::ZERO, || false), Start::Open(None)));
    }

    const OTHER: &str = "H0X_TEST_LOCK_OTHER";

    /// This test program again, running only `test`, with `OTHER` set to `path`; back once it made `<path>.up`.
    fn other_process(test: &str, path: &std::path::Path) -> std::process::Child {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("control::lock_tests::{test}"), "--test-threads=1"])
            .env(OTHER, path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let since = Instant::now();
        while !path.with_extension("up").exists() {
            assert!(since.elapsed() < Duration::from_secs(20), "{test}: the other process never came up");
            std::thread::sleep(Duration::from_millis(20));
        }
        child
    }

    /// The other process's part: says it is up, then stays until it is killed.
    fn stay(path: &std::path::Path) {
        std::fs::write(path.with_extension("up"), "").unwrap();
        std::thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn of_five_starts_at_once_exactly_one_opens() {
        use std::sync::atomic::AtomicBool;
        for round in 0..10 {
            let path = lock_file(&format!("five-{round}"));
            let (at_once, open) = (std::sync::Barrier::new(5), AtomicBool::new(false));
            let starts: Vec<Start> = std::thread::scope(|s| {
                let start = || {
                    at_once.wait();
                    let start = lock_or_raise(&path, Duration::from_secs(10), || open.load(Ordering::SeqCst));
                    if matches!(start, Start::Open(_)) {
                        open.store(true, Ordering::SeqCst);
                    }
                    start
                };
                let all: Vec<_> = (0..5).map(|_| s.spawn(start)).collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert_eq!(starts.iter().filter(|s| matches!(s, Start::Open(Some(_)))).count(), 1);
            assert_eq!(starts.iter().filter(|s| matches!(s, Start::Raised)).count(), 4);
            drop(starts);
            let _ = std::fs::remove_dir_all(path.parent().unwrap());
        }
    }

    #[test]
    fn a_start_that_gets_no_answer_is_busy_only_after_its_patience() {
        let path = lock_file("patience");
        let _first = lock_or_raise(&path, Duration::ZERO, || false);
        let (since, mut asked) = (Instant::now(), 0);
        let second = lock_or_raise(&path, Duration::from_millis(300), || {
            asked += 1;
            false
        });
        assert!(matches!(second, Start::Busy));
        assert!(since.elapsed() >= Duration::from_millis(300) && since.elapsed() < Duration::from_secs(4));
        assert!(asked >= 2, "it keeps asking: {asked}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_killed_holder_leaves_the_lock_free() {
        if let Some(path) = std::env::var_os(OTHER).map(PathBuf::from) {
            let _held = lock_or_raise(&path, Duration::ZERO, || false);
            assert!(matches!(_held, Start::Open(Some(_))));
            return stay(&path);
        }
        let path = lock_file("killed");
        let mut holder = other_process("a_killed_holder_leaves_the_lock_free", &path);
        let while_held = lock_or_raise(&path, Duration::ZERO, || false);
        holder.kill().unwrap();
        holder.wait().unwrap();
        assert!(matches!(while_held, Start::Busy), "another process holds it");
        assert!(matches!(lock_or_raise(&path, Duration::from_secs(4), || false), Start::Open(Some(_))));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_process_started_under_the_lock_does_not_keep_it() {
        if let Some(path) = std::env::var_os(OTHER).map(PathBuf::from) {
            return stay(&path);
        }
        let path = lock_file("inherited");
        let first = lock_or_raise(&path, Duration::ZERO, || false);
        assert!(matches!(first, Start::Open(Some(_))));
        // As the core and the relaunch helper are: they outlive the window.
        let mut child = other_process("a_process_started_under_the_lock_does_not_keep_it", &path);
        drop(first);
        let next = lock_or_raise(&path, Duration::ZERO, || false);
        let alive = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(alive, "the child ended too early to tell");
        assert!(matches!(next, Start::Open(Some(_))));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// In a child process with its own app home: `one_window` reads `H0X_ADE_HOME`.
    #[test]
    fn one_window_per_home_and_a_home_that_cannot_be_locked_still_opens() {
        let Some(root) = std::env::var_os(OTHER).map(PathBuf::from) else {
            let root = lock_file("homes").parent().unwrap().to_path_buf();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "control::lock_tests::one_window_per_home_and_a_home_that_cannot_be_locked_still_opens", "--nocapture", "--test-threads=1"])
                .env(OTHER, &root)
                .env("H0X_ADE_HOME", &root)
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&root);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        };
        // SAFETY: the child runs this test alone, and its socket thread reads no variables.
        let home = |home: &std::path::Path| unsafe { std::env::set_var("H0X_ADE_HOME", home) };

        // Missing, with its parent: it is made.
        home(&root.join("new").join("a"));
        let first = one_window(None);
        assert!(matches!(first, Start::Open(Some(_))));
        // Its window answers: the next start raises it and hands over its folder.
        let listener = UnixListener::bind(socket()).unwrap();
        let window = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            (&stream).write_all(b"{\"ok\":true}\n").unwrap();
            line
        });
        assert!(matches!(one_window(Some(r"D:\my work\[x]")), Start::Raised));
        let asked: Value = serde_json::from_str(&window.join().unwrap()).unwrap();
        assert_eq!(asked, json!({ "raise": true, "folder": r"D:\my work\[x]" }));
        // Another home has its own window.
        home(&root.join("b"));
        assert!(matches!(one_window(None), Start::Open(Some(_))));

        // A file where the home should be: opens without a lock, and the file stays.
        let file = root.join("file");
        std::fs::write(&file, "mine").unwrap();
        home(&file);
        assert!(matches!(one_window(None), Start::Open(None)));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");

        // A read-only lock file (root on unix may still write it).
        let lock = root.join("b").join("h0x-ade.lock");
        let mut read_only = std::fs::metadata(&lock).unwrap().permissions();
        let writable = read_only.clone();
        read_only.set_readonly(true);
        std::fs::set_permissions(&lock, read_only).unwrap();
        home(&root.join("b"));
        let start = one_window(None);
        std::fs::set_permissions(&lock, writable).unwrap();
        assert!(matches!(start, Start::Open(lock) if lock.is_none() || cfg!(unix)));
    }

    #[test]
    fn typed_values_stay_text_except_where_the_parameter_is_not_text() {
        let args = |typed: &[&str]| parse_args(&typed.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()).unwrap();
        for name in ["1234", "true", "null", "1e3", "[1]", "{}", "\"quoted\"", "", " ", "-5", r"C:\1\true"] {
            assert_eq!(args(&["--name", name]), json!({ "name": name }), "{name:?}");
        }
        assert_eq!(args(&["--task", "42", "--folder", "2024"]), json!({ "task": "42", "folder": "2024" }));
        assert_eq!(args(&["--index", "2", "--confirmed", "true", "--argv", r#"["pi", "1"]"#]), json!({ "index": 2, "confirmed": true, "argv": ["pi", "1"] }));
        // A parameter that is not text, given as text or as nothing.
        assert_eq!(args(&["--index", "two", "--on", "null"]), json!({ "index": "two", "on": null }));
        assert_eq!(args(&[r#"{"name": 1234}"#]), json!({ "name": 1234 }), "one JSON object says its own types");
        assert_eq!(args(&[]), Value::Null);
        assert!(parse_args(&["--name".into()]).unwrap_err().contains("--name needs a value"));
        assert!(parse_args(&["name".into(), "x".into()]).unwrap_err().contains("expected --<arg>"));
    }

    // The window reads each of these with `as_bool`: as text it is no answer at all.
    #[test]
    fn a_yes_or_no_parameter_is_no_text() {
        for flag in ["confirmed", "pinned", "on", "choose", "remember"] {
            assert_eq!(parse_args(&[format!("--{flag}"), "true".into()]).unwrap(), json!({ flag: true }), "--{flag} true");
        }
    }

    /// Two spaces here, one on machine `m`: `t1`..`t3` in panes `p1`..`p3`, `m/t1` in `m/p1`.
    fn callers_model() -> Model {
        use crate::model::Tab;
        let mut model = Model::default();
        model.add_space("sp1", "", "/one", Tab::new("tb1", "", "p1", "t1"));
        model.add_space("sp2", "", "/two", Tab::new("tb2", "", "p2", "t2"));
        model.add_space("m/sp1", "", "/far", Tab::new("m/tb1", "", "m/p1", "m/t1"));
        model
    }

    #[test]
    fn a_command_from_a_terminal_is_for_its_own_pane_tab_and_space() {
        let model = callers_model();
        assert_eq!(model.active.as_deref(), Some("m/sp1"), "another space is shown");
        let aimed = |name: &str, args: Value, caller: &str| {
            let mut args = args;
            aim_at_caller(&model, name, &mut args, caller).map(|()| args)
        };
        for (name, args, want) in [
            ("pane.close", json!(null), json!({"pane": "p1"})),
            ("pane.split", json!({"direction": "right"}), json!({"direction": "right", "pane": "p1"})),
            ("pane.zoom", json!({"pane": null}), json!({"pane": "p1"})),
            ("team.only", json!({}), json!({"pane": "p1"})),
            ("tab.close", json!({"confirmed": true}), json!({"confirmed": true, "id": "tb1"})),
            ("tab.rename", json!({"name": "x"}), json!({"name": "x", "id": "tb1"})),
            ("space.rename", json!({"name": "x"}), json!({"name": "x", "id": "sp1"})),
            ("space.close", json!({}), json!({"id": "sp1"})),
            ("tab.new", json!({}), json!({"space": "sp1"})),
            ("agent.new", json!({"index": 1}), json!({"index": 1, "space": "sp1"})),
            ("terminal.open", json!({}), json!({"space": "sp1"})),
            ("terminal.open", json!({"place": "tab"}), json!({"place": "tab", "space": "sp1"})),
            ("terminal.open", json!({"place": "right"}), json!({"place": "right", "pane": "p1"})),
            ("terminal.keep", json!({"terminal": "t9", "place": "down"}), json!({"terminal": "t9", "place": "down", "pane": "p1"})),
            ("terminal.paste", json!({}), json!({"terminal": "t1"})),
            // Its own target wins, and a command about no place of the caller's stays as typed.
            ("pane.close", json!({"pane": "p2"}), json!({"pane": "p2"})),
            ("tab.close", json!({"id": "tb2"}), json!({"id": "tb2"})),
            ("space.rename", json!({"id": "gone", "name": "x"}), json!({"id": "gone", "name": "x"})),
            ("tab.new", json!({"space": "sp2"}), json!({"space": "sp2"})),
            ("app.zoom_in", json!(null), json!(null)),
            ("terminal.kill", json!({"terminal": "t2"}), json!({"terminal": "t2"})),
        ] {
            assert_eq!(aimed(name, args.clone(), "t1"), Ok(want), "{name} {args}");
        }
        // The same number on another computer is another terminal.
        assert_eq!(aimed("tab.close", json!({}), "m/t1"), Ok(json!({"id": "m/tb1"})));
        assert_eq!(aimed("tab.new", json!({}), "m/t1"), Ok(json!({"space": "m/sp1"})));
        assert_eq!(aimed("pane.close", json!({}), "t2"), Ok(json!({"pane": "p2"})));
    }

    #[test]
    fn a_command_from_a_terminal_without_a_pane_does_nothing_to_another_one() {
        let model = callers_model();
        for caller in ["t9", "m/t9", "other/t1", ""] {
            for (name, args, hint) in [
                ("pane.close", json!({}), "pass pane"),
                ("tab.close", json!({"confirmed": true}), "pass id"),
                ("space.close", json!({"confirmed": true}), "pass id"),
                ("terminal.open", json!({"place": "right"}), "use place tab"),
            ] {
                let mut aimed = args.clone();
                let error = aim_at_caller(&model, name, &mut aimed, caller).unwrap_err();
                assert!(error.starts_with(&format!("{name}: your terminal {caller:?} has no pane")) && error.ends_with(hint), "{error}");
                assert_eq!(aimed, args, "{name}");
            }
            // A new tab takes nothing from anyone.
            let mut args = json!({});
            assert_eq!(aim_at_caller(&model, "tab.new", &mut args, caller), Ok(()));
            assert_eq!(args, json!({}));
            // A target it names is enough.
            assert_eq!(aim_at_caller(&model, "pane.close", &mut json!({"pane": "p2"}), caller), Ok(()));
        }
    }
}
