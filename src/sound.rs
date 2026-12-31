//! Attention sounds, as HyperOx plays them: one when an agent needs you, one
//! when it finished while you weren't looking. Bundled sounds (HyperOx's), or a
//! file from settings.json; played with whichever MP3-capable player exists
//! (Windows plays them itself).

use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(windows))]
use std::time::{Duration, Instant};

const DONE: &[u8] = include_bytes!("../assets/sounds/done.mp3");
const BLOCKED: &[u8] = include_bytes!("../assets/sounds/request.mp3");

/// Players that decode MP3, tried in order (never bare `aplay`: it plays MP3 bytes as noise).
#[cfg(not(windows))]
const PLAYERS: &[(&str, &[&str])] = &[
    #[cfg(target_os = "macos")]
    ("afplay", &[]),
    ("paplay", &[]),
    ("pw-play", &[]),
    ("ffplay", &["-nodisp", "-autoexit", "-loglevel", "quiet"]),
    ("mpg123", &["-q"]),
    ("mpv", &["--no-video", "--really-quiet"]),
];
#[cfg(not(windows))]
const PLAYER_LIMIT: Duration = Duration::from_secs(15);

/// `done`, `blocked`, or a file (absolute, or relative to ~/.config/h0x-ade). Off the UI thread.
pub fn play(sound: &str) {
    if std::env::var_os("H0X_ADE_NO_SOUND").is_some() {
        return;
    }
    let sound = sound.to_owned();
    let attention = matches!(sound.as_str(), "done" | "blocked");
    // Settings are local to the UI thread; resolve them before handing playback off.
    let chosen = if attention { custom(&sound) } else { Some(resolve(&sound)) };
    static DONE_PLAYING: AtomicBool = AtomicBool::new(false);
    static BLOCKED_PLAYING: AtomicBool = AtomicBool::new(false);
    let busy = attention.then(|| if sound == "done" { &DONE_PLAYING } else { &BLOCKED_PLAYING });
    start(busy, move || {
        if let Some(path) = chosen {
            match play_file(&path) {
                Ok(()) => return,
                Err(e) => tracing::warn!("sound {}: {e}", path.display()),
            }
        }
        // A custom attention sound that can't play (moved, other OS) falls back to the bundled one.
        if attention && let Err(e) = bundled(&sound).and_then(|p| play_file(&p)) {
            tracing::warn!("sound {sound}: {e}");
        }
    });
}

/// Runs `job` on its own thread, unless an earlier one still holds `busy`.
fn start(busy: Option<&'static AtomicBool>, job: impl FnOnce() + Send + 'static) {
    if busy.is_some_and(|b| b.swap(true, Ordering::SeqCst)) {
        return;
    }
    std::thread::spawn(move || {
        job();
        if let Some(busy) = busy {
            busy.store(false, Ordering::SeqCst);
        }
    });
}

fn resolve(path: &str) -> PathBuf {
    let p = PathBuf::from(path);
    if p.is_absolute() { p } else { crate::mods::app_dir().join(p) }
}

/// The file settings.json names for `done` / `blocked`, if any.
fn custom(sound: &str) -> Option<PathBuf> {
    let s = crate::settings::get();
    let path = if sound == "done" { &s.sounds.done } else { &s.sounds.blocked };
    path.as_deref().filter(|p| !p.is_empty()).map(resolve)
}

/// The bundled sound, written once to a private temp file players can open.
fn bundled(sound: &str) -> Result<PathBuf, String> {
    static DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
    let (name, bytes) = if sound == "done" { ("done", DONE) } else { ("blocked", BLOCKED) };
    let mut kept = DIR.lock().unwrap_or_else(|e| e.into_inner());
    write_new(&kept_dir(&mut kept, &std::env::temp_dir())?, name, bytes)
}

/// The folder made earlier while it is still ours alone, else a new one.
fn kept_dir(kept: &mut Option<PathBuf>, base: &Path) -> Result<PathBuf, String> {
    if let Some(dir) = kept.as_ref().filter(|d| is_private(d)) {
        return Ok(dir.clone());
    }
    let dir = private_dir(base)?;
    *kept = Some(dir.clone());
    Ok(dir)
}

/// A real folder (not a link) that only this user can enter.
fn is_private(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: getuid has no preconditions and cannot fail.
        meta.is_dir() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o777 == 0o700
    }
    #[cfg(not(unix))]
    meta.is_dir()
}

/// A fresh directory only this user can enter. `create_dir` fails on anything that
/// already exists (a planted symlink included), so the name need not be secret.
fn private_dir(base: &Path) -> Result<PathBuf, String> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = base.join(format!("h0x-ade-{}-{nanos}", std::process::id()));
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    builder.create(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    Ok(dir)
}

/// `NAME.mp3` in `dir`, created exclusively (an existing file or link is an error, never followed).
fn write_new(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    let path = dir.join(format!("{name}.mp3"));
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut f) => f.write_all(bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))?,
        // Written by an earlier call this run.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && std::fs::read(&path).is_ok_and(|b| b == bytes) => {}
        Err(e) => return Err(format!("cannot write {}: {e}", path.display())),
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_dir_is_fresh_and_files_are_exclusive() {
        let base = std::env::temp_dir().join(format!("h0x-sound-test-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let dir = private_dir(&base).unwrap();
        assert!(dir.starts_with(&base) && dir.is_dir());
        let path = write_new(&dir, "done", b"abc").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        // Same content again is fine; different content (substituted file) is refused.
        assert_eq!(write_new(&dir, "done", b"abc").unwrap(), path);
        assert!(write_new(&dir, "done", b"xyz").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        std::fs::remove_dir_all(&base).unwrap();
    }

    // A base of its own per test (they share a process id).
    fn base(test: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("h0x sound {test} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn bundled_sounds_share_one_private_dir_never_the_old_predictable_path() {
        let done = bundled("done").unwrap();
        assert_eq!(bundled("done").unwrap(), done, "reused across calls");
        assert_eq!(std::fs::read(&done).unwrap(), DONE);
        let blocked = bundled("blocked").unwrap();
        assert_eq!(std::fs::read(&blocked).unwrap(), BLOCKED);
        // Anything else is the blocked sound.
        assert_eq!(bundled("").unwrap(), blocked);
        let dir = done.parent().unwrap();
        assert_eq!(blocked.parent(), Some(dir));
        assert_eq!(dir.parent(), Some(std::env::temp_dir().as_path()));
        assert_ne!(done, std::env::temp_dir().join(format!("h0x-ade-{}-done.mp3", std::process::id())));
        assert!(dir.file_name().unwrap().to_string_lossy().starts_with(&format!("h0x-ade-{}-", std::process::id())), "{}", dir.display());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir).unwrap().permissions()) & 0o777, 0o700);
    }

    #[test]
    fn private_dir_errors_instead_of_panicking_when_it_cannot_be_made() {
        let base = base("missing");
        // The base itself is missing (a temp dir that went away), or is a file.
        let gone = base.join("gone");
        let err = private_dir(&gone).unwrap_err();
        assert!(err.starts_with("cannot create ") && err.contains("gone"), "{err}");
        let file = base.join("file");
        std::fs::write(&file, b"").unwrap();
        assert!(private_dir(&file).unwrap_err().starts_with("cannot create "));
        assert!(!gone.exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn write_new_handles_empty_bytes_a_missing_dir_and_a_planted_file() {
        let base = base("write");
        // Empty bytes: written, then reused (empty matches empty).
        let empty = write_new(&base, "empty", b"").unwrap();
        assert_eq!(empty, base.join("empty.mp3"));
        assert_eq!(write_new(&base, "empty", b"").unwrap(), empty);
        assert!(std::fs::read(&empty).unwrap().is_empty());
        // A planted empty file is not the sound: refused and left as it was.
        let planted = base.join("done.mp3");
        std::fs::write(&planted, b"").unwrap();
        assert!(write_new(&base, "done", b"abc").unwrap_err().starts_with("cannot write "));
        assert!(std::fs::read(&planted).unwrap().is_empty());
        // A planted directory with the file's name.
        std::fs::create_dir(base.join("blocked.mp3")).unwrap();
        assert!(write_new(&base, "blocked", b"abc").is_err());
        // No directory to write into.
        assert!(write_new(&base.join("gone"), "done", b"abc").unwrap_err().starts_with("cannot write "));
        assert!(!base.join("gone").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_sound_still_playing_is_not_started_again() {
        static BUSY: AtomicBool = AtomicBool::new(false);
        let (started, starts) = std::sync::mpsc::channel();
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Arc::new(std::sync::Mutex::new(wait));
        for _ in 0..50 {
            let (started, wait) = (started.clone(), wait.clone());
            start(Some(&BUSY), move || {
                started.send(()).unwrap();
                let _ = wait.lock().unwrap().recv();
            });
        }
        drop((started, finish));
        assert_eq!(starts.iter().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_remade_with_other_rights_is_not_used() {
        use std::os::unix::fs::PermissionsExt;
        let base = base("remade");
        let mut kept = None;
        let first = kept_dir(&mut kept, &base).unwrap();
        assert_eq!(kept_dir(&mut kept, &base).unwrap(), first);
        std::fs::remove_dir(&first).unwrap();
        std::fs::create_dir(&first).unwrap();
        std::fs::set_permissions(&first, std::fs::Permissions::from_mode(0o755)).unwrap();
        let second = kept_dir(&mut kept, &base).unwrap();
        assert_ne!(second, first);
        assert!(is_private(&second));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn write_new_never_writes_through_a_planted_symlink() {
        let base = base("symlink");
        let dir = base.join("dir");
        std::fs::create_dir(&dir).unwrap();
        // To a victim file with other bytes: refused, victim unchanged.
        let victim = base.join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, dir.join("done.mp3")).unwrap();
        assert!(write_new(&dir, "done", b"abc").is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        // Dangling: create_new must not create its target.
        let target = base.join("created");
        std::os::unix::fs::symlink(&target, dir.join("blocked.mp3")).unwrap();
        assert!(write_new(&dir, "blocked", b"abc").is_err());
        assert!(!target.exists());
        // A planted link to a file that already holds the sound is only read, never written.
        let same = base.join("same");
        std::fs::write(&same, b"abc").unwrap();
        std::os::unix::fs::symlink(&same, dir.join("x.mp3")).unwrap();
        let before = std::fs::metadata(&same).unwrap().modified().unwrap();
        assert!(write_new(&dir, "x", b"abc").is_ok());
        assert_eq!(std::fs::read(&same).unwrap(), b"abc");
        assert_eq!(std::fs::metadata(&same).unwrap().modified().unwrap(), before);
        std::fs::remove_dir_all(&base).unwrap();
    }
}

/// Windows plays MP3 itself (MCI): no player to find.
#[cfg(windows)]
fn play_file(path: &Path) -> Result<(), String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Media::Multimedia::mciSendStringW;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Its own alias, so two sounds can overlap.
    let alias = format!("h0x{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let mci = |cmd: String| {
        let wide: Vec<u16> = cmd.encode_utf16().chain([0]).collect();
        match unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) } {
            0 => Ok(()),
            code => Err(format!("MCI error {code}")),
        }
    };
    mci(format!("open \"{}\" type mpegvideo alias {alias}", path.display()))?;
    let played = mci(format!("play {alias} wait"));
    let _ = mci(format!("close {alias}"));
    played
}

#[cfg(not(windows))]
fn play_file(path: &Path) -> Result<(), String> {
    let mut errors = Vec::new();
    for (program, args) in PLAYERS {
        match run(program, args, path) {
            Ok(()) => return Ok(()),
            Err(e) => errors.push(format!("{program}: {e}")),
        }
    }
    Err(format!("no MP3 player worked ({})", errors.join("; ")))
}

#[cfg(not(windows))]
fn run(program: &str, args: &[&str], path: &Path) -> Result<(), String> {
    let mut child = crate::spawn::command(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => return Err(format!("exited with {status}")),
            Ok(None) if start.elapsed() > PLAYER_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("took too long".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => return Err(e.to_string()),
        }
    }
}
