//! Installing Pavii Memory into `<app_dir>/pavii-memory`: a pinned `uv`, with it Python and the packages of
//! the lock file, then the search models. `ready` is written last. A stopped setup goes on where it was.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use gpui::App;

use super::root;
use crate::voice::download::{self, State as Download};
use crate::voice::models::Model;

/// The packages of the lock file, about; elsewhere than Windows, the largest of the other systems.
#[cfg(windows)]
const PACKAGES: u64 = 309_000_000;
#[cfg(not(windows))]
const PACKAGES: u64 = 326_000_000;
/// What setup downloads, about: the packages, the search models (529 MB) and `uv` (16 MB). The page shows it.
pub const SIZE: u64 = PACKAGES + 545_000_000;
/// Room asked for beyond `SIZE`. Installed: packages about 0.8 GB, models 0.53, Python and `uv` about 0.2; with
/// `SIZE`, about 1.6 GB is asked for.
const SPARE: u64 = 750_000_000;
const PYTHON: &str = "3.12";
const LOCK: &str = include_str!("../../distribution/pavii-memory/requirements.lock");
/// Pavii Memory itself, as `app/` holds it.
const FILES: [(&str, &[u8]); 8] = [
    ("LICENSE", include_bytes!("../../vendor/pavii-memory/LICENSE")),
    ("NOTICE", include_bytes!("../../vendor/pavii-memory/NOTICE")),
    ("package.json", include_bytes!("../../vendor/pavii-memory/package.json")),
    ("src/cli.mjs", include_bytes!("../../vendor/pavii-memory/src/cli.mjs")),
    ("src/config.mjs", include_bytes!("../../vendor/pavii-memory/src/config.mjs")),
    ("src/hook.mjs", include_bytes!("../../vendor/pavii-memory/src/hook.mjs")),
    ("src/saver.mjs", include_bytes!("../../vendor/pavii-memory/src/saver.mjs")),
    ("src/start.mjs", include_bytes!("../../vendor/pavii-memory/src/start.mjs")),
];
/// Inherited variables `uv` and `tar` do not get: settings of the user's own uv and pip, and keys.
const REMOVED_ENV: [&str; 9] = ["HINDSIGHT_", "PAVII_MEMORY_", "UV_", "PIP_", "ANTHROPIC_", "CLAUDE_", "OPENAI_", "GOOGLE_", "GEMINI_"];
/// `download.rs` asks a second address when the first fails. There is none: curl refuses this one unread.
const NO_BACKUP: &str = "file:///";
const STEPS: u8 = 4;

const fn pinned(name: &'static str, size: u64, sha256: &'static str, url: &'static str) -> Model {
    Model { id: name, name, languages: "", size, sha256, licence: "", attribution: None, recommended: false, url }
}

#[cfg(all(windows, target_arch = "x86_64"))]
static UV: Option<Model> = Some(pinned(
    "uv",
    15_809_813,
    "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
    "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-pc-windows-msvc.zip",
));
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
static UV: Option<Model> = Some(pinned(
    "uv",
    14_761_448,
    "9f29a3f22aff771cb5695eb5e3f77e359177e6d09ea0278b0aa3928ec6b63fb1",
    "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-aarch64-apple-darwin.tar.gz",
));
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
static UV: Option<Model> = Some(pinned(
    "uv",
    17_300_110,
    "5ef099434875a9c9178db4c6d058b829f9b0619aaf9258ee38dec848acc216b9",
    "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-x86_64-unknown-linux-gnu.tar.gz",
));
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
static UV: Option<Model> = Some(pinned(
    "uv",
    16_372_297,
    "8c02faed8eca1fba99194a9ee56c4795ff78d894bb28559cc2898257d7a88fef",
    "https://github.com/astral-sh/uv/releases/download/0.14.0/uv-aarch64-unknown-linux-gnu.tar.gz",
));
#[cfg(not(any(
    all(windows, target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64"))
)))]
static UV: Option<Model> = None;

macro_rules! bge {
    ($file:literal) => {
        concat!("https://huggingface.co/Xenova/bge-base-en-v1.5/resolve/4d6cd88e18e51a5e020c2c305726d76ada9c03cf/", $file)
    };
}
macro_rules! minilm {
    ($file:literal) => {
        concat!("https://huggingface.co/Xenova/ms-marco-MiniLM-L-6-v2/resolve/a09144355adeed5f58c8ed011d209bf8ee5a1fec/", $file)
    };
}

/// Each with its folder under `models/`.
static MODELS: [(&str, Model); 12] = [
    ("embeddings", pinned("model.onnx", 435_811_539, "9bc579acdba21c253c62a9bf866891355a63ffa3442b52c8a37d75b2ccb91848", bge!("onnx/model.onnx"))),
    ("embeddings", pinned("config.json", 717, "d83c21fa7366994560727112ef0a31d8a2ec1c280c2a3e66326fdb877f64c91e", bge!("config.json"))),
    ("embeddings", pinned("special_tokens_map.json", 125, "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3", bge!("special_tokens_map.json"))),
    ("embeddings", pinned("tokenizer.json", 711_396, "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66", bge!("tokenizer.json"))),
    ("embeddings", pinned("tokenizer_config.json", 366, "9261e7d79b44c8195c1cada2b453e55b00aeb81e907a6664974b4d7776172ab3", bge!("tokenizer_config.json"))),
    ("embeddings", pinned("vocab.txt", 231_508, "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3", bge!("vocab.txt"))),
    ("reranker", pinned("model.onnx", 90_992_115, "c623d0bcb99f4622beb413eaef00cfbe5db20df9f1dd982da4b4f26022881870", minilm!("onnx/model.onnx"))),
    ("reranker", pinned("config.json", 824, "d827779a72d27ae68cf878a6fc2e954542663fe21ca515d9f4783fc96be2d37e", minilm!("config.json"))),
    ("reranker", pinned("special_tokens_map.json", 125, "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3", minilm!("special_tokens_map.json"))),
    ("reranker", pinned("tokenizer.json", 711_396, "d241a60d5e8f04cc1b2b3e9ef7a4921b27bf526d9f6050ab90f9267a1f9e5c66", minilm!("tokenizer.json"))),
    ("reranker", pinned("tokenizer_config.json", 1242, "0b29c7bfc889e53b36d9dd3e686dd4300f6525110eaa98c76a5dafceb2029f53", minilm!("tokenizer_config.json"))),
    ("reranker", pinned("vocab.txt", 231_508, "07eced375cec144d27c900241f3e339478dec958f92fddbc551f295c992038a3", minilm!("vocab.txt"))),
];

/// Where one setup gets its things; tests give their own.
struct Sources {
    uv: Option<&'static Model>,
    /// The `uv` program inside the unpacked archive.
    program: &'static str,
    models: &'static [(&'static str, Model)],
    size: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub step: u8,
    pub steps: u8,
    /// Bytes of a download; both 0 in a step that has none to count.
    pub done: u64,
    pub total: u64,
    /// What the step does.
    pub words: &'static str,
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Never started, finished (see `is_done`) or cancelled.
    Idle,
    Running(Progress),
    /// Short words for the page: no path, no output of a tool.
    Failed(String),
}

/// Whether setup finished for the packages and search models this app pins.
pub fn is_done(app_dir: &Path) -> bool {
    std::fs::read_to_string(root(app_dir).join("ready")).is_ok_and(|hash| hash == ready_hash())
}

/// For each app start: once setup has finished, `app/` holds this app's copy of Pavii Memory.
pub fn refresh_app(app_dir: &Path) -> Result<(), String> {
    let root = root(app_dir);
    if root.join("ready").is_file() { write_app(&root) } else { Ok(()) }
}

pub struct Setup {
    app_dir: PathBuf,
    sources: Sources,
    state: Mutex<State>,
    cancel: AtomicBool,
    /// The quit hook is in place.
    hooked: AtomicBool,
}

impl Setup {
    /// Fetches and writes nothing.
    pub fn new(app_dir: PathBuf) -> Self {
        let program = if cfg!(windows) {
            "uv.exe"
        } else if cfg!(target_os = "macos") {
            "uv-aarch64-apple-darwin/uv"
        } else if cfg!(target_arch = "aarch64") {
            "uv-aarch64-unknown-linux-gnu/uv"
        } else {
            "uv-x86_64-unknown-linux-gnu/uv"
        };
        Self::from(app_dir, Sources { uv: UV.as_ref(), program, models: &MODELS, size: SIZE })
    }

    fn from(app_dir: PathBuf, sources: Sources) -> Self {
        Setup { app_dir, sources, state: Mutex::new(State::Idle), cancel: AtomicBool::new(false), hooked: AtomicBool::new(false) }
    }

    pub fn state(&self) -> State {
        self.lock().clone()
    }

    /// Runs setup on a thread of its own; `state` says how it goes. Refused while one runs.
    pub fn start(self: &Arc<Self>, cx: &mut App) -> Result<(), String> {
        if !self.hooked.swap(true, Ordering::Relaxed) {
            let setup = self.clone();
            // Else `uv` or curl outlives the app and writes on.
            cx.on_app_quit(move |_| {
                setup.stop();
                async {}
            })
            .detach();
        }
        self.claim()?;
        let setup = self.clone();
        std::thread::spawn(move || {
            // A failure is kept in the state.
            let _ = setup.work();
        });
        Ok(())
    }

    /// Asks a running setup to end; returns at once.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Cancels and waits for it to end, never over a second.
    pub fn stop(&self) {
        self.cancel();
        let deadline = Instant::now() + Duration::from_secs(1);
        while matches!(self.state(), State::Running(_)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn claim(&self) -> Result<(), String> {
        let mut state = self.lock();
        if matches!(*state, State::Running(_)) {
            return Err("Setup is already running".into());
        }
        self.cancel.store(false, Ordering::Relaxed);
        *state = State::Running(Progress { step: 1, steps: STEPS, done: 0, total: 0, words: "downloading the installer" });
        Ok(())
    }

    /// The whole setup; only after `claim`.
    fn work(&self) -> Result<(), String> {
        let result = self.install();
        *self.lock() = match &result {
            Err(reason) if !self.cancelled() => State::Failed(reason.clone()),
            _ => State::Idle,
        };
        result
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn go_on(&self) -> Result<(), String> {
        if self.cancelled() { Err("Setup was cancelled".into()) } else { Ok(()) }
    }

    fn step(&self, step: u8, words: &'static str, total: u64) {
        *self.lock() = State::Running(Progress { step, steps: STEPS, done: 0, total, words });
    }

    fn done(&self, bytes: u64) {
        if let State::Running(progress) = &mut *self.lock() {
            progress.done = bytes.min(progress.total);
        }
    }

    fn install(&self) -> Result<(), String> {
        let Some(uv) = self.sources.uv else { return Err("Pavii Memory does not run on this kind of computer yet".into()) };
        let root = root(&self.app_dir);
        let cache = root.join("cache");
        std::fs::create_dir_all(&cache).map_err(unwritable)?;
        self.room(&root)?;
        // From here the engine is not whole until the end.
        clear(&root.join("ready"))?;

        self.step(1, "downloading the installer", uv.size);
        self.fetch(&cache, uv, 0, "the installer")?;
        self.unpack(&cache, uv)?;

        self.step(2, "installing the engine", 0);
        self.packages(&root)?;

        let total = self.sources.models.iter().map(|(_, model)| model.size).sum();
        self.step(3, "downloading the search models", total);
        let mut before = 0;
        for (folder, model) in self.sources.models {
            self.fetch(&root.join("models").join(folder), model, before, "the search models")?;
            before += model.size;
            self.done(before);
        }

        self.go_on()?;
        self.step(4, "finishing", 0);
        write_app(&root)?;
        // Only downloads; what stays behind does no harm.
        let _ = std::fs::remove_dir_all(&cache);
        let written = root.join("ready.tmp");
        std::fs::write(&written, ready_hash()).and_then(|()| std::fs::rename(&written, root.join("ready"))).map_err(unwritable)
    }

    /// Refuses before anything is fetched when the drive is too full.
    fn room(&self, root: &Path) -> Result<(), String> {
        // What an earlier try installed counts. Not `cache/`: the engine's files are links into it.
        let have: u64 = ["python", "engine", "models"].iter().map(|name| bytes_in(&root.join(name))).sum();
        let need = self.sources.size.saturating_sub(have).saturating_add(SPARE);
        match crate::update::free_space(root) {
            Some(free) if free < need => {
                let gb = |n: u64| n as f64 / 1e9;
                Err(format!("Not enough disk space: setup needs {:.1} GB free, and {:.1} GB is free", gb(need), gb(free)))
            }
            _ => Ok(()),
        }
    }

    /// One pinned file into `folder`; `before` is what the step has already counted.
    fn fetch(&self, folder: &Path, model: &Model, before: u64, what: &str) -> Result<(), String> {
        self.go_on()?;
        // `download_from` takes a file under its final name by its size alone.
        let file = folder.join(model.file());
        if file.is_file() && !download::hashed(&file).is_ok_and(|(_, hash)| hash == model.sha256) {
            gone(std::fs::remove_file(&file))?;
        }
        let result = std::thread::scope(|scope| {
            let running = scope.spawn(|| download::download_from(folder, model, NO_BACKUP));
            while !running.is_finished() {
                // Again each time: a download just started has nothing to cancel yet.
                if self.cancelled() {
                    download::cancel_in(folder, model);
                }
                if let Download::Downloading { done, .. } = download::state_in(folder, model) {
                    self.done(before + done);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            running.join().unwrap_or_else(|_| Err(String::new()))
        });
        self.go_on()?;
        result.map_err(|why| {
            if why.contains("damaged") {
                "A downloaded file did not match its checksum and was deleted".into()
            } else if why.contains("not enough space") {
                format!("Not enough disk space to download {what}")
            } else {
                format!("Could not download {what}. Check the connection and try again")
            }
        })
    }

    fn unpack(&self, cache: &Path, uv: &Model) -> Result<(), String> {
        let failed = || "The installer could not be unpacked".to_owned();
        // Given as input: Windows' tar cannot take every user name as an argument.
        let archive = std::fs::File::open(cache.join(uv.file())).map_err(|_| failed())?;
        let mut tar = clean(&crate::update::system("tar"));
        tar.current_dir(cache).args([if cfg!(windows) { "-xf" } else { "-xzf" }, "-"]).stdin(archive).stderr(Stdio::null());
        if self.run(tar).map_err(|_| failed())? { Ok(()) } else { Err(failed()) }
    }

    /// Python, the engine's environment and the packages of the lock file, all by `uv`.
    fn packages(&self, root: &Path) -> Result<(), String> {
        let cache = root.join("cache");
        let engine = root.join("engine");
        let lock = cache.join("requirements.lock");
        std::fs::write(&lock, LOCK).map_err(unwritable)?;
        // A stopped try may have left half a package; what arrived is in the cache.
        gone(std::fs::remove_dir_all(&engine))?;
        let venv: [&OsStr; 7] = ["venv".as_ref(), "--no-config".as_ref(), "--no-project".as_ref(), "--managed-python".as_ref(), "--python".as_ref(), PYTHON.as_ref(), engine.as_ref()];
        self.uv(root, &venv)?;
        // `--no-deps`: the lock leaves out a dependency of the engine on purpose. `pip sync` has no such flag;
        // into the new, empty environment `install` does the same.
        let install: [&OsStr; 11] = [
            "pip".as_ref(),
            "install".as_ref(),
            "--no-config".as_ref(),
            "--no-deps".as_ref(),
            "--require-hashes".as_ref(),
            "--only-binary".as_ref(),
            ":all:".as_ref(),
            "--python".as_ref(),
            engine.as_ref(),
            "-r".as_ref(),
            lock.as_ref(),
        ];
        self.uv(root, &install)
    }

    fn uv(&self, root: &Path, args: &[&OsStr]) -> Result<(), String> {
        let cache = root.join("cache");
        let log = cache.join("uv.log");
        let said = std::fs::File::create(&log).map_err(unwritable)?;
        let mut uv = clean(&cache.join(self.sources.program));
        uv.args(args)
            .current_dir(&cache)
            .env("UV_CACHE_DIR", cache.join("uv"))
            .env("UV_PYTHON_INSTALL_DIR", root.join("python"))
            // Nothing of this Python in the user's PATH folder or the Windows registry.
            .env("UV_PYTHON_INSTALL_BIN", "0")
            .env("UV_PYTHON_INSTALL_REGISTRY", "0")
            .stdin(Stdio::null())
            .stderr(said);
        if self.run(uv).map_err(|_| "The installer could not be started. Antivirus software may have blocked it".to_owned())? {
            return Ok(());
        }
        // Read for its kind only: it names folders, and may name a proxy with its password.
        let said = std::fs::read(&log).unwrap_or_default();
        Err(if String::from_utf8_lossy(&said).contains("Hash mismatch") {
            "A package did not match its expected checksum".into()
        } else {
            "The engine could not be installed. Check the connection and try again".into()
        })
    }

    /// Whether the child exited 0. A cancel ends it and everything it started.
    fn run(&self, mut command: Command) -> std::io::Result<bool> {
        if self.cancelled() {
            return Ok(false);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command.stdout(Stdio::null()).spawn()?;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status.success() && !self.cancelled());
            }
            if self.cancelled() {
                end_tree(&mut child);
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn end_tree(child: &mut Child) {
    #[cfg(unix)]
    // SAFETY: the child leads a group of its own and is not reaped yet, so the id is still its.
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    #[cfg(windows)]
    let _ = crate::spawn::command(crate::update::system("taskkill"))
        .args(["/T", "/F", "/PID", &child.id().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

fn removed(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.ends_with("_API_KEY") || REMOVED_ENV.iter().any(|prefix| upper.starts_with(prefix))
}

fn clean(program: &Path) -> Command {
    let mut command = crate::spawn::command(program);
    for (name, _) in std::env::vars_os() {
        if removed(&name.to_string_lossy()) {
            command.env_remove(&name);
        }
    }
    command
}

/// What `ready` holds: one hash over the lock file and the search models' pins.
pub(crate) fn ready_hash() -> String {
    hash_of(LOCK, &MODELS)
}

fn hash_of(lock: &str, models: &[(&str, Model)]) -> String {
    let pins: String = models.iter().map(|(_, model)| model.sha256).collect();
    crate::update::sha256(format!("{lock}{pins}").as_bytes())
}

/// Without the path: the reason is shown on the page.
fn unwritable(e: std::io::Error) -> String {
    format!("Pavii Memory's files could not be written ({})", e.kind())
}

/// A removal, where nothing to remove is fine.
fn gone(removed: std::io::Result<()>) -> Result<(), String> {
    match removed {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(unwritable(e)),
        _ => Ok(()),
    }
}

/// Removes the file, link or folder at `path`, if any; what a link points to stays.
fn clear(path: &Path) -> Result<(), String> {
    gone(std::fs::symlink_metadata(path).and_then(|meta| {
        // A link to a folder is not `is_dir` here; Windows removes it as a folder.
        if meta.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path)) }
    }))
}

/// The size of the files under `folder`; links are not followed.
fn bytes_in(folder: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(folder) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => bytes_in(&entry.path()),
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

/// Makes `app/` hold exactly `FILES`. Each file is swapped in whole, since a hook may be reading it.
fn write_app(root: &Path) -> Result<(), String> {
    let app = root.join("app");
    for folder in [app.clone(), app.join("src")] {
        // A link or a file in the folder's place goes itself; nothing is written through it.
        if std::fs::symlink_metadata(&folder).is_ok_and(|meta| !meta.is_dir()) {
            gone(std::fs::remove_file(&folder).or_else(|_| std::fs::remove_dir(&folder)))?;
        }
        std::fs::create_dir_all(&folder).map_err(unwritable)?;
        for entry in std::fs::read_dir(&folder).map_err(unwritable)? {
            let entry = entry.map_err(unwritable)?;
            let path = entry.path();
            let Ok(name) = path.strip_prefix(&app) else { continue };
            let kind = entry.file_type().map_err(unwritable)?;
            let wanted = if kind.is_dir() { name == Path::new("src") } else { kind.is_file() && FILES.iter().any(|(file, _)| name == Path::new(file)) };
            if !wanted {
                gone(if kind.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path).or_else(|_| std::fs::remove_dir(&path)) })?;
            }
        }
    }
    for (name, bytes) in FILES {
        let file = app.join(name);
        if std::fs::read(&file).is_ok_and(|old| old == bytes) {
            continue;
        }
        let new = app.join(format!("{name}.new"));
        std::fs::write(&new, bytes).and_then(|()| std::fs::rename(&new, &file)).map_err(unwritable)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::sync::atomic::AtomicUsize;

    const WEIGHTS: &[u8] = b"not really a search model\n";
    const UNREACHED: &str = "Could not download the search models. Check the connection and try again";
    const DAMAGED: &str = "A downloaded file did not match its checksum and was deleted";
    /// Part of addresses and of the installer's output; no reason may show it.
    const SECRET: &str = "token-7c1e";

    /// A loopback site with the stand-in installer and one model, and a home to set up. The installer is a
    /// script that notes its arguments and environment under `log/`. There, `<command>.mismatch` makes it
    /// report a wrong package, `<command>.fail` something else, `<command>.killed` ends it from outside
    /// and `<command>.hang` makes it stay, with a child of its own.
    struct Fake {
        dir: PathBuf,
        setup: Setup,
        asked: Arc<AtomicUsize>,
    }

    impl Fake {
        fn new(tag: &str, size: u64, served: &'static [u8]) -> Self {
            let dir = std::env::temp_dir().join(format!("h0x-ade memory setup \u{e9} {tag} {}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("log")).unwrap();
            let (archive, program) = archive(&dir.join("pack"));
            let asked = Arc::new(AtomicUsize::new(0));
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let site = format!("http://{}/", listener.local_addr().unwrap());
            let (count, uv) = (asked.clone(), archive.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut request = Vec::new();
                    let mut byte = [0];
                    while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                        request.push(byte[0]);
                    }
                    count.fetch_add(1, Ordering::Relaxed);
                    let body = if request.starts_with(b"GET /uv.archive") { &uv[..] } else { served };
                    let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = stream.write_all(body);
                }
            });
            let model = |file: &str, bytes: &[u8]| pinned("test", bytes.len() as u64, crate::update::sha256(bytes).leak(), format!("{site}{file}").leak());
            let sources = Sources {
                uv: Some(Box::leak(Box::new(model("uv.archive", &archive)))),
                program,
                models: Box::leak(Box::new([("embeddings", model("model.onnx", WEIGHTS))])),
                size,
            };
            let setup = Setup::from(dir.join("home"), sources);
            Fake { dir, setup, asked }
        }

        fn run(&self) -> Result<(), String> {
            self.setup.claim()?;
            self.setup.work()
        }

        fn root(&self) -> PathBuf {
            root(&self.dir.join("home"))
        }

        fn flag(&self, name: &str) -> PathBuf {
            self.dir.join("log").join(name)
        }

        fn log(&self, name: &str) -> String {
            String::from_utf8_lossy(&std::fs::read(self.flag(name)).unwrap_or_default()).into_owned()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// The stand-in installer packed as a release is, and where it lands.
    fn archive(folder: &Path) -> (Vec<u8>, &'static str) {
        #[cfg(windows)]
        let (program, script) = (
            "uv.cmd",
            [
                "@echo off",
                "set \"log=%~dp0..\\..\\..\\log\"",
                ">>\"%log%\\calls.txt\" echo %*",
                "set >\"%log%\\env.txt\"",
                "if exist \"%log%\\%~1.hang\" goto hang",
                "if exist \"%log%\\%~1.mismatch\" goto mismatch",
                "if exist \"%log%\\%~1.fail\" goto fail",
                "if exist \"%log%\\%~1.killed\" exit /b -1073741510",
                "exit /b 0",
                ":fail",
                "echo error: http://me:token-7c1e@proxy refused, see C:\\Users\\me 1>&2",
                "exit /b 2",
                ":mismatch",
                "echo error: Hash mismatch for a package 1>&2",
                "exit /b 1",
                ":hang",
                "cd /d \"%log%\"",
                "start \"\" /b cmd /c \"ping -n 4 127.0.0.1 >nul & echo x>survived\"",
                ":wait",
                "ping -n 2 127.0.0.1 >nul",
                "goto wait",
                "",
            ]
            .join("\r\n"),
        );
        #[cfg(unix)]
        let (program, script) = (
            "uv-test/uv",
            [
                "#!/bin/sh",
                "log=\"$(dirname \"$0\")/../../../../log\"",
                "echo \"$*\" >>\"$log/calls.txt\"",
                "env >\"$log/env.txt\"",
                "if [ -f \"$log/$1.hang\" ]; then (sleep 2; : >\"$log/survived\") & while :; do sleep 0.05; done; fi",
                "if [ -f \"$log/$1.mismatch\" ]; then echo 'error: Hash mismatch for a package' >&2; exit 1; fi",
                "if [ -f \"$log/$1.fail\" ]; then echo 'error: http://me:token-7c1e@proxy refused, see /home/me' >&2; exit 2; fi",
                "if [ -f \"$log/$1.killed\" ]; then kill -9 $$; fi",
                "exit 0",
                "",
            ]
            .join("\n"),
        );
        let file = folder.join(program);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, script).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let mut tar = crate::spawn::command(crate::update::system("tar"));
        tar.current_dir(folder).args([if cfg!(windows) { "-cf" } else { "-czf" }, "uv.archive", program]);
        assert!(tar.status().unwrap().success());
        (std::fs::read(folder.join("uv.archive")).unwrap(), program)
    }

    #[test]
    fn setup_installs_in_order_writes_ready_last_and_keeps_app_as_built() {
        let fake = Fake::new("whole", 1000, WEIGHTS);
        let (home, root) = (fake.dir.join("home"), fake.root());
        assert!(!home.exists() && fake.asked.load(Ordering::Relaxed) == 0, "nothing before the start");
        assert_eq!(fake.run(), Ok(()));
        assert_eq!(fake.setup.state(), State::Idle);
        assert!(is_done(&home));
        assert_eq!(std::fs::read(root.join("models").join("embeddings").join("model.onnx")).unwrap(), WEIGHTS);
        assert!(!root.join("cache").exists());
        let calls = fake.log("calls.txt");
        let calls: Vec<&str> = calls.lines().collect();
        assert!(calls[0].starts_with("venv --no-config --no-project --managed-python --python 3.12 "), "{calls:?}");
        assert!(calls[1].starts_with("pip install --no-config --no-deps --require-hashes --only-binary :all: --python "), "{calls:?}");
        let env = fake.log("env.txt");
        assert!(env.lines().any(|line| line.starts_with("UV_CACHE_DIR=") && line.contains("pavii-memory")), "{env}");

        std::fs::write(root.join("app").join("src").join("cli.mjs"), "old").unwrap();
        std::fs::write(root.join("app").join("src").join("gone.mjs"), "old").unwrap();
        assert_eq!(refresh_app(&home), Ok(()));
        for (name, bytes) in FILES {
            assert!(std::fs::read(root.join("app").join(name)).unwrap() == bytes, "{name}");
        }
        assert!(!root.join("app").join("src").join("gone.mjs").exists());
    }

    #[test]
    fn a_wrong_file_or_package_gives_a_plain_reason_and_no_ready() {
        let damaged = Fake::new("damaged", 1000, b"not really a search MODEL\n");
        let reason = damaged.run().unwrap_err();
        assert_eq!(reason, "A downloaded file did not match its checksum and was deleted");
        assert_eq!(damaged.setup.state(), State::Failed(reason));
        let folder = damaged.root().join("models").join("embeddings");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
        assert!(!damaged.root().join("ready").exists());

        let package = Fake::new("package", 1000, WEIGHTS);
        std::fs::write(package.flag("pip.mismatch"), "").unwrap();
        assert_eq!(package.run(), Err("A package did not match its expected checksum".into()));
        assert!(!package.root().join("ready").exists() && !package.root().join("models").exists());
    }

    #[test]
    fn a_full_drive_is_said_before_anything_is_fetched() {
        let fake = Fake::new("full", u64::MAX / 2, WEIGHTS);
        let reason = fake.run().unwrap_err();
        assert!(reason.starts_with("Not enough disk space: setup needs ") && reason.ends_with(" GB is free"), "{reason}");
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_cancel_ends_the_installer_and_its_child_and_the_next_start_finishes() {
        let fake = Fake::new("cancel", 1000, WEIGHTS);
        std::fs::write(fake.flag("venv.hang"), "").unwrap();
        std::thread::scope(|scope| {
            let running = scope.spawn(|| fake.run());
            let start = Instant::now();
            while !fake.flag("env.txt").exists() {
                assert!(start.elapsed() < Duration::from_secs(10), "{:?}", fake.setup.state());
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(fake.run(), Err("Setup is already running".into()));
            assert!(matches!(fake.setup.state(), State::Running(Progress { step: 2, .. })));
            let start = Instant::now();
            fake.setup.stop();
            running.join().unwrap().unwrap_err();
            assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        });
        assert_eq!(fake.setup.state(), State::Idle);
        std::thread::sleep(Duration::from_secs(4));
        assert!(!fake.flag("survived").exists(), "the installer's child lived on");
        std::fs::remove_file(fake.flag("venv.hang")).unwrap();
        assert_eq!(fake.run(), Ok(()));
        assert!(is_done(&fake.dir.join("home")));
    }

    #[test]
    fn the_installer_gets_no_key_and_no_settings_of_the_users_uv_or_pip() {
        for name in ["UV_INDEX_URL", "uv_cache_dir", "PIP_INDEX_URL", "ANTHROPIC_API_KEY", "OPENROUTER_API_KEY", "CLAUDE_CODE_OAUTH_TOKEN"] {
            assert!(removed(name), "{name}");
        }
        for name in ["PATH", "HOME", "SystemRoot", "HTTPS_PROXY", "TEMP"] {
            assert!(!removed(name), "{name}");
        }
    }

    /// A loopback site with a secret in its address, and the requests it got. `answer` writes the whole answer.
    fn site(answer: impl Fn(&str, &mut TcpStream) + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/{SECRET}/", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                    request.push(byte[0]);
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                log.lock().unwrap().push(request.clone());
                answer(&request, &mut stream);
            }
        });
        (address, asked)
    }

    /// Where a request wants the file to go on from.
    fn from(request: &str) -> Option<usize> {
        let request = request.to_ascii_lowercase();
        request.lines().find_map(|line| line.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse().ok())
    }

    /// Answers with `body` from where the request wants it, but stops after `send` bytes.
    fn reply(request: &str, stream: &mut TcpStream, body: &[u8], send: usize) {
        let start = from(request).unwrap_or(0);
        let status = if start > 0 { format!("206 Partial Content\r\nContent-Range: bytes {start}-{}/{}", body.len() - 1, body.len()) } else { "200 OK".into() };
        let body = &body[start..];
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(&body[..send.min(body.len())]);
    }

    /// The pinned `bytes` at `url`.
    fn file(url: String, bytes: &[u8]) -> Model {
        pinned("test", bytes.len() as u64, crate::update::sha256(bytes).leak(), url.leak())
    }

    /// Everything under `folder` with what it holds; links are named, not followed.
    fn tree(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let (name, kind) = (PathBuf::from(entry.file_name()), entry.file_type().unwrap());
            if kind.is_dir() {
                found.extend(tree(&entry.path()).into_iter().map(|(inner, bytes)| (name.join(inner), bytes)));
                found.insert(name, b"<folder>".to_vec());
            } else if kind.is_file() {
                found.insert(name, std::fs::read(entry.path()).unwrap());
            } else {
                found.insert(name, b"<link>".to_vec());
            }
        }
        found
    }

    /// What `app/` must hold, as `tree` gives it.
    fn built_in() -> BTreeMap<PathBuf, Vec<u8>> {
        let files = FILES.map(|(name, bytes)| (PathBuf::from(name), bytes.to_vec()));
        files.into_iter().chain([(PathBuf::from("src"), b"<folder>".to_vec())]).collect()
    }

    /// A folder link that needs no special rights: a junction on Windows.
    fn link(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(crate::spawn::command("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success());
    }

    /// `reason` is fit for the page, which also gets it from the state, and setup does not count as done.
    fn check_failed(fake: &Fake, reason: &str) {
        assert_eq!(fake.setup.state(), State::Failed(reason.to_owned()));
        assert!(!reason.is_empty());
        for told in ["/", "\\", "http", "127.0.0.1", SECRET, "curl", "tar:", "h0x-ade", "error:"] {
            assert!(!reason.contains(told), "{told} in: {reason}");
        }
        assert!(!is_done(&fake.dir.join("home")) && !fake.root().join("ready").exists(), "{reason}");
    }

    /// Whether `reached` came true within 10 seconds.
    fn wait_for(reached: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !reached() {
            if start.elapsed() > Duration::from_secs(10) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// Runs setup, cancels it once `reached`, and gives the last state before that.
    fn cancel_when(fake: &Fake, reached: impl Fn() -> bool) -> State {
        let (came, state, took) = std::thread::scope(|scope| {
            let running = scope.spawn(|| fake.run());
            let came = wait_for(reached);
            let state = fake.setup.state();
            let start = Instant::now();
            fake.setup.stop();
            assert!(start.elapsed() < Duration::from_secs(2), "stop took {:?}", start.elapsed());
            running.join().unwrap().unwrap_err();
            (came, state, start.elapsed())
        });
        assert!(came, "never got there: {state:?}");
        assert!(took < Duration::from_secs(3), "{took:?}");
        assert_eq!(fake.setup.state(), State::Idle, "a cancel is no failure");
        assert!(!is_done(&fake.dir.join("home")) && !fake.root().join("ready").exists());
        state
    }

    #[test]
    fn the_real_setup_creates_nothing_until_it_is_started() {
        let home = std::env::temp_dir().join(format!("h0x-ade memory setup untouched {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let setup = Setup::new(home.clone());
        assert_eq!(setup.state(), State::Idle);
        assert!(!is_done(&home));
        assert_eq!(refresh_app(&home), Ok(()));
        setup.cancel();
        setup.stop();
        assert_eq!(setup.state(), State::Idle);
        drop(setup);
        assert!(!home.exists());
    }

    #[test]
    fn every_failed_model_download_has_a_plain_reason_and_the_next_try_finishes() {
        let mut fake = Fake::new("downloads", 1000, WEIGHTS);
        let (address, _) = site(|request, stream| {
            if request.contains("/missing/") {
                let _ = write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            } else if request.contains("/empty/") {
                reply(request, stream, b"", 0);
            } else if request.contains("/short/") {
                reply(request, stream, &WEIGHTS[..5], 5);
            } else if request.contains("/long/") {
                reply(request, stream, &WEIGHTS.repeat(2), usize::MAX);
            } else if request.contains("/cut/") {
                reply(request, stream, WEIGHTS, 10);
            } else {
                reply(request, stream, WEIGHTS, usize::MAX);
            }
        });
        let folder = fake.root().join("models").join("embeddings");
        // A cut download comes last: its part is right and is kept.
        let cases: [(&str, &[&str]); 6] = [("refused", &[UNREACHED]), ("missing", &[UNREACHED]), ("short", &[DAMAGED]), ("empty", &[DAMAGED, UNREACHED]), ("long", &[DAMAGED, UNREACHED]), ("cut", &[UNREACHED])];
        for (case, reasons) in cases {
            // Nothing listens on port 1.
            let address = if case == "refused" { format!("http://127.0.0.1:1/{SECRET}/") } else { address.clone() };
            fake.setup.sources.models = Box::leak(Box::new([("embeddings", file(format!("{address}{case}/model.onnx"), WEIGHTS))]));
            let reason = fake.run().unwrap_err();
            assert!(reasons.contains(&reason.as_str()), "{case}: {reason}");
            check_failed(&fake, &reason);
            assert!(!folder.join("model.onnx").exists(), "{case}");
            assert!(case == "cut" || bytes_in(&folder) == 0, "{case}: something wrong was kept");
        }
        fake.setup.sources.models = Box::leak(Box::new([("embeddings", file(format!("{address}whole/model.onnx"), WEIGHTS))]));
        assert_eq!(fake.run(), Ok(()));
        assert_eq!(std::fs::read(folder.join("model.onnx")).unwrap(), WEIGHTS);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 1, "the installer is fetched once for all tries");
    }

    #[test]
    fn an_installer_that_is_not_the_pinned_one_is_deleted_and_never_run() {
        let mut fake = Fake::new("wrong installer", 1000, WEIGHTS);
        let right = fake.setup.sources.uv.unwrap();
        let zeros: &'static str = "0".repeat(64).leak();
        for (case, size, sha256) in [("other bytes", right.size, zeros), ("too short", right.size + 1, right.sha256), ("too long", right.size - 1, right.sha256)] {
            fake.setup.sources.uv = Some(Box::leak(Box::new(pinned("test", size, sha256, right.url))));
            let reason = fake.run().unwrap_err();
            assert!(reason == DAMAGED || (case == "too long" && reason == "Could not download the installer. Check the connection and try again"), "{case}: {reason}");
            check_failed(&fake, &reason);
            assert!(tree(&fake.root().join("cache")).is_empty(), "{case}: the file is still there");
            assert!(!fake.flag("calls.txt").exists(), "{case}: it was run");
            assert!(!fake.root().join("models").exists(), "{case}: setup went on");
        }
        fake.setup.sources.uv = Some(right);
        assert_eq!(fake.run(), Ok(()));
    }

    #[test]
    fn an_archive_that_is_broken_or_lacks_the_installer_gives_a_plain_reason() {
        let mut fake = Fake::new("archive", 1000, WEIGHTS);
        let (right, program) = (fake.setup.sources.uv.unwrap(), fake.setup.sources.program);
        let whole = std::fs::read(fake.dir.join("pack").join("uv.archive")).unwrap();
        // Ends inside the script, on Windows too, where the archive is not compressed.
        let cut = whole[..(whole.len() / 2).min(600)].to_vec();
        let garbage = b"not an archive".to_vec();
        let served = [garbage.clone(), cut.clone()];
        let (address, _) = site(move |request, stream| reply(request, stream, &served[usize::from(request.contains("/cut/"))], usize::MAX));
        for (case, bytes) in [("garbage", garbage), ("cut", cut)] {
            fake.setup.sources.uv = Some(Box::leak(Box::new(file(format!("{address}{case}/uv.archive"), &bytes))));
            let reason = fake.run().unwrap_err();
            assert_eq!(reason, "The installer could not be unpacked", "{case}");
            check_failed(&fake, &reason);
        }
        fake.setup.sources.uv = Some(right);
        fake.setup.sources.program = "elsewhere/uv";
        let reason = fake.run().unwrap_err();
        assert_eq!(reason, "The installer could not be started. Antivirus software may have blocked it");
        check_failed(&fake, &reason);
        assert!(!fake.flag("calls.txt").exists() && !fake.root().join("models").exists());

        fake.setup.sources.program = program;
        assert_eq!(fake.run(), Ok(()));
    }

    #[test]
    fn an_installer_that_fails_or_is_killed_stops_setup_there_and_shows_none_of_its_output() {
        let fake = Fake::new("installer fails", 1000, WEIGHTS);
        for command in ["venv", "pip"] {
            for how in ["fail", "killed"] {
                let flag = fake.flag(&format!("{command}.{how}"));
                std::fs::write(&flag, "").unwrap();
                let reason = fake.run().unwrap_err();
                assert_eq!(reason, "The engine could not be installed. Check the connection and try again");
                check_failed(&fake, &reason);
                let calls = fake.log("calls.txt");
                assert!(calls.lines().last().unwrap().starts_with(command), "{command}.{how}: {calls}");
                assert!(!fake.root().join("models").exists());
                std::fs::remove_file(&flag).unwrap();
            }
        }
        assert_eq!(fake.run(), Ok(()));
        assert_eq!(fake.asked.load(Ordering::Relaxed), 2, "the installer and the model, once each");
    }

    #[test]
    fn a_folder_that_cannot_be_written_gives_a_plain_reason_at_the_first_and_the_last_step() {
        let fake = Fake::new("unwritable", 1000, WEIGHTS);
        let root = fake.root();
        std::fs::create_dir_all(root.parent().unwrap()).unwrap();
        std::fs::write(&root, "a file").unwrap();
        let reason = fake.run().unwrap_err();
        assert!(reason.starts_with("Pavii Memory's files could not be written ("), "{reason}");
        check_failed(&fake, &reason);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0);
        std::fs::remove_file(&root).unwrap();

        std::fs::create_dir_all(root.join("ready.tmp")).unwrap();
        let reason = fake.run().unwrap_err();
        assert!(reason.starts_with("Pavii Memory's files could not be written ("), "{reason}");
        check_failed(&fake, &reason);
    }

    #[test]
    fn an_early_cancel_fetches_nothing_an_idle_one_does_no_harm_and_stop_never_waits_long() {
        let fake = Fake::new("early cancel", 1000, WEIGHTS);
        fake.setup.claim().unwrap();
        fake.setup.cancel();
        fake.setup.work().unwrap_err();
        assert_eq!(fake.setup.state(), State::Idle);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0);
        assert!(!fake.root().join("ready").exists());

        fake.setup.cancel();
        fake.setup.stop();
        assert_eq!(fake.run(), Ok(()), "a cancel from before does not count");

        // A setup that does not end.
        fake.setup.claim().unwrap();
        let start = Instant::now();
        fake.setup.stop();
        assert!((Duration::from_millis(900)..Duration::from_secs(2)).contains(&start.elapsed()), "{:?}", start.elapsed());
    }

    #[test]
    fn a_cancel_while_the_installer_or_the_packages_arrive_ends_soon_and_the_next_start_finishes() {
        let mut fake = Fake::new("cancel early steps", 1000, WEIGHTS);
        let bytes = std::fs::read(fake.dir.join("pack").join("uv.archive")).unwrap();
        let go = Arc::new(AtomicBool::new(false));
        let (served, open) = (bytes.clone(), go.clone());
        let (address, asked) = site(move |request, stream| {
            if open.load(Ordering::Relaxed) {
                reply(request, stream, &served, usize::MAX);
            } else {
                reply(request, stream, &served, 100);
                // Silent until curl is gone.
                let _ = stream.read(&mut [0]);
            }
        });
        fake.setup.sources.uv = Some(Box::leak(Box::new(file(format!("{address}uv.archive"), &bytes))));
        let state = cancel_when(&fake, || !asked.lock().unwrap().is_empty());
        assert!(matches!(state, State::Running(Progress { step: 1, steps: 4, .. })), "{state:?}");
        assert!(!fake.flag("calls.txt").exists());

        go.store(true, Ordering::Relaxed);
        std::fs::write(fake.flag("pip.hang"), "").unwrap();
        let state = cancel_when(&fake, || fake.log("calls.txt").contains("pip install"));
        assert!(matches!(state, State::Running(Progress { step: 2, done: 0, total: 0, .. })), "{state:?}");
        assert!(!fake.root().join("models").exists());

        std::fs::remove_file(fake.flag("pip.hang")).unwrap();
        assert_eq!(fake.run(), Ok(()));
        assert!(is_done(&fake.dir.join("home")));
        assert_eq!(asked.lock().unwrap().len(), 2, "a whole installer is not fetched again");
    }

    #[test]
    fn a_cancel_among_the_models_keeps_what_arrived_and_the_next_start_fetches_only_the_rest() {
        const HALF: usize = 150_000;
        // Long enough that curl writes it out as it arrives.
        let big: Vec<u8> = (0..2 * HALF).map(|i| (i % 251) as u8).collect();
        let mut fake = Fake::new("cancel models", 1000, WEIGHTS);
        let go = Arc::new(AtomicBool::new(false));
        let (served, open) = (big.clone(), go.clone());
        let (address, asked) = site(move |request, stream| {
            if request.contains("/small/") {
                reply(request, stream, WEIGHTS, usize::MAX);
            } else if open.load(Ordering::Relaxed) {
                reply(request, stream, &served, usize::MAX);
            } else {
                reply(request, stream, &served, HALF);
                let _ = stream.read(&mut [0]);
            }
        });
        fake.setup.sources.models = Box::leak(Box::new([
            ("embeddings", file(format!("{address}small/model.onnx"), WEIGHTS)),
            ("reranker", file(format!("{address}big/model.onnx"), &big)),
        ]));
        let before = WEIGHTS.len() as u64;
        let state = cancel_when(&fake, || matches!(fake.setup.state(), State::Running(p) if p.step == 3 && p.done > before));
        let State::Running(progress) = state else { panic!("{state:?}") };
        assert_eq!(progress.total, before + big.len() as u64, "both models are counted");
        assert!(progress.done < progress.total, "{progress:?}");

        go.store(true, Ordering::Relaxed);
        assert_eq!(fake.run(), Ok(()));
        let models = fake.root().join("models");
        assert_eq!(std::fs::read(models.join("embeddings").join("model.onnx")).unwrap(), WEIGHTS);
        assert!(std::fs::read(models.join("reranker").join("model.onnx")).unwrap() == big);
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 3, "{asked:?}");
        assert!(asked[2].contains("/big/") && from(&asked[2]).is_some_and(|start| start > 0), "{asked:?}");
        assert_eq!(fake.asked.load(Ordering::Relaxed), 1, "the installer is fetched once");
    }

    #[gpui::test]
    fn a_started_setup_refuses_a_second_start_and_ends_when_the_app_quits(cx: &mut gpui::TestAppContext) {
        let mut fake = Fake::new("quit", 1000, WEIGHTS);
        let setup = Arc::new(std::mem::replace(&mut fake.setup, Setup::new(PathBuf::new())));
        let idle = || setup.state() == State::Idle;
        assert_eq!(cx.update(|cx| setup.start(cx)), Ok(()));
        assert!(wait_for(idle), "{:?}", setup.state());
        assert!(is_done(&fake.dir.join("home")));

        std::fs::write(fake.flag("venv.hang"), "").unwrap();
        assert_eq!(cx.update(|cx| setup.start(cx)), Ok(()));
        assert_eq!(cx.update(|cx| setup.start(cx)), Err("Setup is already running".into()));
        let hung = wait_for(|| fake.log("calls.txt").lines().count() == 3);
        let start = Instant::now();
        cx.quit();
        assert!(hung && wait_for(idle), "{:?}", setup.state());
        assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
        assert!(!is_done(&fake.dir.join("home")));
    }

    #[test]
    fn the_space_asked_for_is_less_what_is_installed_and_an_unknown_free_space_does_not_block() {
        // Exact to 500 bytes: they decide how the needed GB are rounded.
        let mut fake = Fake::new("space", 1_000_000_050_000_500 - SPARE, WEIGHTS);
        let put = |name: &str, bytes: usize| {
            let file = fake.root().join(name).join("inner").join("file");
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, vec![0; bytes]).unwrap();
        };
        put("cache", 5000);
        let reason = fake.run().unwrap_err();
        assert!(reason.starts_with("Not enough disk space: setup needs 1000000.1 GB free, and "), "{reason}");
        check_failed(&fake, &reason);
        put("python", 300);
        put("engine", 300);
        put("models", 400);
        let reason = fake.run().unwrap_err();
        assert!(reason.starts_with("Not enough disk space: setup needs 1000000.0 GB free, and "), "{reason}");
        assert_eq!(fake.asked.load(Ordering::Relaxed), 0);

        let nowhere = fake.dir.join("nowhere");
        assert_eq!(crate::update::free_space(&nowhere), None);
        assert_eq!(fake.setup.room(&nowhere), Ok(()));

        // More is there than setup brings.
        fake.setup.sources.size = 10;
        assert_eq!(fake.run(), Ok(()));
    }

    #[test]
    fn a_ready_of_another_lock_or_an_empty_one_is_not_done_and_setup_again_replaces_the_engine() {
        let fake = Fake::new("again", 1000, WEIGHTS);
        let (home, root) = (fake.dir.join("home"), fake.root());
        assert_eq!(fake.run(), Ok(()));
        for old in [String::new(), crate::update::sha256(b"an older lock")] {
            std::fs::write(root.join("ready"), &old).unwrap();
            assert!(!is_done(&home), "{old:?}");
            std::fs::create_dir_all(root.join("engine").join("Lib").join("old")).unwrap();
            std::fs::write(root.join("engine").join("Lib").join("old").join("gone.py"), "old").unwrap();
            assert_eq!(fake.run(), Ok(()));
            assert!(is_done(&home), "{old:?}");
            assert!(!root.join("engine").exists(), "the stand-in builds none, so this is the old one");
        }
        assert_eq!(fake.asked.load(Ordering::Relaxed), 4, "the installer three times, the model once");

        // The old engine is gone by then, so its `ready` must be too.
        std::fs::write(fake.flag("pip.fail"), "").unwrap();
        let reason = fake.run().unwrap_err();
        check_failed(&fake, &reason);
    }

    #[test]
    fn a_ready_of_other_model_pins_is_not_done() {
        let fake = Fake::new("other pins", 1000, WEIGHTS);
        let (home, ready) = (fake.dir.join("home"), fake.root().join("ready"));
        std::fs::create_dir_all(fake.root()).unwrap();
        std::fs::write(&ready, ready_hash()).unwrap();
        assert!(is_done(&home));
        // The same lock, one model of the same size at another revision.
        let other = [("embeddings", pinned("model.onnx", MODELS[0].1.size, MODELS[6].1.sha256, MODELS[0].1.url))];
        std::fs::write(&ready, hash_of(LOCK, &other)).unwrap();
        assert!(!is_done(&home));
    }

    #[test]
    fn a_file_of_the_right_size_and_wrong_bytes_is_fetched_again() {
        let fake = Fake::new("same size", 1000, WEIGHTS);
        let (cache, models) = (fake.root().join("cache"), fake.root().join("models").join("embeddings"));
        let uv = fake.setup.sources.uv.unwrap();
        for (folder, name, size) in [(&cache, uv.file(), uv.size), (&models, "model.onnx", WEIGHTS.len() as u64)] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join(name), vec![0; size as usize]).unwrap();
        }
        assert_eq!(fake.run(), Ok(()));
        assert_eq!(std::fs::read(models.join("model.onnx")).unwrap(), WEIGHTS);
        assert_eq!(fake.asked.load(Ordering::Relaxed), 2, "the installer and the model");
    }

    #[test]
    fn a_folder_in_the_place_of_ready_is_not_done_and_setup_repairs_it() {
        let fake = Fake::new("ready folder", 1000, WEIGHTS);
        let (home, ready) = (fake.dir.join("home"), fake.root().join("ready"));
        std::fs::create_dir_all(&ready).unwrap();
        assert!(!is_done(&home));
        assert_eq!(refresh_app(&home), Ok(()));
        assert!(!fake.root().join("app").exists());
        assert_eq!(fake.run(), Ok(()));
        assert!(is_done(&home));
    }

    #[test]
    fn a_refresh_makes_app_exactly_the_built_in_files_and_touches_nothing_outside() {
        let fake = Fake::new("refresh", 1000, WEIGHTS);
        let (home, app, outside) = (fake.dir.join("home"), fake.root().join("app"), fake.dir.join("outside"));
        let src = app.join("src");
        for folder in [&app, &outside.join("src")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for file in [app.join("LICENSE"), outside.join("LICENSE"), outside.join("theirs.txt"), outside.join("src").join("cli.mjs")] {
            std::fs::write(file, "theirs").unwrap();
        }
        let (untouched, before) = (tree(&outside), tree(&fake.root()));
        assert_eq!(refresh_app(&home), Ok(()));
        assert!(tree(&fake.root()) == before, "setup has not finished");
        // An older app's: its copy is refreshed too.
        std::fs::write(fake.root().join("ready"), "older").unwrap();

        let no_app = || std::fs::remove_dir_all(&app).unwrap();
        let no_src = || std::fs::remove_dir_all(&src).unwrap();
        let no_file = || std::fs::remove_file(app.join("LICENSE")).unwrap();
        let cases: [(&str, &dyn Fn()); 12] = [
            ("one wrong file", &|| {}),
            ("nothing wrong", &|| {}),
            ("no folder", &no_app),
            ("missing, empty and changed files", &|| {
                no_file();
                std::fs::write(app.join("NOTICE"), "").unwrap();
                std::fs::write(src.join("cli.mjs"), [FILES[3].1, b"\n"].concat()).unwrap();
            }),
            ("extra files and folders", &|| {
                std::fs::create_dir_all(src.join("node_modules").join("x")).unwrap();
                std::fs::create_dir_all(app.join("empty")).unwrap();
                for file in [src.join("node_modules").join("x").join("index.js"), src.join("LICENSE"), app.join("cli.mjs"), app.join(".hidden"), app.join("NOTICE.new")] {
                    std::fs::write(file, "extra").unwrap();
                }
            }),
            ("a folder for a file", &|| {
                no_file();
                std::fs::create_dir_all(app.join("LICENSE").join("deep")).unwrap();
                std::fs::write(app.join("LICENSE").join("deep").join("file"), "x").unwrap();
            }),
            ("a file for a folder", &|| {
                no_src();
                std::fs::write(&src, "x").unwrap();
            }),
            ("a file for app", &|| {
                no_app();
                std::fs::write(&app, "x").unwrap();
            }),
            ("a link for app", &|| {
                no_app();
                link(&outside, &app);
            }),
            ("a link for src", &|| {
                no_src();
                link(&outside.join("src"), &src);
            }),
            ("links for files and an extra one", &|| {
                no_file();
                link(&outside, &app.join("LICENSE"));
                link(&outside, &src.join("cli.mjs.new"));
                link(&outside, &app.join("extra"));
            }),
            ("a file shared with outside", &|| {
                no_file();
                std::fs::hard_link(outside.join("LICENSE"), app.join("LICENSE")).unwrap();
            }),
        ];
        let check = |case: &str| {
            assert_eq!(refresh_app(&home), Ok(()), "{case}");
            let now = tree(&app);
            assert!(now == built_in(), "{case}: {:?}", now.keys());
            assert!(tree(&outside) == untouched, "{case}: something outside changed");
        };
        for (case, spoil) in cases {
            spoil();
            check(case);
        }
        // Links to files need special rights on Windows.
        #[cfg(unix)]
        for target in [outside.join("src").join("cli.mjs"), outside.join("nothing")] {
            std::fs::remove_file(src.join("cli.mjs")).unwrap();
            link(&target, &src.join("cli.mjs"));
            link(&target, &src.join("cli.mjs.new"));
            check("a link to a file");
        }
    }

    #[test]
    fn the_built_in_files_are_all_of_the_vendored_ones() {
        let vendored = tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor").join("pavii-memory"));
        assert!(vendored == built_in(), "{:?}", vendored.keys());
    }

    #[test]
    fn a_home_with_spaces_an_apostrophe_and_other_alphabets_is_set_up() {
        let mut fake = Fake::new("names", 1000, WEIGHTS);
        let home = fake.dir.join("O'Brien  \u{8a18}\u{61b6} \u{43c}\u{43e}\u{439} \u{1f600}");
        fake.setup.app_dir = home.clone();
        assert_eq!(fake.run(), Ok(()));
        assert!(is_done(&home));
        assert_eq!(fake.log("calls.txt").lines().count(), 2);
        assert_eq!(std::fs::read(root(&home).join("models").join("embeddings").join("model.onnx")).unwrap(), WEIGHTS);
        assert_eq!(refresh_app(&home), Ok(()));
        assert!(tree(&root(&home).join("app")) == built_in());
    }

    #[test]
    fn an_inherited_key_or_uv_or_pip_setting_never_reaches_the_installer() {
        const CHILD: &str = "H0X_MEMORY_SETUP_ENV_CHILD";
        const INHERITED: &str = "from-outside-7c1e";
        if std::env::var_os(CHILD).is_none() {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command.args(["--exact", "memory::setup::tests::an_inherited_key_or_uv_or_pip_setting_never_reaches_the_installer", "--nocapture"]).env(CHILD, "1");
            for prefix in REMOVED_ENV {
                let (first, rest) = prefix.split_at(1);
                command.env(format!("{prefix}BIG"), INHERITED);
                command.env(format!("{}small", prefix.to_lowercase()), INHERITED);
                command.env(format!("{first}{}Mixed", rest.to_lowercase()), INHERITED);
            }
            for name in ["OPENROUTER_API_KEY", "groq_api_key", "Mistral_Api_Key", "UV_CACHE_DIR", "UV_PYTHON_INSTALL_DIR", "UV_INDEX_URL", "PIP_EXTRA_INDEX_URL"] {
                command.env(name, INHERITED);
            }
            let output = command.output().unwrap();
            let out = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        let fake = Fake::new("inherited", 1000, WEIGHTS);
        assert_eq!(fake.run(), Ok(()));
        let env = fake.log("env.txt");
        assert!(env.contains(CHILD), "the rest is passed on");
        let left: Vec<&str> = env.lines().filter(|line| line.contains(INHERITED)).collect();
        assert!(left.is_empty(), "{left:?}");
        let own: BTreeMap<&str, &str> = env.lines().filter_map(|line| line.split_once('=')).filter(|(name, _)| removed(name)).collect();
        let names: Vec<&str> = own.keys().copied().collect();
        assert_eq!(names, ["UV_CACHE_DIR", "UV_PYTHON_INSTALL_BIN", "UV_PYTHON_INSTALL_DIR", "UV_PYTHON_INSTALL_REGISTRY"]);
        assert!(own["UV_CACHE_DIR"].ends_with(&["pavii-memory", "cache", "uv"].join(std::path::MAIN_SEPARATOR_STR)), "{own:?}");
        assert!(own["UV_PYTHON_INSTALL_DIR"].ends_with(&["pavii-memory", "python"].join(std::path::MAIN_SEPARATOR_STR)), "{own:?}");
    }

    #[test]
    fn every_pinned_download_is_a_fixed_https_address_and_the_models_are_where_the_engine_looks() {
        let hex = |text: &str, length: usize| text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let mut total = 0;
        for model in MODELS.iter().map(|(_, model)| model).chain(UV.as_ref()) {
            assert!(model.url.starts_with("https://") && !model.url.contains("/main/") && !model.url.contains("latest"), "{}", model.url);
            assert!(hex(model.sha256, 64), "{}: {}", model.url, model.sha256);
            assert!(model.size > 0, "{}", model.url);
            total += model.size;
        }
        assert!(SIZE >= total, "the page would promise too little");
        if let Some(uv) = &UV {
            assert!(uv.url.contains("/releases/download/0.14.0/"), "{}", uv.url);
        }

        // `engine.rs` gives the engine `model.onnx` of each folder, and the folder for the tokenizer.
        let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (folder, model) in &MODELS {
            let revision = model.url.split_once("/resolve/").and_then(|(_, rest)| rest.split('/').next());
            assert!(revision.is_some_and(|revision| hex(revision, 40)), "{}", model.url);
            assert_eq!(model.name, model.file());
            folders.entry(*folder).or_default().push(model.file());
        }
        assert_eq!(folders.keys().copied().collect::<Vec<_>>(), ["embeddings", "reranker"]);
        for (folder, mut files) in folders {
            files.sort();
            assert_eq!(files, ["config.json", "model.onnx", "special_tokens_map.json", "tokenizer.json", "tokenizer_config.json", "vocab.txt"], "{folder}");
        }
    }

    #[test]
    fn the_lock_pins_every_package_with_hashes_and_leaves_out_the_second_claude_code() {
        assert!(!LOCK.contains('\r'), "its hash must be the same on every system");
        let whole = LOCK.replace("\\\n", " ");
        let mut names = Vec::new();
        for line in whole.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
            let Some((name, rest)) = line.split_once("==") else { panic!("not a pinned package: {line}") };
            let hashes: Vec<&str> = rest.split_whitespace().filter_map(|word| word.strip_prefix("--hash=")).collect();
            assert!(!hashes.is_empty(), "{name} has no hash");
            for hash in hashes {
                assert!(hash.strip_prefix("sha256:").is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())), "{name}: {hash}");
            }
            names.push(name.to_ascii_lowercase().replace('_', "-"));
        }
        for wanted in ["hindsight-api-slim", "onnxruntime", "tokenizers"] {
            assert!(names.iter().any(|name| name.split('[').next() == Some(wanted)), "{wanted} is missing");
        }
        assert!(!names.iter().any(|name| name.starts_with("claude-agent-sdk")));
    }
}
