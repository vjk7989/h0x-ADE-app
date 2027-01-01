//! Model downloads into `<app dir>/voice/models`. A file there under its final name has been
//! checked against the pinned size and sha256; until then it is `<file>.part`.
//! A model its own address does not give is fetched from our copy on GitHub.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::models::{BACKUP, Model};

/// Room left on the drive after a download.
const SPARE: u64 = 200_000_000;

#[derive(Debug, PartialEq)]
pub enum State {
    NotDownloaded,
    /// Bytes.
    Downloading { done: u64, total: u64 },
    Ready,
    Failed(String),
}

enum Job {
    /// Set to stop it.
    Running(Arc<AtomicBool>),
    Failed(String),
}

/// Keyed by the `.part` path.
static JOBS: Mutex<BTreeMap<PathBuf, Job>> = Mutex::new(BTreeMap::new());

pub fn dir() -> PathBuf {
    crate::mods::app_dir().join("voice").join("models")
}

pub fn state(model: &Model) -> State {
    state_in(&dir(), model)
}

/// Downloads `model`, resuming an earlier `.part`. Blocks until it ends: call it on a background thread.
pub fn download(model: &Model) -> Result<(), String> {
    // A test whose download fails must not fetch the real copy.
    download_from(&dir(), model, if cfg!(test) { "http://127.0.0.1:1/" } else { BACKUP })
}

/// Stops a running download and keeps its `.part` for the next start.
pub fn cancel(model: &Model) {
    cancel_in(&dir(), model)
}

/// Removes the model and its `.part`; nothing there is fine.
pub fn delete(model: &Model) -> Result<(), String> {
    delete_in(&dir(), model)
}

fn part_in(dir: &Path, model: &Model) -> PathBuf {
    dir.join(format!("{}.part", model.file()))
}

fn length(file: &Path) -> u64 {
    std::fs::metadata(file).map_or(0, |m| m.len())
}

/// The size is looked at again in case something cut the file short since it was checked.
fn whole(file: &Path, model: &Model) -> bool {
    std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() == model.size)
}

pub(crate) fn state_in(dir: &Path, model: &Model) -> State {
    // Taken first: a download ending in between would read as not downloaded.
    let jobs = JOBS.lock().unwrap();
    if whole(&dir.join(model.file()), model) {
        return State::Ready;
    }
    let part = part_in(dir, model);
    match jobs.get(&part) {
        Some(Job::Running(_)) => State::Downloading { done: length(&part).min(model.size), total: model.size },
        Some(Job::Failed(reason)) => State::Failed(reason.clone()),
        None => State::NotDownloaded,
    }
}

/// `copy` is the folder address of the backup.
pub(crate) fn download_from(dir: &Path, model: &Model, copy: &str) -> Result<(), String> {
    let part = part_in(dir, model);
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut jobs = JOBS.lock().unwrap();
        if matches!(jobs.get(&part), Some(Job::Running(_))) {
            return Err(format!("{} is already downloading", model.name));
        }
        jobs.insert(part.clone(), Job::Running(cancel.clone()));
    }
    let result = run(dir, model, copy, &part, &cancel);
    let mut jobs = JOBS.lock().unwrap();
    match &result {
        Err(reason) if !cancel.load(Ordering::Relaxed) => jobs.insert(part, Job::Failed(reason.clone())),
        _ => jobs.remove(&part),
    };
    result
}

/// Why an address did not give the model.
enum Miss {
    /// The site or what it sent: the other address may do better.
    Site(String),
    /// A cancel, or this computer: the other address would not help.
    Here(String),
}

fn run(dir: &Path, model: &Model, copy: &str, part: &Path, cancel: &AtomicBool) -> Result<(), String> {
    let file = dir.join(model.file());
    if whole(&file, model) {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let first = match attempt(dir, model, model.url, part, &file, cancel) {
        Ok(()) => return Ok(()),
        Err(Miss::Here(why)) => return Err(why),
        Err(Miss::Site(why)) => why,
    };
    // A cancel may have come while the file was being checked.
    if cancel.load(Ordering::Relaxed) {
        return Err("download cancelled".into());
    }
    attempt(dir, model, &model.copy_at(copy), part, &file, cancel).map_err(|miss| match miss {
        Miss::Here(why) => why,
        Miss::Site(_) => format!("could not download {}: {first}; neither Hugging Face nor the GitHub backup worked", model.name),
    })
}

/// Fetches what `part` still lacks from `url`, then checks and names it.
fn attempt(dir: &Path, model: &Model, url: &str, part: &Path, file: &Path, cancel: &AtomicBool) -> Result<(), Miss> {
    let mut have = length(part);
    if have > model.size {
        std::fs::remove_file(part).map_err(|e| Miss::Here(format!("{}: {e}", part.display())))?;
        have = 0;
    }
    if have < model.size {
        let need = (model.size - have).saturating_add(SPARE);
        if let Some(free) = crate::update::free_space(dir).filter(|&free| free < need) {
            let volume = crate::update::volume_label(dir);
            let mb = |n: u64| n / 1_000_000;
            return Err(Miss::Here(format!("not enough space on {volume} to download {}: needs about {} MB, {} MB free", model.name, mb(need), mb(free))));
        }
        fetch(model, url, part, cancel)?;
    }
    finish(model, part, file)
}

/// Runs curl until `url` is all in `part`, it is cancelled, or more arrives than the model's size.
fn fetch(model: &Model, url: &str, part: &Path, cancel: &AtomicBool) -> Result<(), Miss> {
    let failed = |why: String| Miss::Here(format!("could not download {}: {why}", model.name));
    let (Some(dir), Some(name)) = (part.parent(), part.file_name()) else { return Err(failed("no file name".into())) };
    let mut curl = crate::spawn::command(crate::update::system("curl"));
    // The file is named relative to its folder: Windows' curl reads its arguments in the ANSI
    // code page, which cannot spell every user name.
    curl.current_dir(dir)
        .args(["-fsSL", "--connect-timeout", "30", "--speed-limit", "1", "--speed-time", "60", "--max-redirs", "5", "-C", "-"])
        .args(crate::update::curl_flags(url))
        .arg("-o")
        .arg(name)
        .arg(url);
    let mut child = curl.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn().map_err(|e| failed(format!("curl: {e}")))?;
    loop {
        let too_big = length(part) > model.size;
        if too_big || cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if too_big {
                let _ = std::fs::remove_file(part);
                return Err(Miss::Site("the server sent more than expected".into()));
            }
            return Err(Miss::Here("download cancelled".into()));
        }
        if child.try_wait().map_err(|e| failed(format!("curl: {e}")))?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let out = child.wait_with_output().map_err(|e| failed(format!("curl: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    // 33: the server will not resume, so keeping the `.part` would fail every time.
    if out.status.code() == Some(33) {
        let _ = std::fs::remove_file(part);
    }
    let why = String::from_utf8_lossy(&out.stderr).trim().to_owned();
    // 23: curl could not write the file.
    Err(if out.status.code() == Some(23) { failed(why) } else { Miss::Site(why) })
}

/// The length and sha256 of `file`, read in pieces.
pub(crate) fn hashed(file: &Path) -> std::io::Result<(u64, String)> {
    use sha2::Digest;
    let mut hash = sha2::Sha256::new();
    let read = std::io::copy(&mut std::fs::File::open(file)?, &mut hash)?;
    Ok((read, format!("{:x}", hash.finalize())))
}

/// Gives `part` its final name if it has the pinned size and sha256, else deletes it.
fn finish(model: &Model, part: &Path, file: &Path) -> Result<(), Miss> {
    let (read, sha256) = hashed(part).map_err(|e| Miss::Here(format!("{}: {e}", part.display())))?;
    if read != model.size || sha256 != model.sha256 {
        let _ = std::fs::remove_file(part);
        return Err(Miss::Site("the file was damaged and has been deleted".into()));
    }
    std::fs::rename(part, file).map_err(|e| Miss::Here(format!("{}: {e}", file.display())))
}

pub(crate) fn cancel_in(dir: &Path, model: &Model) {
    if let Some(Job::Running(cancel)) = JOBS.lock().unwrap().get(&part_in(dir, model)) {
        cancel.store(true, Ordering::Relaxed);
    }
}

fn delete_in(dir: &Path, model: &Model) -> Result<(), String> {
    let part = part_in(dir, model);
    // Held throughout, so a download cannot start in between.
    let mut jobs = JOBS.lock().unwrap();
    if matches!(jobs.get(&part), Some(Job::Running(_))) {
        return Err(format!("{} is still downloading; cancel it first", model.name));
    }
    for path in [&dir.join(model.file()), &part] {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            // Windows: access denied, sharing violation.
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) => {
                return Err(format!("could not delete {}: the file is in use; try again in a moment", model.name));
            }
            Err(e) => return Err(format!("could not delete {}: {e}", model.name)),
        }
    }
    jobs.remove(&part);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;

    const BODY: &[u8] = b"not really a speech model\n";
    /// Nothing listens here, so any fetch fails.
    const NOWHERE: &str = "http://127.0.0.1:1/model.gguf";
    /// How much of `big` a cut or paused answer sends.
    const HALF: usize = 150_000;
    /// A backup with nothing there, so no test goes to the network.
    const NO_COPY: &str = "http://127.0.0.1:1/";

    fn download_in(dir: &Path, model: &Model) -> Result<(), String> {
        download_from(dir, model, NO_COPY)
    }

    /// `url` as the folder address of a backup.
    fn copy_of(url: &str) -> &str {
        url.strip_suffix("model.gguf").unwrap()
    }

    /// A loopback site that serves `BODY`, from the offset a `Range` header asks for.
    fn serve() -> &'static str {
        site(|from, stream| reply(stream, from, BODY, BODY.len()))
    }

    /// Long enough that curl writes it out as it arrives.
    fn big() -> Vec<u8> {
        (0..2 * HALF).map(|i| (i % 251) as u8).collect()
    }

    fn big_model(url: &'static str) -> Model {
        let body = big();
        Model { size: body.len() as u64, sha256: crate::update::sha256(&body).leak(), ..model(url) }
    }

    /// Answers with `body` from the offset `from`, but stops after `send` bytes of it.
    fn reply(stream: &mut TcpStream, from: Option<usize>, body: &[u8], send: usize) {
        let status = match from {
            Some(from) => format!("206 Partial Content\r\nContent-Range: bytes {from}-{}/{}", body.len() - 1, body.len()),
            None => "200 OK".into(),
        };
        let body = &body[from.unwrap_or(0)..];
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(&body[..send.min(body.len())]);
    }

    /// Keeps the connection open, silent, until curl is gone (10 s at most).
    fn hold(stream: &mut TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.read(&mut [0]);
    }

    /// A site that pauses halfway through `big` until `go` is set (10 s at most).
    fn paused(go: &Arc<AtomicBool>) -> &'static str {
        let go = go.clone();
        site(move |from, stream| {
            let body = big();
            reply(stream, from, &body, HALF);
            let start = Instant::now();
            while !go.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = stream.write_all(&body[HALF..]);
        })
    }

    /// Waits until some of `model` has arrived.
    fn wait_for_bytes(dir: &Path, model: &Model) {
        let start = Instant::now();
        while !matches!(state_in(dir, model), State::Downloading { done: 1.., .. }) {
            assert!(start.elapsed() < Duration::from_secs(8), "nothing arrived: {:?}", state_in(dir, model));
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A loopback site; `answer` gets the offset a `Range` header asks for and writes the whole answer.
    fn site(answer: impl Fn(Option<usize>, &mut TcpStream) + Send + 'static) -> &'static str {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let from: Option<usize> = request.split_once("range: bytes=").and_then(|(_, r)| r.split_once('-')?.0.parse().ok());
                answer(from, &mut stream);
            }
        });
        url.leak()
    }

    fn model(url: &'static str) -> Model {
        let sha256 = crate::update::sha256(BODY).leak();
        Model { id: "test", name: "Test", languages: "English", size: BODY.len() as u64, sha256, licence: "MIT", attribution: None, recommended: false, url }
    }

    /// A fresh models folder with a space and a non-ASCII letter in its path.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x ade voix é {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// A site that answers every request with the error `status`.
    fn refusing(status: &'static str) -> &'static str {
        site(move |_, stream| {
            let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot here\n");
        })
    }

    /// A backup that serves `big`, and the offsets it was asked for.
    fn noted_copy() -> (&'static str, Arc<Mutex<Vec<Option<usize>>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let url = site(move |from, stream| {
            seen.lock().unwrap().push(from);
            reply(stream, from, &big(), usize::MAX);
        });
        (copy_of(url), asked)
    }

    #[test]
    fn a_download_is_checked_named_and_can_be_deleted_twice() {
        let (dir, model) = (folder("whole"), model(serve()));
        assert_eq!(state_in(&dir, &model), State::NotDownloaded);
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(state_in(&dir, &model), State::Ready);
        assert_eq!(std::fs::read(dir.join("model.gguf")).unwrap(), BODY);
        assert!(!part_in(&dir, &model).exists());
        assert_eq!(delete_in(&dir, &model), Ok(()));
        assert_eq!(delete_in(&dir, &model), Ok(()));
        assert_eq!(state_in(&dir, &model), State::NotDownloaded);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_part_is_resumed_and_a_wrong_one_is_deleted() {
        let (dir, model) = (folder("part"), model(serve()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(part_in(&dir, &model), &BODY[..10]).unwrap();
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(std::fs::read(dir.join("model.gguf")).unwrap(), BODY);
        delete_in(&dir, &model).unwrap();
        // Resumed onto other bytes: the right size, the wrong checksum.
        std::fs::write(part_in(&dir, &model), b"XXXXXXXXXX").unwrap();
        let reason = download_in(&dir, &model).unwrap_err();
        assert!(reason.contains("damaged"), "{reason}");
        assert_eq!(state_in(&dir, &model), State::Failed(reason));
        assert!(!part_in(&dir, &model).exists() && !dir.join("model.gguf").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_download_too_big_for_the_drive_is_refused_before_anything_is_fetched() {
        let dir = folder("space");
        let model = Model { size: u64::MAX / 2, ..model("http://127.0.0.1:1/model.gguf") };
        let reason = download_in(&dir, &model).unwrap_err();
        assert!(reason.starts_with("not enough space on ") && reason.ends_with(" MB free"), "{reason}");
        assert!(!part_in(&dir, &model).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_model_that_would_just_fill_the_drive_is_refused_with_the_space_it_needs() {
        let dir = folder("full");
        std::fs::create_dir_all(&dir).unwrap();
        let free = crate::update::free_space(&dir).unwrap();
        for size in [free, u64::MAX] {
            let model = Model { size, ..model(NOWHERE) };
            let reason = download_in(&dir, &model).unwrap_err();
            let need = size.saturating_add(SPARE) / 1_000_000;
            assert!(reason.starts_with("not enough space on ") && reason.contains(&format!("needs about {need} MB, ")), "{reason}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cut_connection_keeps_the_part_and_the_next_start_resumes_it() {
        // Letters no single Windows code page has.
        let dir = folder("cut 声 Ж");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let model = big_model(site(move |from, stream| {
            seen.lock().unwrap().push(from);
            reply(stream, from, &big(), if from.is_none() { HALF } else { usize::MAX });
        }));
        let reason = download_in(&dir, &model).unwrap_err();
        assert_eq!(state_in(&dir, &model), State::Failed(reason));
        assert!(std::fs::read(part_in(&dir, &model)).unwrap() == big()[..HALF], "the part is what arrived");
        assert!(!dir.join("model.gguf").exists());
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(*asked.lock().unwrap(), [None, Some(HALF)]);
        assert_eq!(state_in(&dir, &model), State::Ready);
        assert!(std::fs::read(dir.join("model.gguf")).unwrap() == big());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_site_with_the_wrong_file_leaves_neither_a_part_nor_a_model() {
        let changed = BODY.to_ascii_uppercase();
        for (name, body) in [("empty", Vec::new()), ("short", BODY[..BODY.len() - 1].to_vec()), ("changed", changed)] {
            let dir = folder(name);
            let model = model(site(move |from, stream| reply(stream, from, &body, usize::MAX)));
            let reason = download_in(&dir, &model).expect_err(name);
            assert_eq!(state_in(&dir, &model), State::Failed(reason), "{name}");
            assert!(!part_in(&dir, &model).exists() && !dir.join("model.gguf").exists(), "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_site_that_sends_too_much_is_stopped_and_progress_stays_within_the_total() {
        for endless in [false, true] {
            let dir = folder(if endless { "endless" } else { "too much" });
            let model = big_model(site(move |from, stream| {
                let body = big().repeat(3);
                reply(stream, from, &body, if endless { 2 * body.len() / 3 } else { usize::MAX });
                if endless {
                    hold(stream);
                }
            }));
            let start = Instant::now();
            std::thread::scope(|s| {
                let running = s.spawn(|| download_in(&dir, &model));
                while !running.is_finished() {
                    if let State::Downloading { done, total } = state_in(&dir, &model) {
                        assert!(done <= total && total == model.size, "{done} of {total}");
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                running.join().unwrap().unwrap_err();
            });
            assert!(start.elapsed() < Duration::from_secs(8), "stopped without waiting for the site");
            assert!(!part_in(&dir, &model).exists() && !dir.join("model.gguf").exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_cancel_stops_soon_keeps_the_part_and_is_not_a_failure() {
        let dir = folder("cancel");
        let model = big_model(site(|from, stream| {
            reply(stream, from, &big(), if from.is_none() { HALF } else { usize::MAX });
            if from.is_none() {
                hold(stream);
            }
        }));
        // Nothing is running yet: this must not stop the download that follows.
        cancel_in(&dir, &model);
        std::thread::scope(|s| {
            let running = s.spawn(|| download_in(&dir, &model));
            wait_for_bytes(&dir, &model);
            let start = Instant::now();
            cancel_in(&dir, &model);
            running.join().unwrap().unwrap_err();
            assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        });
        assert_eq!(state_in(&dir, &model), State::NotDownloaded);
        let part = std::fs::read(part_in(&dir, &model)).unwrap();
        assert!(!part.is_empty() && big().starts_with(&part));
        assert_eq!(download_in(&dir, &model), Ok(()), "resumed after the cancel");
        assert_eq!(state_in(&dir, &model), State::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_start_and_a_delete_are_refused_while_the_first_download_goes_on() {
        let (dir, go) = (folder("twice"), Arc::new(AtomicBool::new(false)));
        let model = big_model(paused(&go));
        std::thread::scope(|s| {
            let running = s.spawn(|| download_in(&dir, &model));
            wait_for_bytes(&dir, &model);
            let again = download_in(&dir, &model).unwrap_err();
            assert!(again.contains("already downloading"), "{again}");
            let delete = delete_in(&dir, &model).unwrap_err();
            assert!(delete.contains("still downloading"), "{delete}");
            assert!(matches!(state_in(&dir, &model), State::Downloading { .. }));
            go.store(true, Ordering::Relaxed);
            assert_eq!(running.join().unwrap(), Ok(()));
        });
        assert_eq!(state_in(&dir, &model), State::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_models_download_at_once() {
        let (dir, go) = (folder("both"), Arc::new(AtomicBool::new(false)));
        let one = big_model(paused(&go));
        let two = big_model(paused(&go).replace("model.gguf", "other.gguf").leak());
        std::thread::scope(|s| {
            let running = [&one, &two].map(|m| s.spawn(|| download_in(&dir, m)));
            wait_for_bytes(&dir, &one);
            wait_for_bytes(&dir, &two);
            assert!(matches!(state_in(&dir, &one), State::Downloading { .. }), "both at the same time");
            go.store(true, Ordering::Relaxed);
            for download in running {
                assert_eq!(download.join().unwrap(), Ok(()));
            }
        });
        assert_eq!((state_in(&dir, &one), state_in(&dir, &two)), (State::Ready, State::Ready));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_site_that_will_not_resume_is_an_error_and_the_next_try_starts_over() {
        let dir = folder("no resume");
        let model = model(site(|_, stream| reply(stream, None, BODY, usize::MAX)));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(part_in(&dir, &model), &BODY[..10]).unwrap();
        let reason = download_in(&dir, &model).unwrap_err();
        assert_eq!(state_in(&dir, &model), State::Failed(reason));
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(std::fs::read(dir.join("model.gguf")).unwrap(), BODY);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_or_an_unreachable_site_is_an_error_and_a_later_try_succeeds() {
        let missing = site(|_, stream| {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot here\n");
        });
        for (name, url) in [("missing", missing), ("unreachable", NOWHERE)] {
            let dir = folder(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(part_in(&dir, &model(url)), &BODY[..10]).unwrap();
            let reason = download_in(&dir, &model(url)).expect_err(name);
            assert!(reason.starts_with("could not download Test: curl: ("), "{name}: {reason}");
            assert_eq!(state_in(&dir, &model(url)), State::Failed(reason), "{name}");
            assert!(!dir.join("model.gguf").exists(), "{name}");
            assert_eq!(download_in(&dir, &model(serve())), Ok(()), "{name}");
            assert_eq!(state_in(&dir, &model(url)), State::Ready, "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_backup_resumes_a_cut_download_and_replaces_a_wrong_file() {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let copy = copy_of(site(move |from, stream| {
            seen.lock().unwrap().push(from);
            reply(stream, from, &big(), usize::MAX);
        }));
        let cut = big_model(site(|from, stream| reply(stream, from, &big(), HALF)));
        let wrong = big_model(site(|from, stream| reply(stream, from, &big()[1..], usize::MAX)));
        for (name, model) in [("cut", cut), ("wrong", wrong)] {
            let dir = folder(&format!("backup {name}"));
            assert_eq!(download_from(&dir, &model, copy), Ok(()), "{name}");
            assert_eq!(state_in(&dir, &model), State::Ready, "{name}");
            assert!(std::fs::read(dir.join("model.gguf")).unwrap() == big(), "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
        assert_eq!(*asked.lock().unwrap(), [Some(HALF), None]);
    }

    #[test]
    fn a_cancel_during_the_backup_keeps_the_part() {
        let dir = folder("backup cancel");
        let copy = copy_of(site(|from, stream| {
            reply(stream, from, &big(), HALF);
            hold(stream);
        }));
        let model = big_model(NOWHERE);
        std::thread::scope(|s| {
            let running = s.spawn(|| download_from(&dir, &model, copy));
            wait_for_bytes(&dir, &model);
            cancel_in(&dir, &model);
            assert_eq!(running.join().unwrap(), Err("download cancelled".into()));
        });
        assert_eq!(state_in(&dir, &model), State::NotDownloaded);
        assert!(big().starts_with(&std::fs::read(part_in(&dir, &model)).unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancel_of_the_first_address_does_not_start_the_backup() {
        let dir = folder("no backup after cancel");
        let asked = Arc::new(AtomicBool::new(false));
        let seen = asked.clone();
        let copy = copy_of(site(move |_, _| seen.store(true, Ordering::Relaxed)));
        let model = big_model(site(|from, stream| {
            reply(stream, from, &big(), HALF);
            hold(stream);
        }));
        std::thread::scope(|s| {
            let running = s.spawn(|| download_from(&dir, &model, copy));
            wait_for_bytes(&dir, &model);
            cancel_in(&dir, &model);
            running.join().unwrap().unwrap_err();
        });
        assert!(!asked.load(Ordering::Relaxed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_first_address_that_answers_with_an_error_is_replaced_by_the_backup() {
        for (status, left) in [("404 Not Found", 0), ("500 Internal Server Error", HALF)] {
            let dir = folder(&format!("backup {}", &status[..3]));
            let (copy, asked) = noted_copy();
            let model = big_model(refusing(status));
            std::fs::create_dir_all(&dir).unwrap();
            // What an earlier start left is resumed from the backup too.
            if left > 0 {
                std::fs::write(part_in(&dir, &model), &big()[..left]).unwrap();
            }
            assert_eq!(download_from(&dir, &model, copy), Ok(()), "{status}");
            assert_eq!(*asked.lock().unwrap(), [(left > 0).then_some(left)], "{status}");
            assert_eq!(state_in(&dir, &model), State::Ready, "{status}");
            assert!(std::fs::read(dir.join("model.gguf")).unwrap() == big(), "{status}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_first_address_that_sends_too_much_is_replaced_by_the_backup_from_zero() {
        let dir = folder("backup too much");
        let (copy, asked) = noted_copy();
        // Never ends by itself: only the size check stops it.
        let model = big_model(site(|from, stream| {
            let body = big().repeat(3);
            reply(stream, from, &body, 2 * body.len() / 3);
            hold(stream);
        }));
        assert_eq!(download_from(&dir, &model, copy), Ok(()));
        assert_eq!(*asked.lock().unwrap(), [None], "nothing of the first file is kept");
        assert_eq!(state_in(&dir, &model), State::Ready);
        assert!(std::fs::read(dir.join("model.gguf")).unwrap() == big());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_failures_are_one_sentence_with_the_first_cause_and_the_next_try_works() {
        let wrong = || site(|from, stream| reply(stream, from, &big()[1..], usize::MAX));
        for (name, url, bad_copy, cause) in [
            ("both wrong", wrong(), wrong(), "damaged"),
            ("both refuse", refusing("404 Not Found"), refusing("500 Internal Server Error"), "404"),
        ] {
            let (dir, model) = (folder(name), big_model(url));
            let reason = download_from(&dir, &model, copy_of(bad_copy)).expect_err(name);
            assert!(reason.starts_with("could not download Test: ") && reason.contains(cause), "{name}: {reason}");
            assert!(reason.ends_with("; neither Hugging Face nor the GitHub backup worked"), "{name}: {reason}");
            assert!(!reason.contains('\n') && !reason.contains("500"), "{name}: {reason}");
            assert_eq!(state_in(&dir, &model), State::Failed(reason), "{name}");
            assert!(!part_in(&dir, &model).exists() && !dir.join("model.gguf").exists(), "{name}");
            assert_eq!(download_from(&dir, &model, noted_copy().0), Ok(()), "{name}");
            assert_eq!(state_in(&dir, &model), State::Ready, "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_wrong_part_completed_by_the_backup_is_not_accepted_and_the_next_try_starts_from_zero() {
        let dir = folder("backup wrong part");
        let (copy, copy_asked) = noted_copy();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        // One wrong byte in a cut answer, then the right file.
        let model = big_model(site(move |from, stream| {
            let mut seen = seen.lock().unwrap();
            seen.push(from);
            let mut body = big();
            if seen.len() == 1 {
                body[0] ^= 1;
                reply(stream, from, &body, HALF);
            } else {
                reply(stream, from, &body, usize::MAX);
            }
        }));
        let reason = download_from(&dir, &model, copy).unwrap_err();
        assert_eq!(*copy_asked.lock().unwrap(), [Some(HALF)], "the backup resumed the wrong bytes");
        assert_eq!(state_in(&dir, &model), State::Failed(reason));
        assert!(!part_in(&dir, &model).exists() && !dir.join("model.gguf").exists());
        assert_eq!(download_from(&dir, &model, copy), Ok(()));
        assert_eq!(*asked.lock().unwrap(), [None, None]);
        assert!(std::fs::read(dir.join("model.gguf")).unwrap() == big());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_problem_on_this_computer_does_not_ask_the_backup() {
        let good = || big_model(site(|from, stream| reply(stream, from, &big(), usize::MAX)));
        let full = Model { size: u64::MAX / 2, ..good() };
        // A folder in the way of the `.part`, then of the model itself.
        for (name, model, blocked) in [("no space", full, None), ("part", good(), Some("model.gguf.part")), ("name", good(), Some("model.gguf"))] {
            let dir = folder(&format!("no backup {name}"));
            let (copy, asked) = noted_copy();
            if let Some(blocked) = blocked {
                std::fs::create_dir_all(dir.join(blocked).join("in the way")).unwrap();
            }
            let reason = download_from(&dir, &model, copy).expect_err(name);
            assert!(!reason.contains("GitHub"), "{name}: {reason}");
            assert!(asked.lock().unwrap().is_empty(), "{name}: {reason}");
            assert_eq!(state_in(&dir, &model), State::Failed(reason), "{name}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_state_stays_downloading_while_the_backup_takes_over() {
        let (dir, go) = (folder("backup state"), Arc::new(AtomicBool::new(false)));
        let model = big_model(refusing("404 Not Found"));
        let copy = copy_of(paused(&go));
        let (mut started, mut from_copy) = (false, false);
        std::thread::scope(|s| {
            let running = s.spawn(|| download_from(&dir, &model, copy));
            while !running.is_finished() {
                match state_in(&dir, &model) {
                    State::Downloading { done, total } => {
                        assert!(done <= total && total == model.size, "{done} of {total}");
                        started = true;
                        // Only the backup sends any bytes.
                        if done > 0 {
                            from_copy = true;
                            go.store(true, Ordering::Relaxed);
                        }
                    }
                    State::NotDownloaded if !started => {}
                    State::Ready if from_copy => {}
                    other => panic!("shown during the download: {other:?}"),
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(running.join().unwrap(), Ok(()));
        });
        assert!(from_copy, "the backup was seen downloading");
        assert_eq!(state_in(&dir, &model), State::Ready);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_part_longer_than_the_model_is_started_over() {
        let (dir, model) = (folder("stale"), model(serve()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(part_in(&dir, &model), [BODY, b"x"].concat()).unwrap();
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(std::fs::read(dir.join("model.gguf")).unwrap(), BODY);
        assert!(!part_in(&dir, &model).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_complete_part_is_checked_without_fetching_and_a_delete_clears_the_failure() {
        let (dir, model) = (folder("complete"), model(NOWHERE));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(part_in(&dir, &model), BODY.to_ascii_uppercase()).unwrap();
        let reason = download_in(&dir, &model).unwrap_err();
        assert!(reason.contains("damaged"), "{reason}");
        assert_eq!(state_in(&dir, &model), State::Failed(reason));
        assert_eq!(delete_in(&dir, &model), Ok(()));
        assert_eq!(state_in(&dir, &model), State::NotDownloaded);
        std::fs::write(part_in(&dir, &model), BODY).unwrap();
        assert_eq!(download_in(&dir, &model), Ok(()));
        assert_eq!(state_in(&dir, &model), State::Ready);
        assert_eq!(download_in(&dir, &model), Ok(()), "a ready model is not fetched again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_model_cut_short_after_its_check_is_not_ready_and_is_replaced() {
        let (dir, model) = (folder("short model"), model(serve()));
        std::fs::create_dir_all(&dir).unwrap();
        for left in [0, BODY.len() - 1] {
            std::fs::write(dir.join("model.gguf"), &BODY[..left]).unwrap();
            assert_eq!(state_in(&dir, &model), State::NotDownloaded, "{left} bytes");
            assert_eq!(download_in(&dir, &model), Ok(()), "{left} bytes");
            assert_eq!(std::fs::read(dir.join("model.gguf")).unwrap(), BODY);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn deleting_a_file_held_open_says_it_is_in_use() {
        use std::os::windows::fs::OpenOptionsExt;
        let (dir, model) = (folder("held"), model(NOWHERE));
        std::fs::create_dir_all(&dir).unwrap();
        for path in [dir.join("model.gguf"), part_in(&dir, &model)] {
            std::fs::write(&path, BODY).unwrap();
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
            let reason = delete_in(&dir, &model).unwrap_err();
            assert!(reason.contains("Test") && reason.contains("in use"), "{reason}");
            assert!(path.exists());
            drop(held);
            assert_eq!(delete_in(&dir, &model), Ok(()));
            assert!(!path.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
