//! Account secrets (refresh tokens) in the OS secret store, never in a plain file
//! (same design as the core's bridge secrets, ADR-064). Windows: a DPAPI blob in
//! `<app home>/secrets/<name>.dpapi` (current user only). macOS: the login keychain
//! through `security -i`, the secret on stdin. Linux: `secret-tool` (libsecret), the
//! secret on stdin. On macOS and Linux, when the store is unusable (no tool, no keyring,
//! a hung or locked keychain) the secret goes to an owner-only (0600) file in the same folder.
//! Unit tests never touch the real store: on unix they use the owner-only file.

use std::io;
use std::path::{Path, PathBuf};

fn secrets_dir(dir: &Path) -> PathBuf {
    dir.join("secrets")
}

fn check(name: &str) -> io::Result<()> {
    let ok = name.bytes().any(|b| b != b'.') && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if ok { Ok(()) } else { Err(io::Error::other("a secret needs a plain name")) }
}

fn read_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn remove_file(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// The secret `name` under the app home `dir`; `None` when there is none.
pub fn get(dir: &Path, name: &str) -> io::Result<Option<String>> {
    check(name)?;
    let found = imp::get(dir, name);
    #[cfg(unix)]
    {
        if let Ok(Some(value)) = found {
            return Ok(Some(value));
        }
        // A store that is unusable is not "no secret": the owner-only file may hold it.
        return match read_file(&secrets_dir(dir).join(name))? {
            Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| io::Error::other("the stored secret is damaged")),
            None => found,
        };
    }
    #[cfg(windows)]
    found
}

/// Stores `value` as `name`, replacing any earlier one.
pub fn put(dir: &Path, name: &str, value: &str) -> io::Result<()> {
    check(name)?;
    std::fs::create_dir_all(secrets_dir(dir))?;
    #[cfg(unix)]
    {
        if imp::put(dir, name, value).is_ok() {
            return remove_file(&secrets_dir(dir).join(name));
        }
        return put_file(dir, name, value);
    }
    #[cfg(windows)]
    imp::put(dir, name, value)
}

/// Forgets `name`, in the store and in the owner-only file; fine when there was none.
pub fn del(dir: &Path, name: &str) -> io::Result<()> {
    check(name)?;
    let stored = imp::del(dir, name);
    #[cfg(unix)]
    {
        remove_file(&secrets_dir(dir).join(name))?;
    }
    stored
}

/// Whether the keychain read-back proves the write: it must be exactly what was written.
#[cfg(any(target_os = "macos", test))]
fn verified(written: &str, read_back: Option<String>) -> bool {
    read_back.as_deref() == Some(written)
}

/// The owner-only file used when the OS store is unusable.
#[cfg(unix)]
fn put_file(dir: &Path, name: &str, value: &str) -> io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| tracing::warn!("the OS secret store is unusable; account secrets are kept in an owner-only file"));
    let path = secrets_dir(dir).join(name);
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    file.write_all(value.as_bytes())
}

/// How long a `security` / `secret-tool` call may take before it counts as unusable.
#[cfg(any(target_os = "macos", all(unix, not(test))))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Runs `program` with `input` on stdin; its stdout when it exits 0, `Ok(None)` for exit
/// code `not_found`. Errors never carry the output. A tool that outlives [`TIMEOUT`] is killed.
#[cfg(any(target_os = "macos", all(unix, not(test))))]
fn run(program: &str, args: &[&str], input: &[u8], not_found: i32) -> io::Result<Option<Vec<u8>>> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let mut child =
        Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let _ = stdin.write_all(input); // a tool that exits early is judged by its status
    drop(stdin);
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let err_reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stderr.read_to_end(&mut out);
        out
    });
    let deadline = std::time::Instant::now() + TIMEOUT;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(format!("{program} did not answer")));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let stdout = reader.join().unwrap_or_default();
    let stderr = err_reader.join().unwrap_or_default();
    match status.code() {
        // `security -i` exits 0 even when the command it ran failed: it says so on stderr.
        Some(0) if args == ["-i"] && !stderr.iter().all(u8::is_ascii_whitespace) => {
            // Only `security:` lines are logged: they name the failure, not the command.
            let text = String::from_utf8_lossy(&stderr);
            let first = text.lines().next().filter(|l| l.starts_with("security:")).unwrap_or("(no detail)");
            tracing::warn!("{program} -i reported an error: {first}");
            Err(io::Error::other(format!("{program} -i reported an error")))
        }
        Some(0) => Ok(Some(stdout)),
        Some(code) if code == not_found => Ok(None),
        code => Err(io::Error::other(format!("{program} failed ({code:?})"))),
    }
}

#[cfg(any(target_os = "macos", all(unix, not(test))))]
fn text(out: Vec<u8>) -> String {
    String::from_utf8_lossy(&out).trim().to_string()
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(dir: &Path, name: &str) -> PathBuf {
        secrets_dir(dir).join(format!("{name}.dpapi"))
    }

    /// Runs one DPAPI call over `input`; copies the result and frees the system's buffer.
    fn crypt(input: &[u8], protect: bool) -> io::Result<Vec<u8>> {
        let len = u32::try_from(input.len()).map_err(|_| io::Error::other("secret too large"))?;
        let data = CRYPT_INTEGER_BLOB { cbData: len, pbData: input.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        // SAFETY: `data` points at `input` for the call; `out` is filled by the
        // system and released with LocalFree below; the other arguments are optional.
        let ok = unsafe {
            if protect {
                CryptProtectData(
                    &data,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &data,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            }
        };
        if ok == 0 {
            return Err(io::Error::other(if protect {
                "the secret could not be protected for this user"
            } else {
                "the stored secret could not be unprotected (damaged, or saved by another user)"
            }));
        }
        // SAFETY: on success `out` is `cbData` bytes owned by the system.
        let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        // SAFETY: allocated by DPAPI for us; freed once.
        unsafe { LocalFree(out.pbData as _) };
        Ok(bytes)
    }

    pub fn get(dir: &Path, name: &str) -> io::Result<Option<String>> {
        match read_file(&blob(dir, name))? {
            Some(sealed) => String::from_utf8(crypt(&sealed, false)?)
                .map(Some)
                .map_err(|_| io::Error::other("the stored secret is damaged")),
            None => Ok(None),
        }
    }

    pub fn put(dir: &Path, name: &str, value: &str) -> io::Result<()> {
        crate::persist::write_atomic(&blob(dir, name), crypt(value.as_bytes(), true)?)
    }

    pub fn del(dir: &Path, name: &str) -> io::Result<()> {
        remove_file(&blob(dir, name))
    }
}

/// Unit tests: no OS store, so every secret takes the owner-only file path.
#[cfg(all(unix, test))]
mod imp {
    use super::*;

    pub fn get(_: &Path, _: &str) -> io::Result<Option<String>> {
        Ok(None)
    }

    pub fn put(_: &Path, _: &str, _: &str) -> io::Result<()> {
        Err(io::Error::other("no store in tests"))
    }

    pub fn del(_: &Path, _: &str) -> io::Result<()> {
        Ok(())
    }
}

/// The login keychain through `security`; every call names the keychain file.
#[cfg(target_os = "macos")]
mod keychain {
    use super::*;

    const SECURITY: &str = "/usr/bin/security";
    const SERVICE: &str = "h0x-ade";
    /// `security` exit code for "item not found".
    const NOT_FOUND: i32 = 44;

    /// A double-quoted argument for `security -i`.
    fn quote(s: &str) -> String {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    }

    /// The user's login keychain, named on every call so `security` never asks which
    /// one to use. Without the file `security` would wait on a dialog, so that is "unusable".
    #[cfg(not(test))]
    pub fn login() -> io::Result<String> {
        let home = std::env::var_os("HOME").ok_or_else(|| io::Error::other("no HOME"))?;
        let path = Path::new(&home).join("Library/Keychains/login.keychain-db");
        if !path.is_file() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no login keychain"));
        }
        Ok(path.to_string_lossy().into_owned())
    }

    pub fn get(keychain: &str, name: &str) -> io::Result<Option<String>> {
        let args = ["find-generic-password", "-s", SERVICE, "-a", name, "-w", keychain];
        run(SECURITY, &args, b"", NOT_FOUND).map(|found| found.map(text))
    }

    /// Writes, then reads back: `security -i` can fail yet exit 0, and a secret that is
    /// not provably in the keychain must go to the file instead.
    pub fn put(keychain: &str, name: &str, value: &str) -> io::Result<()> {
        // The command, with the secret in it, goes over stdin, never argv.
        let cmd = format!(
            "add-generic-password -U -s {} -a {} -w {} {}\n",
            quote(SERVICE),
            quote(name),
            quote(value),
            quote(keychain)
        );
        let written = run(SECURITY, &["-i"], cmd.as_bytes(), i32::MAX);
        if written.is_ok() && verified(value, get(keychain, name).ok().flatten()) {
            Ok(())
        } else {
            tracing::warn!("the keychain did not keep the secret; falling back to the owner-only file");
            // `get` reads the keychain first: a wrong or stale item must not shadow the file.
            let _ = del(keychain, name);
            Err(io::Error::other("the keychain did not keep the secret"))
        }
    }

    pub fn del(keychain: &str, name: &str) -> io::Result<()> {
        let args = ["delete-generic-password", "-s", SERVICE, "-a", name, keychain];
        run(SECURITY, &args, b"", NOT_FOUND).map(|_| ())
    }
}

#[cfg(all(target_os = "macos", not(test)))]
mod imp {
    use super::*;

    pub fn get(_: &Path, name: &str) -> io::Result<Option<String>> {
        match keychain::login().and_then(|kc| keychain::get(&kc, name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None), // no keychain: nothing was stored
            found => found,
        }
    }

    pub fn put(_: &Path, name: &str, value: &str) -> io::Result<()> {
        keychain::put(&keychain::login()?, name, value)
    }

    pub fn del(_: &Path, name: &str) -> io::Result<()> {
        match keychain::login().and_then(|kc| keychain::del(&kc, name)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    }
}

#[cfg(all(unix, not(target_os = "macos"), not(test)))]
mod imp {
    use super::*;
    /// `secret-tool lookup` and `clear` exit 1 for no match.
    const NOT_FOUND: i32 = 1;

    pub fn get(_: &Path, name: &str) -> io::Result<Option<String>> {
        let args = ["lookup", "service", "h0x-ade", "key", name];
        match run("secret-tool", &args, b"", NOT_FOUND) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None), // no secret-tool: nothing was stored
            found => Ok(found?.map(text)),
        }
    }

    pub fn put(_: &Path, name: &str, value: &str) -> io::Result<()> {
        let args = ["store", "--label=h0x-ade", "service", "h0x-ade", "key", name];
        run("secret-tool", &args, value.as_bytes(), i32::MAX).map(|_| ())
    }

    pub fn del(_: &Path, name: &str) -> io::Result<()> {
        let args = ["clear", "service", "h0x-ade", "key", name];
        match run("secret-tool", &args, b"", NOT_FOUND) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()), // no tool: the file removal is what counts
            done => done.map(|_| ()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-secret-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_secret_round_trips_is_replaced_and_goes() {
        let dir = scratch("round");
        assert_eq!(get(&dir, "account.u1").unwrap(), None);
        put(&dir, "account.u1", "tok-1").unwrap();
        assert_eq!(get(&dir, "account.u1").unwrap().as_deref(), Some("tok-1"));
        put(&dir, "account.u1", "tok-2").unwrap();
        assert_eq!(get(&dir, "account.u1").unwrap().as_deref(), Some("tok-2"));
        del(&dir, "account.u1").unwrap();
        assert_eq!(get(&dir, "account.u1").unwrap(), None);
        del(&dir, "account.u1").unwrap(); // nothing there is fine
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_that_could_leave_the_secrets_folder_are_refused() {
        let dir = scratch("names");
        for name in ["", ".", "..", "...", "../x", "a/b", "a\\b", "a b", "x\0y"] {
            assert!(put(&dir, name, "v").is_err(), "{name:?}");
            assert!(get(&dir, name).is_err(), "{name:?}");
            assert!(del(&dir, name).is_err(), "{name:?}");
        }
        assert!(!dir.exists());
    }

    #[test]
    fn the_stored_secret_is_not_in_plain_text_on_windows_and_owner_only_on_unix() {
        let dir = scratch("form");
        put(&dir, "account.u2", "plain-token-value").unwrap();
        let entries: Vec<_> = std::fs::read_dir(secrets_dir(&dir)).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(entries.len(), 1);
        #[cfg(windows)]
        {
            assert!(entries[0].to_string_lossy().ends_with("account.u2.dpapi"));
            let bytes = std::fs::read(&entries[0]).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("plain-token-value"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&entries[0]).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_counts_only_when_the_read_back_is_identical() {
        assert!(verified("tok", Some("tok".into())));
        assert!(!verified("tok", Some("tok2".into())));
        assert!(!verified("tok", Some(String::new())));
        assert!(!verified("tok", None));
        assert!(verified("", Some(String::new())));
        assert!(!verified("", None));
    }

    /// The real `security` tool against a throwaway keychain (never the login one).
    #[cfg(target_os = "macos")]
    #[test]
    fn the_real_keychain_round_trips_and_a_refused_write_is_an_error() {
        use std::process::Command;
        let dir = scratch("keychain");
        std::fs::create_dir_all(&dir).unwrap();
        let kc = dir.join("t.keychain-db");
        let kc = kc.to_str().unwrap();
        let sec = |args: &[&str]| Command::new("/usr/bin/security").args(args).status().unwrap().success();
        assert!(sec(&["create-keychain", "-p", "pw", kc]));
        assert!(sec(&["unlock-keychain", "-p", "pw", kc]));

        let value = r#"a b "quoted" back\slash 'x'"#;
        let result = (|| {
            keychain::put(kc, "account.t1", value)?;
            assert_eq!(keychain::get(kc, "account.t1")?.as_deref(), Some(value));
            keychain::del(kc, "account.t1")?;
            assert_eq!(keychain::get(kc, "account.t1")?, None);
            io::Result::Ok(())
        })();
        let missing = dir.join("none.keychain-db");
        let refused = keychain::put(missing.to_str().unwrap(), "account.t2", "v");
        sec(&["delete-keychain", kc]);
        let _ = std::fs::remove_dir_all(&dir);
        result.unwrap();
        assert!(refused.is_err(), "a write the keychain refused must not count as stored");
    }

    /// Values a quoting or trimming slip would change. Newline-free on purpose.
    fn tricky_values() -> Vec<(&'static str, String)> {
        let long: String = (0..4096).map(|i| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"[i % 64] as char).collect();
        vec![
            ("unicode", "tök€n-日本-🔑".to_string()),
            ("long", long),
            ("spaces", "  spaced token  ".to_string()),
            ("dollar", "$HOME ${X} $(id)".to_string()),
            ("backtick", "a`id`b".to_string()),
            ("quotes", r#"it's "q" 'x' ""#.to_string()),
            ("backslash-end", r"ends\".to_string()),
            ("backslashes", r#"\\ \" \n \t"#.to_string()),
        ]
    }

    /// On unix the test store always refuses, so this is the `put` -> owner-only file -> `get`
    /// path; on Windows it is DPAPI. Either way the exact value comes back, then is replaced.
    #[test]
    fn tricky_values_round_trip_exactly_and_are_replaced() {
        let dir = scratch("tricky");
        for (tag, value) in tricky_values() {
            let name = format!("account.{tag}");
            put(&dir, &name, &value).unwrap();
            assert_eq!(get(&dir, &name).unwrap().as_deref(), Some(value.as_str()), "{tag}");
            #[cfg(unix)]
            assert_eq!(std::fs::read(secrets_dir(&dir).join(&name)).unwrap(), value.as_bytes(), "{tag}: fallback file");
            let other = format!("{value}-2");
            put(&dir, &name, &other).unwrap();
            assert_eq!(get(&dir, &name).unwrap().as_deref(), Some(other.as_str()), "{tag}: replaced");
            del(&dir, &name).unwrap();
            assert_eq!(get(&dir, &name).unwrap(), None, "{tag}: gone");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The empty value through the fallback (unix only: the fake store refuses every write).
    #[cfg(unix)]
    #[test]
    fn an_empty_value_falls_back_and_reads_back_empty() {
        let dir = scratch("empty");
        put(&dir, "account.e", "").unwrap();
        assert_eq!(get(&dir, "account.e").unwrap().as_deref(), Some(""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verified_is_byte_exact() {
        // `security find-generic-password -w` ends its output with a newline; `get` trims it
        // before `verified` sees it, so an untrimmed read-back must not count.
        assert!(!verified("tok", Some("tok\n".into())));
        // A value that ends in spaces does not survive the trim: it must not count as kept.
        assert!(!verified(" tok ", Some("tok".into())));
        assert!(!verified("tok", Some(" tok".into())));
        assert!(verified("  ", Some("  ".into())));
        assert!(!verified("Tok", Some("tok".into())));
        // Same text, different Unicode normalisation (NFC vs NFD): not the same secret.
        assert!(!verified("\u{e9}", Some("e\u{301}".into())));
        let long = "x".repeat(4096);
        assert!(verified(&long, Some(long.clone())));
        assert!(!verified(&long, Some("x".repeat(4095))));
    }

    /// What `get` does to `security`'s output before verifying it.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_output_loses_its_newline_and_its_edge_spaces() {
        assert_eq!(text(b"tok\n".to_vec()), "tok");
        assert_eq!(text(b"tok".to_vec()), "tok");
        assert_eq!(text(b"\n".to_vec()), "");
        // Documented loss: a value with edge spaces reads back without them, so it never verifies.
        assert_eq!(text(b"  tok  \n".to_vec()), "tok");
    }

    /// A throwaway, unlocked keychain (never the login one), deleted on drop.
    #[cfg(target_os = "macos")]
    struct TempKeychain {
        dir: PathBuf,
        path: String,
    }

    #[cfg(target_os = "macos")]
    impl TempKeychain {
        fn new(tag: &str) -> Self {
            let dir = scratch(tag);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("t.keychain-db").to_str().unwrap().to_string();
            let kc = TempKeychain { dir, path };
            assert!(kc.sec(&["create-keychain", "-p", "pw", &kc.path]));
            assert!(kc.sec(&["unlock-keychain", "-p", "pw", &kc.path]));
            kc
        }

        fn sec(&self, args: &[&str]) -> bool {
            std::process::Command::new("/usr/bin/security").args(args).output().unwrap().status.success()
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for TempKeychain {
        fn drop(&mut self) {
            self.sec(&["delete-keychain", &self.path]);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// `secret::get` asks the keychain first: a refused write that leaves a different value
    /// there would hide the fallback file. So either the exact value is kept, or the write is
    /// an error and the keychain holds nothing else under that name.
    #[cfg(target_os = "macos")]
    fn assert_kept_exactly_or_refused_cleanly(kc: &str, name: &str, value: &str, tag: &str) {
        match keychain::put(kc, name, value) {
            Ok(()) => assert_eq!(keychain::get(kc, name).unwrap().as_deref(), Some(value), "{tag}: kept"),
            Err(_) => {
                let left = keychain::get(kc, name).ok().flatten();
                assert!(left.is_none(), "{tag}: refused write left {:?} chars of a different value in the keychain", left.map(|s| s.len()));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shell_and_quote_characters_are_kept_exactly_in_the_real_keychain() {
        let kc = TempKeychain::new("kc-chars");
        for (tag, value) in tricky_values() {
            if matches!(tag, "dollar" | "backtick" | "quotes" | "backslash-end" | "backslashes") {
                let name = format!("account.{tag}");
                keychain::put(&kc.path, &name, &value).unwrap_or_else(|e| panic!("{tag}: {e}"));
                assert_eq!(keychain::get(&kc.path, &name).unwrap().as_deref(), Some(value.as_str()), "{tag}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_long_token_is_kept_exactly_or_refused_cleanly() {
        let kc = TempKeychain::new("kc-long");
        let (_, long) = tricky_values().into_iter().find(|(t, _)| *t == "long").unwrap();
        assert_kept_exactly_or_refused_cleanly(&kc.path, "account.long", &long, "4 KB");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_unicode_token_is_kept_exactly_or_refused_cleanly() {
        let kc = TempKeychain::new("kc-unicode");
        assert_kept_exactly_or_refused_cleanly(&kc.path, "account.uni", "tök€n-日本-🔑", "unicode");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_token_with_edge_spaces_is_kept_exactly_or_refused_cleanly() {
        let kc = TempKeychain::new("kc-spaces");
        assert_kept_exactly_or_refused_cleanly(&kc.path, "account.sp", "  spaced token  ", "spaces");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_existing_item_is_overwritten_and_reads_back_the_new_value() {
        let kc = TempKeychain::new("kc-overwrite");
        keychain::put(&kc.path, "account.o", "old-token").unwrap();
        keychain::put(&kc.path, "account.o", "new-token-longer").unwrap();
        assert_eq!(keychain::get(&kc.path, "account.o").unwrap().as_deref(), Some("new-token-longer"));
        keychain::put(&kc.path, "account.o", "n").unwrap(); // shorter than before
        assert_eq!(keychain::get(&kc.path, "account.o").unwrap().as_deref(), Some("n"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_locked_keychain_refuses_the_write() {
        let kc = TempKeychain::new("kc-locked");
        keychain::put(&kc.path, "account.l", "before-lock").unwrap();
        assert!(kc.sec(&["lock-keychain", &kc.path]));
        let refused = keychain::put(&kc.path, "account.l", "after-lock-secret");
        assert!(refused.is_err(), "a write to a locked keychain must not count as stored");
        assert!(!refused.unwrap_err().to_string().contains("after-lock-secret"));
        // Unlocked again, no stale item is left: `secret::get` reads the keychain first, so the old
        // value would shadow the new one that `secret::put` keeps in the file (ADR-143).
        assert!(kc.sec(&["unlock-keychain", "-p", "pw", &kc.path]));
        assert_eq!(keychain::get(&kc.path, "account.l").unwrap(), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn security_i_with_anything_on_stderr_is_an_error_and_never_echoes_the_secret() {
        // An unknown command: `security -i` says so on stderr and still exits 0.
        assert!(run("/usr/bin/security", &["-i"], b"no-such-command\n", i32::MAX).is_err());
        // A write to a keychain that does not exist: `security -i` exits 0 with nothing on stderr
        // (seen on macos-15 CI), the original bug. The read-back in `put` is what refuses it.
        let dir = scratch("kc-stderr");
        let missing = dir.join("none.keychain-db");
        let cmd = format!("add-generic-password -U -s h0x-ade -a account.s -w s3cret-marker \"{}\"\n", missing.display());
        if let Err(e) = run("/usr/bin/security", &["-i"], cmd.as_bytes(), i32::MAX) {
            assert!(!e.to_string().contains("s3cret-marker"));
        }
        let err = keychain::put(&missing.display().to_string(), "account.s", "s3cret-marker").unwrap_err();
        assert!(!err.to_string().contains("s3cret-marker"));
        // Empty input: no command ran, nothing on stderr, so success with no output.
        assert!(run("/usr/bin/security", &["-i"], b"", i32::MAX).is_ok());
    }
}
