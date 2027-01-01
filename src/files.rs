//! Watching the home folder for the files people and agents edit (settings,
//! keys, programs, themes, layouts, mods), so changes apply live without
//! looking at the disk on a timer. One OS watcher (FSEvents, inotify) for all.

use notify::{RecursiveMode, Watcher as _};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// What changed, relative to the home folder.
pub type Changed = Vec<PathBuf>;

#[derive(Clone)]
pub struct FileEvents {
    pub changes: async_channel::Receiver<Changed>,
    root: PathBuf,
    revisions: Arc<Mutex<Revisions>>,
}

#[derive(Default)]
struct Revisions {
    next: u64,
    all: u64,
    roots: std::collections::BTreeMap<PathBuf, u64>,
}

impl Revisions {
    fn changed(&mut self, changed: &Changed, rescan: bool) {
        if rescan {
            self.next += 1;
            self.all = self.next;
        }
        for root in changed.iter().filter_map(|path| mod_of(path).map(|name| PathBuf::from("mods").join(name))).collect::<HashSet<_>>() {
            self.next += 1;
            self.roots.insert(root, self.next);
        }
    }
}

impl FileEvents {
    #[cfg(test)]
    pub fn for_test(root: PathBuf) -> Self {
        let (_, changes) = async_channel::unbounded();
        Self { changes, root, revisions: Arc::new(Mutex::new(Revisions::default())) }
    }

    pub fn revision_provider(&self) -> impl Fn(&Path) -> Option<u64> + 'static {
        let base = self.root.clone();
        let revisions = self.revisions.clone();
        move |root| {
            let relative = root.strip_prefix(&base).ok()?;
            if relative.components().count() != 2 || !relative.starts_with("mods") {
                return None;
            }
            let mut revisions = revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let all = revisions.all;
            Some((*revisions.roots.entry(relative.to_path_buf()).or_insert(all)).max(all))
        }
    }
}

fn changes(base: &Path, event: notify::Result<notify::Event>) -> (Changed, bool) {
    let Ok(event) = event else { return (Vec::new(), true) };
    if !event.need_rescan() && matches!(event.kind, notify::EventKind::Access(_)) {
        return (Vec::new(), false);
    }
    let rescan = event.need_rescan() || event.paths.iter().any(|path| {
        base.starts_with(path) || path.strip_prefix(base).is_ok_and(|relative| relative.starts_with("mods") && mod_of(relative).is_none())
    });
    let changed = event.paths.iter().filter_map(|path| path.strip_prefix(base).ok())
        .filter(|path| watched(path)).map(Path::to_path_buf).collect();
    (changed, rescan)
}

/// Starts watching `home`; None if the OS watcher can't start (the app then
/// polls as before).
pub fn watch(home: &Path, #[cfg(test)] executor: gpui::BackgroundExecutor) -> Option<FileEvents> {
    static WATCHER: OnceLock<std::sync::Mutex<notify::RecommendedWatcher>> = OnceLock::new();
    let (tx, rx) = async_channel::unbounded();
    #[cfg(test)]
    let tx = test_notifications(tx, executor);
    let root = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
    let base = root.clone();
    let revisions = Arc::new(Mutex::new(Revisions::default()));
    let event_revisions = revisions.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let mut revisions = event_revisions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (changed, rescan) = changes(&base, event);
        revisions.changed(&changed, rescan);
        drop(revisions);
        if !changed.is_empty() {
            #[cfg(not(test))]
            let _ = tx.send_blocking(changed);
            #[cfg(test)]
            let _ = tx.send(changed);
        }
    })
    .map_err(|e| tracing::warn!("file watching unavailable ({e}); polling instead"))
    .ok()?;
    watcher.watch(&root, RecursiveMode::Recursive).map_err(|e| tracing::warn!("cannot watch {} ({e}); polling instead", root.display())).ok()?;
    WATCHER.set(std::sync::Mutex::new(watcher)).ok()?;
    Some(FileEvents { changes: rx, root, revisions })
}

// Native callbacks cannot wake GPUI's deterministic test scheduler directly.
#[cfg(test)]
fn test_notifications(tx: async_channel::Sender<Changed>, executor: gpui::BackgroundExecutor) -> std::sync::mpsc::Sender<Changed> {
    let (pending, events) = std::sync::mpsc::channel();
    let clock = executor.clone();
    executor.spawn(async move {
        while !tx.is_closed() {
            clock.timer(std::time::Duration::from_millis(10)).await;
            while let Ok(changed) = events.try_recv() {
                if tx.try_send(changed).is_err() { return; }
            }
        }
    }).detach();
    pending
}

/// The files that change what the app shows. The app's own state files
/// (view.json, shared.json, data/) change all the time and aren't.
fn watched(rel: &Path) -> bool {
    let mut parts = rel.components();
    let first = parts.next().and_then(|c| c.as_os_str().to_str()).unwrap_or_default();
    match first {
        "mods" => mod_file_counts(parts),
        "layouts" | "themes" => true,
        "settings.json" | "keys.json" | "programs.json" => parts.next().is_none(),
        _ => false,
    }
}

/// A change inside `mods/` that should reload a mod. The runtime writes its
/// typings and jsconfig into each mod on load, and editors drop hidden and
/// backup files: none of those are the mod's code.
fn mod_file_counts(rest: std::path::Components) -> bool {
    let mut rest = rest;
    let Some(name) = rest.next() else { return true };
    gpui_shell::application_file_counts(Path::new(name.as_os_str()))
        && gpui_shell::application_file_counts(rest.as_path())
}

/// Folders mods watch (`watchFolder`): one OS watcher each, shared by every
/// mod waiting on it. Bounded invalidations collect even while nobody waits.
struct Folder {
    /// None while it is still being set up.
    watcher: Option<std::sync::mpsc::Sender<()>>,
    /// Each with the panel that asked, if it named itself.
    waiters: Vec<(Option<String>, async_channel::Sender<Result<Vec<String>, String>>)>,
    pending: HashSet<String>,
}

static FOLDERS: OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Folder>>> = OnceLock::new();
/// Changes are batched this long (an editor's save is several events).
const BATCH: std::time::Duration = std::time::Duration::from_millis(150);
/// At most this many folders watched for mods at once; ones nothing waits on
/// make room.
const MAX_FOLDERS: usize = 64;
const MAX_PENDING: usize = 1024;
#[cfg(target_os = "linux")]
const MAX_DIRECTORIES: usize = 4096;

fn folders() -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, Folder>> {
    let registry = FOLDERS.get_or_init(Default::default);
    registry.lock().unwrap_or_else(|poisoned| {
        tracing::warn!("recovering poisoned folder watch registry");
        registry.clear_poison();
        poisoned.into_inner()
    })
}

/// The next changes under `path` (recursive), as absolute paths: at once if
/// some came since the last call, else when the next batch lands. `holder`
/// names a panel that shows one folder: asking for another ends its earlier wait.
pub async fn next_change(path: String, holder: Option<String>) -> Result<Vec<String>, String> {
    let root = Path::new(&path).canonicalize().map_err(|e| format!("{path}: {e}"))?;
    let (rx, first) = {
        let mut all = folders();
        if holder.is_some() {
            for (_, f) in all.iter_mut().filter(|(at, _)| **at != root) {
                f.waiters.retain(|(by, _)| *by != holder);
            }
        }
        let first = !all.contains_key(&root);
        if first {
            if all.len() >= MAX_FOLDERS {
                all.retain(|_, f| f.watcher.is_none() || f.waiters.iter().any(|(_, w)| !w.is_closed()));
            }
            if all.len() >= MAX_FOLDERS {
                return Err(format!("already watching {MAX_FOLDERS} folders"));
            }
            all.insert(root.clone(), Folder { watcher: None, waiters: Vec::new(), pending: HashSet::new() });
        }
        let f = all.get_mut(&root).unwrap();
        if !f.pending.is_empty() {
            return Ok(f.pending.drain().collect());
        }
        f.waiters.retain(|(_, w)| !w.is_closed());
        let (tx, rx) = async_channel::bounded(1);
        f.waiters.push((holder, tx));
        (rx, first)
    };
    // Outside the lock: git can take long here, and other folders must not wait for it.
    if first {
        let started = start_folder(&root);
        let mut all = folders();
        match started {
            Ok(watcher) => {
                if let Some(f) = all.get_mut(&root) {
                    f.watcher = Some(watcher);
                }
            }
            Err(why) => {
                for (_, w) in all.remove(&root).into_iter().flat_map(|f| f.waiters) {
                    let _ = w.try_send(Err(why.clone()));
                }
            }
        }
    }
    rx.recv().await.unwrap_or_else(|_| Err("stopped watching".to_owned()))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    const LS_FILES_ARGS: [&str; 6] = ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"];

    /// Run like the panels' background reads.
    pub(super) fn ls_files(root: &Path) -> std::process::Command {
        let mut command = std::process::Command::new("git");
        command.arg("-C").arg(root).args(crate::git_read::BASE).args(LS_FILES_ARGS);
        command
    }

    /// Git supplies its own ignore semantics, including global and nested rules.
    fn ignored_directories(root: &Path) -> HashSet<PathBuf> {
        let Ok(output) = ls_files(root).output() else {
            return HashSet::new();
        };
        if !output.status.success() {
            return HashSet::new();
        }
        output.stdout.split(|b| *b == 0).filter(|p| p.ends_with(b"/")).map(|p| root.join(path_from_bytes(p))).collect()
    }

    fn path_from_bytes(bytes: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }

    pub(super) fn watch_directories(root: &Path) -> Result<HashSet<PathBuf>, String> {
        let ignored = ignored_directories(root);
        let mut paths = HashSet::from([root.to_path_buf()]);
        let mut git_roots = HashSet::new();
        if let Ok(output) = std::process::Command::new("git").arg("-C").arg(root).args(["rev-parse", "--path-format=absolute", "--git-dir", "--git-common-dir"]).output()
            && output.status.success()
        {
            for line in output.stdout.split(|b| *b == b'\n').filter(|p| !p.is_empty()) {
                git_roots.insert(path_from_bytes(line));
            }
        }
        let mut todo = vec![root.to_path_buf()];
        for dir in &git_roots {
            if paths.insert(dir.clone()) {
                todo.push(dir.clone());
            }
        }
        while let Some(dir) = todo.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|t| t.is_dir()) || ignored.contains(&entry.path()) {
                    continue;
                }
                // Git's object database can dwarf the working tree. HEAD/index and refs
                // still invalidate git panels; objects themselves cannot change status.
                if (git_roots.contains(&dir) || dir.file_name().is_some_and(|n| n == ".git")) && entry.file_name() != "refs" && entry.file_name() != "info" {
                    continue;
                }
                if paths.insert(entry.path()) {
                    if paths.len() > MAX_DIRECTORIES {
                        return Err(format!("{} exceeds {MAX_DIRECTORIES} watch directories; live folder updates unavailable, use periodic refresh", root.display()));
                    }
                    todo.push(entry.path());
                }
            }
        }
        Ok(paths)
    }
}

fn watch_directories(root: &Path) -> Result<HashSet<PathBuf>, String> {
    #[cfg(target_os = "linux")]
    {
        linux::watch_directories(root)
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(HashSet::from([root.to_path_buf()]))
    }
}

fn folder_watch_mode() -> RecursiveMode {
    // Inotify consumes a watch per directory; FSEvents and Windows recurse natively.
    if cfg!(target_os = "linux") { RecursiveMode::NonRecursive } else { RecursiveMode::Recursive }
}

fn add_pending(pending: &mut HashSet<String>, root: &Path, paths: impl IntoIterator<Item = PathBuf>) {
    let root = root.to_string_lossy().into_owned();
    for path in paths {
        if pending.contains(&root) {
            break;
        }
        if pending.len() >= MAX_PENDING {
            // A root invalidation means refresh everything, not a partial path list.
            pending.clear();
            pending.insert(root.clone());
            break;
        }
        pending.insert(path.to_string_lossy().into_owned());
    }
}

fn collect_event(event: notify::Event, root: &Path, directories: &HashSet<PathBuf>, pending: &mut HashSet<String>, removed: &mut HashSet<PathBuf>) -> bool {
    if event.need_rescan() {
        pending.clear();
        pending.insert(root.to_string_lossy().into_owned());
        // With dropped events any directory may have been replaced.
        removed.extend(directories.iter().cloned());
        return true;
    }
    if matches!(event.kind, notify::EventKind::Remove(_) | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))) {
        removed.extend(event.paths.iter().filter(|p| directories.contains(*p)).cloned());
    }
    let refresh = event.paths.iter().any(|p| {
        p.file_name().is_some_and(|n| n == ".gitignore" || n == "exclude")
            || (matches!(event.kind, notify::EventKind::Create(_)) && p.is_dir())
            || (matches!(event.kind, notify::EventKind::Remove(_)) && directories.contains(p))
    }) || matches!(event.kind, notify::EventKind::Modify(notify::event::ModifyKind::Name(_)));
    add_pending(pending, root, event.paths);
    refresh
}

fn start_folder(root: &Path) -> Result<std::sync::mpsc::Sender<()>, String> {
    let mut directories = watch_directories(root).inspect_err(|e| tracing::warn!("{e}"))?;
    let (tx, events) = std::sync::mpsc::sync_channel(1024);
    let overflow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let lost = overflow.clone();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.as_ref().is_ok_and(|e| !e.need_rescan() && matches!(e.kind, notify::EventKind::Access(_))) {
            return;
        }
        if tx.try_send(event).is_err() {
            lost.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    })
    .map_err(|e| format!("cannot watch: {e}"))?;
    for path in &directories {
        watcher.watch(path, folder_watch_mode()).map_err(|e| format!("cannot watch {}: {e}", path.display()))?;
    }
    let root = root.to_path_buf();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        'watching: loop {
            if matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Disconnected)) {
                break;
            }
            let deadline = std::time::Instant::now() + BATCH;
            let mut pending = HashSet::new();
            let mut refresh = false;
            let mut removed = HashSet::new();
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                match events.recv_timeout(left) {
                    Ok(Ok(event)) => {
                        refresh |= collect_event(event, &root, &directories, &mut pending, &mut removed);
                    }
                    Ok(Err(_)) => {
                        removed.extend(directories.iter().cloned());
                        refresh = true;
                        pending.clear();
                        pending.insert(root.to_string_lossy().into_owned());
                    }
                    Err(_) => break,
                }
            }
            if overflow.swap(false, std::sync::atomic::Ordering::Relaxed) {
                removed.extend(directories.iter().cloned());
                refresh = true;
                pending.clear();
                pending.insert(root.to_string_lossy().into_owned());
            }
            if cfg!(target_os = "linux") && refresh {
                // Rescan off the notify callback thread: adding watches blocks on it.
                match watch_directories(&root) {
                    Ok(next) => {
                        // A removed inode can return at the same path before this batch
                        // finishes. Its descendants also lost their inotify watches.
                        let replaced = |path: &PathBuf| path.ancestors().any(|p| removed.contains(p));
                        for path in &directories {
                            if !next.contains(path) || replaced(path) {
                                let _ = watcher.unwatch(path);
                            }
                        }
                        for path in &next {
                            if directories.contains(path) && !replaced(path) {
                                continue;
                            }
                            if let Err(e) = watcher.watch(path, folder_watch_mode()) {
                                tracing::warn!("cannot watch {}: {e}; live folder updates unavailable, use periodic refresh", path.display());
                                folders().remove(&root);
                                break 'watching;
                            }
                        }
                        directories = next;
                    }
                    Err(e) => {
                        tracing::warn!("{e}");
                        // Do not leave a partial recursive watch pretending to be live.
                        let mut all = folders();
                        all.remove(&root);
                        break;
                    }
                }
            }
            if pending.is_empty() {
                continue;
            }
            if !deliver_pending(&root, pending) {
                break;
            }
        }
    });
    Ok(stop)
}

fn deliver_pending(root: &Path, pending: HashSet<String>) -> bool {
    let mut all = folders();
    let Some(f) = all.get_mut(root) else { return false };
    add_pending(&mut f.pending, root, pending.into_iter().map(PathBuf::from));
    f.waiters.retain(|(_, w)| !w.is_closed());
    if !f.waiters.is_empty() {
        let batch: Vec<_> = f.pending.drain().collect();
        for (_, w) in f.waiters.drain(..) {
            let _ = w.try_send(Ok(batch.clone()));
        }
    }
    true
}

/// Files the app writes into a mod's folder when the mod loads (editor configuration and
/// typings): never the mod's code, so never an edit. `rest` is the path inside the mod's folder.
pub fn is_generated_helper(rest: &Path) -> bool {
    let name = rest.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name == "gpui-kit.d.ts" || (name == "jsconfig.json" && rest.components().count() == 1)
}

/// Whether a changed path (relative to the home folder) is an edit of a mod, as opposed to the app
/// writing its own helper files. `known_mod`: the mod's folder already existed. A change of the
/// folder itself is only news when the folder is new: for one that exists it is the helper files
/// being added, which reload nothing.
pub fn counts_as_edit(changed: &Path, known_mod: bool) -> bool {
    let mut parts = changed.components();
    if parts.next().is_none_or(|c| c.as_os_str() != "mods") || parts.next().is_none() {
        return false;
    }
    let rest = parts.as_path();
    if rest.as_os_str().is_empty() {
        return !known_mod;
    }
    !is_generated_helper(rest)
}

/// Source file metadata, excluding generated editor helpers and directory mtimes.
pub type ModStamp = Option<std::collections::BTreeMap<PathBuf, (u64, Option<std::time::SystemTime>)>>;

pub fn mod_stamp(root: &Path) -> ModStamp {
    let mut stamp = std::collections::BTreeMap::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    let mut count = 0;
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            count += 1;
            if count > 4096 { return None; }
            let path = entry.path();
            let Ok(relative) = path.strip_prefix(root) else { continue };
            if !gpui_shell::application_file_counts(relative) { continue; }
            let meta = std::fs::metadata(&path).ok()?;
            if meta.is_dir() {
                if depth >= 8 { return None; }
                pending.push((path, depth + 1));
            } else if meta.is_file() {
                stamp.insert(relative.to_path_buf(), (meta.len(), meta.modified().ok()));
            }
        }
    }
    Some(stamp)
}

/// The mod a changed path belongs to (`mods/<name>/...`).
pub fn mod_of(rel: &Path) -> Option<String> {
    let mut parts = rel.components();
    (parts.next()?.as_os_str() == "mods").then_some(())?;
    parts.next()?.as_os_str().to_str().map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_apps_own_helper_files_are_not_mod_edits() {
        for helper in ["jsconfig.json", "gpui-kit.d.ts", "lib/gpui-kit.d.ts"] {
            assert!(is_generated_helper(Path::new(helper)), "{helper}");
            assert!(!counts_as_edit(&Path::new("mods/files").join(helper), true), "{helper}");
            assert!(!counts_as_edit(&Path::new("mods/files").join(helper), false), "{helper}");
        }
        // A jsconfig.json deeper in a mod is the author's.
        assert!(!is_generated_helper(Path::new("lib/jsconfig.json")));
        assert!(counts_as_edit(Path::new("mods/files/lib/jsconfig.json"), true));
        for code in ["main.js", "mod.json", "ui/panel.js", "icons/x.svg"] {
            assert!(!is_generated_helper(Path::new(code)), "{code}");
            assert!(counts_as_edit(&Path::new("mods/files").join(code), true), "{code}");
        }
    }

    #[test]
    fn a_known_mod_folder_changing_is_no_edit_but_a_new_one_is() {
        assert!(!counts_as_edit(Path::new("mods/files"), true), "its stub files were written");
        assert!(counts_as_edit(Path::new("mods/brand-new"), false), "a mod folder appeared");
        for other in ["mods", "layouts/main.json", "settings.json", ""] {
            assert!(!counts_as_edit(Path::new(other), false), "{other:?}");
        }
    }

    #[test]
    fn source_revisions_survive_closed_copies_and_rescan_invalidates_all() {
        let (_, changes) = async_channel::unbounded();
        let events = FileEvents {
            changes,
            root: PathBuf::from("/home/probe"),
            revisions: Default::default(),
        };
        let revision = events.revision_provider();
        let first = Path::new("/home/probe/mods/one");
        let other = Path::new("/home/probe/mods/other");
        assert_eq!(revision(first), Some(0));
        assert_eq!(revision(other), Some(0));
        events.revisions.lock().unwrap().changed(&vec!["mods/one/main.js".into()], false);
        assert_eq!(revision(first), Some(1));
        assert_eq!(revision(other), Some(0));
        // No copy registration is needed for a root edited while closed.
        events.revisions.lock().unwrap().changed(&vec!["mods/closed/main.js".into()], false);
        assert_eq!(revision(Path::new("/home/probe/mods/closed")), Some(2));
        let changed = Vec::new();
        events.revisions.lock().unwrap().changed(&changed, true);
        assert!(revision(first).unwrap() > 2);
        assert!(revision(other).unwrap() > 2);
        assert!(changed.is_empty(), "a rescan must not request mod hot reloads");
        assert_eq!(revision(Path::new("/outside")), None);
    }

    // HyperOx: a watcher revision belongs to exactly one mod folder. A folder whose name only
    // extends another (`a`, `ab`) keeps its own, and anything that is not a mod folder of this
    // home (deeper, shallower, `..`, a look-alike home, a relative path) has none and is walked.
    #[test]
    fn source_revisions_keep_prefix_related_mods_apart_and_answer_only_for_mod_folders() {
        let (_, changes) = async_channel::unbounded();
        let events = FileEvents { changes, root: PathBuf::from("/home/probe"), revisions: Default::default() };
        let revision = events.revision_provider();
        let a = Path::new("/home/probe/mods/a");
        let ab = Path::new("/home/probe/mods/ab");
        events.revisions.lock().unwrap().changed(&vec!["mods/a/main.js".into()], false);
        assert_eq!(revision(a), Some(1));
        assert_eq!(revision(ab), Some(0), "an edit in a is not an edit in ab");
        events.revisions.lock().unwrap().changed(&vec!["mods/ab/lib/part.js".into()], false);
        assert_eq!(revision(ab), Some(2));
        assert_eq!(revision(a), Some(1), "an edit in ab is not an edit in a");
        for root in ["/home/probe", "/home/probe/mods", "/home/probe/mods/a/lib", "/home/probe/../probe/mods/a", "/home/probeX/mods/a", "/home/probe/other/a", "mods/a", ""] {
            assert_eq!(revision(Path::new(root)), None, "{root}");
        }
    }

    // HyperOx: Windows spellings that are not the watched home's own (another case, a share, the
    // verbatim form) never borrow a mod's revision; they fall back to walking the folder.
    #[cfg(windows)]
    #[test]
    fn source_revisions_answer_only_for_the_homes_own_windows_spelling() {
        let (_, changes) = async_channel::unbounded();
        let events = FileEvents { changes, root: PathBuf::from(r"C:\Users\u\.config\h0x-ade"), revisions: Default::default() };
        let revision = events.revision_provider();
        let one = Path::new(r"C:\Users\u\.config\h0x-ade\mods\one");
        events.revisions.lock().unwrap().changed(&vec![PathBuf::from(r"mods\one\main.js")], false);
        assert_eq!(revision(one), Some(1));
        for root in [
            r"c:\users\u\.config\h0x-ade\mods\one",
            r"C:\Users\u\.config\h0x-ade\Mods\one",
            r"\\remote\share\h0x-ade\mods\one",
            r"\\?\C:\Users\u\.config\h0x-ade\mods\one",
            r"D:\Users\u\.config\h0x-ade\mods\one",
            r"C:\Users\u\.config\h0x-ade\mods\one\lib",
        ] {
            assert_eq!(revision(Path::new(root)), None, "{root}");
        }
    }

    #[test]
    fn unattributed_events_revalidate_code_without_reloading_mods() {
        let base = Path::new("/home/probe");
        let paths = vec![base.to_path_buf(), base.join("mods"), base.parent().unwrap().to_path_buf()];
        #[cfg(unix)]
        let paths = {
            use std::os::unix::ffi::OsStringExt;
            let mut paths = paths;
            paths.push(base.join("mods").join(std::ffi::OsString::from_vec(vec![0xff])));
            paths
        };
        let mut events: Vec<notify::Result<notify::Event>> = paths.into_iter()
            .map(|path| Ok(notify::Event::new(notify::EventKind::Any).add_path(path))).collect();
        events.push(Err(notify::Error::generic("missed events")));
        events.push(Ok(notify::Event::new(notify::EventKind::Any).set_flag(notify::event::Flag::Rescan)));
        for event in events {
            let mut revisions = Revisions::default();
            revisions.roots.insert("mods/one".into(), 0);
            revisions.roots.insert("mods/two".into(), 0);
            let (changed, rescan) = changes(base, event);
            revisions.changed(&changed, rescan);
            assert!(revisions.all > 0);
            assert!(!changed.contains(&PathBuf::from("mods/one")));
            assert!(!changed.contains(&PathBuf::from("mods/two")));
        }
    }

    #[test]
    fn rescan_keeps_real_edits_without_reloading_other_mods() {
        let base = Path::new("/home/probe");
        let mut revisions = Revisions::default();
        revisions.roots.insert("mods/one".into(), 0);
        revisions.roots.insert("mods/two".into(), 0);
        let event = notify::Event::new(notify::EventKind::Any)
            .set_flag(notify::event::Flag::Rescan)
            .add_path(base.join("mods/one/main.js"));
        let (changed, rescan) = changes(base, Ok(event));
        revisions.changed(&changed, rescan);
        assert_eq!(changed, vec![PathBuf::from("mods/one/main.js")]);
        assert!(revisions.all > 0);
        assert!(revisions.roots[Path::new("mods/one")] > revisions.all);
        assert_eq!(revisions.roots[Path::new("mods/two")], 0);
    }

    #[test]
    fn revision_provider_does_not_keep_receiver_alive_and_recovers_poison() {
        let (tx, changes) = async_channel::unbounded();
        let events = FileEvents {
            changes,
            root: PathBuf::from("/home/probe"),
            revisions: Default::default(),
        };
        let revision = events.revision_provider();
        let state = events.revisions.clone();
        drop(events);
        assert!(tx.is_closed());
        assert!(std::panic::catch_unwind(|| {
            let _lock = state.lock().unwrap();
            panic!("poison revision state");
        }).is_err());
        assert_eq!(revision(Path::new("/home/probe/mods/one")), Some(0));
    }

    #[gpui::test]
    fn native_notifications_reach_a_waiting_test_receiver(cx: &mut gpui::TestAppContext) {
        let (tx, rx) = async_channel::unbounded();
        let pending = test_notifications(tx, cx.background_executor.clone());
        let result = std::sync::Arc::new(std::sync::Mutex::new(None));
        let received = result.clone();
        cx.background_executor.spawn(async move {
            *received.lock().unwrap() = rx.recv().await.ok();
        }).detach();
        cx.run_until_parked();
        let paths = vec![PathBuf::from("settings.json")];
        let sent = paths.clone();
        std::thread::spawn(move || pending.send(sent).unwrap()).join().unwrap();
        cx.executor().advance_clock(std::time::Duration::from_millis(10));
        cx.run_until_parked();
        assert_eq!(*result.lock().unwrap(), Some(paths));
    }

    #[test]
    fn only_what_people_edit_counts() {
        assert!(watched(Path::new("settings.json")));
        assert!(watched(Path::new("mods/agents/main.js")));
        assert!(watched(Path::new("layouts/main.json")));
        assert!(!watched(Path::new("view.json")));
        assert!(!watched(Path::new("shared.json")));
        assert!(!watched(Path::new("data/x")));
        assert_eq!(mod_of(Path::new("mods/agents/main.js")).as_deref(), Some("agents"));
    }

    #[test]
    fn files_the_runtime_or_an_editor_writes_into_a_mod_do_not_reload_it() {
        assert!(watched(Path::new("mods/probe")));
        assert!(watched(Path::new("mods/probe/ui.js")));
        assert!(watched(Path::new("mods/probe/target/output.js")));
        assert!(watched(Path::new("mods/probe/lib/jsconfig.json")));
        assert!(!watched(Path::new("mods/probe/jsconfig.json")));
        assert!(!watched(Path::new("mods/probe/gpui-kit.d.ts")));
        assert!(!watched(Path::new("mods/probe/.main.js.swp")));
        assert!(!watched(Path::new("mods/probe/.vscode/settings.json")));
        assert!(!watched(Path::new("mods/probe/main.js~")));
        assert!(!watched(Path::new("mods/probe/lib/gpui-kit.d.ts")));
        assert!(!watched(Path::new("mods/probe/node_modules/x/index.js")));
        assert!(!watched(Path::new("mods/probe/.git/HEAD")));
        assert!(watched(Path::new("mods/probe/mod.json")));
        assert_eq!(mod_of(Path::new("layouts/main.json")), None);
    }

    #[test]
    fn pending_paths_deduplicate_and_overflow_to_a_root_invalidation() {
        let root = Path::new("/project");
        let mut pending = HashSet::new();
        add_pending(&mut pending, root, [root.join("same"), root.join("same")]);
        assert_eq!(pending.len(), 1);
        add_pending(&mut pending, root, (0..MAX_PENDING * 10).map(|i| root.join(i.to_string())));
        assert_eq!(pending, HashSet::from(["/project".to_owned()]));
    }

    fn test_repo(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("h0x-watch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(std::process::Command::new("git").arg("init").arg("-q").arg(&root).status().unwrap().success());
        root.canonicalize().unwrap()
    }

    // Backends may invalidate a parent rather than name every changed child.
    fn invalidates(changes: &[String], path: &Path) -> bool {
        changes.iter().any(|changed| path.starts_with(changed))
    }

    fn install_watch(root: &Path) {
        let mut wait = Box::pin(next_change(root.to_string_lossy().into_owned(), None));
        assert!(wait.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
    }

    fn wait_for_change(root: &Path, path: &Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let changes = block_on_until(next_change(root.to_string_lossy().into_owned(), None), deadline).unwrap();
            if invalidates(&changes, path) {
                return;
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn git_ignored_directories_are_pruned_but_tracked_files_and_refs_stay_watched() {
        let root = test_repo("ignore");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::create_dir_all(root.join("tracked")).unwrap();
        std::fs::write(root.join("tracked/keep"), "tracked").unwrap();
        assert!(std::process::Command::new("git").arg("-C").arg(&root).args(["add", "tracked/keep"]).status().unwrap().success());
        std::fs::write(root.join(".gitignore"), "target/\ntracked/\n").unwrap();
        let paths = watch_directories(&root).unwrap();
        assert!(!paths.contains(&root.join("target")));
        assert!(paths.contains(&root.join("src/nested")));
        assert!(paths.contains(&root.join("tracked")));
        assert!(paths.contains(&root.join(".git/refs/heads")));
        assert!(!paths.contains(&root.join(".git/objects")));
        assert!(paths.contains(&root.join(".git/info")));
        // Starting directly in an ignored folder still watches what was requested.
        assert!(watch_directories(&root.join("target")).unwrap().contains(&root.join("target/deep")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_repo_configured_fsmonitor_command_does_not_run_while_ignored_folders_are_still_pruned() {
        use std::os::unix::fs::PermissionsExt;
        let root = test_repo("fsmonitor");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        std::fs::write(root.join("a"), "t").unwrap();
        // An index, so git has something to ask the fsmonitor about.
        assert!(std::process::Command::new("git").arg("-C").arg(&root).args(["add", "a"]).status().unwrap().success());
        let hook = root.with_extension("fsmonitor-hook");
        let marker = root.with_extension("fsmonitor-ran");
        let _ = std::fs::remove_file(&marker);
        std::fs::write(&hook, format!("#!/bin/sh\ntouch '{}'\nexit 1\n", marker.display())).unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(std::process::Command::new("git").arg("-C").arg(&root).arg("config").arg("core.fsmonitor").arg(&hook).status().unwrap().success());
        let paths = watch_directories(&root).unwrap();
        assert!(!marker.exists(), "the repo's fsmonitor command ran");
        assert!(!paths.contains(&root.join("target")));
        assert!(paths.contains(&root.join(".git/refs/heads")));
        std::fs::remove_dir_all(&root).unwrap();
        let _ = std::fs::remove_file(&hook);
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn new_directories_and_changed_ignore_rules_update_live_watches() {
        use std::time::{Duration, Instant};
        let root = test_repo("dynamic");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        // Poll once to install the watch, then abandon the waiter like a closed mod.
        install_watch(&root);
        std::fs::create_dir_all(root.join("fresh/nested")).unwrap();
        // Delivery follows watch registration, not an assumed backend delay.
        wait_for_change(&root, &root.join("fresh/nested"));
        std::fs::write(root.join("fresh/nested/file"), "one").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if folders().get(&root).unwrap().pending.iter().any(|p| p.ends_with("nested/file")) {
                break;
            }
            assert!(Instant::now() < deadline, "new directory was not watched");
            std::thread::sleep(BATCH);
        }
        folders().get_mut(&root).unwrap().pending.clear();
        std::fs::write(root.join("target/deep/ignored"), "ignored").unwrap();
        std::thread::sleep(BATCH * 3);
        assert!(folders().get(&root).unwrap().pending.is_empty());
        std::fs::write(root.join(".gitignore"), "").unwrap();
        wait_for_change(&root, &root.join(".gitignore"));
        std::fs::write(root.join("target/deep/now-visible"), "yes").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if folders().get(&root).unwrap().pending.iter().any(|p| p.ends_with("now-visible")) {
                break;
            }
            assert!(Instant::now() < deadline, "ignore change did not update watches");
            std::thread::sleep(BATCH);
        }
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn abandoned_waiters_do_not_leave_an_unbounded_queue() {
        let root = test_repo("overflow");
        install_watch(&root);
        // Inject worker batches: native backends may coalesce real writes, so a
        // filesystem flood cannot deterministically exercise queue overflow.
        for i in 0..6000 {
            assert!(deliver_pending(&root, HashSet::from([root.join(format!("file-{i}")).to_string_lossy().into_owned()])));
        }
        let (pending, waiters) = {
            let all = folders();
            let folder = all.get(&root).unwrap();
            (folder.pending.clone(), folder.waiters.len())
        };
        assert_eq!(pending, HashSet::from([root.to_string_lossy().into_owned()]));
        assert_eq!(waiters, 0, "closed waiters must be removed on delivery");
        assert!(invalidates(&block_on(next_change(root.to_string_lossy().into_owned(), None)).unwrap(), &root));
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn separate_git_metadata_is_watched_without_its_object_tree() {
        let root = test_repo("separate");
        let git = root.with_extension("metadata");
        let _ = std::fs::remove_dir_all(&git);
        assert!(std::process::Command::new("git").arg("init").arg("-q").arg("--separate-git-dir").arg(&git).arg(&root).status().unwrap().success());
        let paths = watch_directories(&root).unwrap();
        assert!(paths.contains(&git));
        assert!(paths.contains(&git.join("refs/heads")));
        assert!(!paths.contains(&git.join("objects")));
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(git).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn oversized_trees_reject_instead_of_silently_missing_nested_changes() {
        let root = std::env::temp_dir().join(format!("h0x-watch-limit-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..MAX_DIRECTORIES {
            std::fs::create_dir_all(root.join(i.to_string())).unwrap();
        }
        assert!(watch_directories(&root).unwrap_err().contains("live folder updates unavailable"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn native_recursive_backends_register_only_the_root() {
        let root = test_repo("native-recursive");
        std::fs::create_dir_all(root.join("target/deep")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\n").unwrap();
        assert_eq!(folder_watch_mode(), RecursiveMode::Recursive);
        assert_eq!(watch_directories(&root).unwrap(), HashSet::from([root.clone()]));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn backend_rescan_invalidates_root_and_refreshes_watches() {
        let root = Path::new("/project");
        let mut pending = HashSet::from(["/project/stale".to_owned()]);
        let directories = HashSet::from([root.to_path_buf(), root.join("sub"), PathBuf::from("/external/git")]);
        let mut removed = HashSet::new();
        let event = notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan).add_path(root.join("partial"));
        assert!(collect_event(event, root, &directories, &mut pending, &mut removed));
        assert_eq!(pending, HashSet::from(["/project".to_owned()]));
        assert_eq!(removed, directories);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn exact_cap_counts_each_git_directory_once() {
        let root = test_repo("exact-cap");
        let count = watch_directories(&root).unwrap().len();
        for i in count..MAX_DIRECTORIES {
            std::fs::create_dir(root.join(format!("dir-{i}"))).unwrap();
        }
        assert_eq!(watch_directories(&root).unwrap().len(), MAX_DIRECTORIES);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn renamed_directory_and_descendants_keep_reporting_changes() {
        check_replaced_directory(true);
    }

    #[test]
    fn replaced_directory_and_descendants_keep_reporting_changes() {
        check_replaced_directory(false);
    }

    fn check_replaced_directory(rename: bool) {
        let root = test_repo(if rename { "renamed" } else { "replaced" });
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        install_watch(&root);
        // The old paths survive in the selected set, but now name new inodes.
        if rename {
            std::fs::rename(root.join("sub"), root.join("moved")).unwrap();
        } else {
            std::fs::remove_dir_all(root.join("sub")).unwrap();
        }
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        wait_for_change(&root, &root.join("sub"));
        std::fs::write(root.join("sub/deep/after"), "yes").unwrap();
        wait_for_change(&root, &root.join("sub/deep/after"));
        if rename {
            std::fs::write(root.join("moved/deep/after"), "yes").unwrap();
            wait_for_change(&root, &root.join("moved/deep/after"));
        }
        folders().remove(&root);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Drives a future to its end on this thread (the tests have no executor).
    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        block_on_until(f, std::time::Instant::now() + std::time::Duration::from_secs(10))
    }

    fn block_on_until<F: std::future::Future>(f: F, deadline: std::time::Instant) -> F::Output {
        use std::task::{Context, Poll, Wake, Waker};
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(std::sync::Arc::new(Unpark(std::thread::current())));
        let mut f = std::pin::pin!(f);
        loop {
            match f.as_mut().poll(&mut Context::from_waker(&waker)) {
                Poll::Ready(v) => return v,
                Poll::Pending => {
                    assert!(std::time::Instant::now() < deadline, "timed out waiting for a folder invalidation");
                    std::thread::park_timeout(std::time::Duration::from_millis(10));
                }
            }
        }
    }

    #[test]
    fn a_watched_folder_reports_changes_and_misses_none_between_waits() {
        let dir = test_repo("between-waits");
        let mut first = Box::pin(next_change(dir.to_string_lossy().into_owned(), None));
        assert!(first.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())).is_pending());
        std::fs::write(dir.join("a.md"), "one").unwrap();
        let changes = block_on(first).unwrap();
        if !invalidates(&changes, &dir.join("a.md")) {
            wait_for_change(&dir, &dir.join("a.md"));
        }
        // No waiter exists during this write. Wait for its actual delivery,
        // not a fixed sleep or an unrelated leftover batch from the first save.
        std::fs::write(dir.join("b.md"), "two").unwrap();
        wait_for_change(&dir, &dir.join("b.md"));
        folders().remove(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn stamp_dir(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("h0x-mod-stamp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn a_mod_stamp_is_none_for_a_missing_folder_and_empty_for_an_empty_one() {
        let root = stamp_dir("empty");
        assert_eq!(mod_stamp(&root), Some(Default::default()), "an empty mod has an empty stamp");
        assert_eq!(mod_stamp(&root.join("missing")), None, "a missing folder cannot prove anything");
        std::fs::write(root.join("file.js"), "").unwrap();
        assert_eq!(mod_stamp(&root.join("file.js")), None, "a file is not a mod folder");
        std::fs::write(root.join("empty.js"), "").unwrap();
        let stamp = mod_stamp(&root).unwrap();
        assert_eq!(stamp.get(Path::new("empty.js")).map(|s| s.0), Some(0), "an empty file still counts");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mod_stamp_changes_with_the_source_and_ignores_generated_helpers() {
        let root = stamp_dir("helpers");
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("main.js"), "one").unwrap();
        let before = mod_stamp(&root).unwrap();
        assert_eq!(before.keys().cloned().collect::<Vec<_>>(), [PathBuf::from("main.js")]);
        for helper in ["jsconfig.json", "gpui-kit.d.ts", "lib/gpui-kit.d.ts", ".hidden.js", "main.js~", "node_modules/a.js"] {
            std::fs::create_dir_all(root.join(helper).parent().unwrap()).unwrap();
            std::fs::write(root.join(helper), "x").unwrap();
        }
        assert_eq!(mod_stamp(&root), Some(before.clone()), "helpers, dot files, backups and node_modules are not the mod's source");
        // An author's jsconfig.json deeper in the mod is source.
        std::fs::write(root.join("lib/jsconfig.json"), "{}").unwrap();
        let deeper = mod_stamp(&root).unwrap();
        assert!(deeper.contains_key(Path::new("lib/jsconfig.json")));
        std::fs::write(root.join("main.js"), "two!").unwrap();
        assert_ne!(mod_stamp(&root).unwrap().get(Path::new("main.js")), deeper.get(Path::new("main.js")), "a saved edit changes the stamp");
        std::fs::remove_file(root.join("main.js")).unwrap();
        assert!(!mod_stamp(&root).unwrap().contains_key(Path::new("main.js")), "a deleted file leaves the stamp");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mod_stamp_gives_up_past_4096_entries() {
        let root = stamp_dir("count");
        for i in 0..4096 {
            std::fs::write(root.join(format!("{i}.js")), "").unwrap();
        }
        assert_eq!(mod_stamp(&root).map(|s| s.len()), Some(4096), "exactly the limit is scanned");
        // Ignored entries still cost a read.
        std::fs::write(root.join(".extra"), "").unwrap();
        assert_eq!(mod_stamp(&root), None, "one past the limit is an incomplete scan");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mod_stamp_gives_up_past_8_folders_deep() {
        let root = stamp_dir("depth");
        let mut deepest = root.clone();
        for level in 1..=8 {
            deepest = deepest.join(format!("d{level}"));
        }
        std::fs::create_dir_all(&deepest).unwrap();
        std::fs::write(deepest.join("leaf.js"), "x").unwrap();
        let stamp = mod_stamp(&root).expect("8 folders deep is scanned");
        assert_eq!(stamp.len(), 1, "folders themselves carry no stamp: {stamp:?}");
        std::fs::create_dir(deepest.join("d9")).unwrap();
        assert_eq!(mod_stamp(&root), None, "a ninth folder is too deep, even empty");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_mod_stamp_follows_links_and_gives_up_on_broken_or_looping_ones() {
        let root = stamp_dir("links");
        let outside = stamp_dir("links-outside");
        std::fs::write(outside.join("shared.js"), "12345").unwrap();
        std::fs::write(root.join("main.js"), "x").unwrap();
        std::os::unix::fs::symlink(outside.join("shared.js"), root.join("shared.js")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("lib")).unwrap();
        let stamp = mod_stamp(&root).unwrap();
        assert_eq!(stamp.get(Path::new("shared.js")).map(|s| s.0), Some(5), "a linked file is stamped by its target");
        assert!(stamp.contains_key(Path::new("lib/shared.js")), "a linked folder is scanned");

        std::os::unix::fs::symlink(root.join("gone.js"), root.join("broken.js")).unwrap();
        assert_eq!(mod_stamp(&root), None, "a broken link cannot prove the source is unchanged");
        std::fs::remove_file(root.join("broken.js")).unwrap();

        std::os::unix::fs::symlink(root.join("self.js"), root.join("self.js")).unwrap();
        assert_eq!(mod_stamp(&root), None, "a link to itself");
        std::fs::remove_file(root.join("self.js")).unwrap();

        std::os::unix::fs::symlink(&root, root.join("up")).unwrap();
        assert_eq!(mod_stamp(&root), None, "a folder loop stops at the depth limit");
        std::fs::remove_file(root.join("up")).unwrap();
        assert_eq!(mod_stamp(&root), Some(stamp), "the stamp is the same once the links are gone");

        std::fs::remove_dir_all(&root).unwrap();
        std::fs::remove_dir_all(&outside).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_mod_stamp_has_the_same_names_through_a_verbatim_path() {
        let root = stamp_dir("verbatim");
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("main.js"), "x").unwrap();
        std::fs::write(root.join(r"lib\util.js"), "y").unwrap();
        let verbatim = root.canonicalize().unwrap();
        assert!(verbatim.to_string_lossy().starts_with(r"\\?\"), "{verbatim:?}");
        let plain = mod_stamp(&root).unwrap();
        assert_eq!(mod_stamp(&verbatim), Some(plain.clone()), "a `\\\\?\\` root names the same files");
        assert!(plain.contains_key(Path::new(r"lib\util.js")));
        assert_eq!(mod_stamp(Path::new(r"\\?\C:\h0x-no-such-mod-folder")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    type Wait = std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<String>, String>>>>;

    /// One look at `wait`: None while it still waits.
    fn look(wait: &mut Wait) -> Option<Result<Vec<String>, String>> {
        match wait.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
            std::task::Poll::Ready(answer) => Some(answer),
            std::task::Poll::Pending => None,
        }
    }

    fn waiting(folder: &Path, holder: &str) -> Wait {
        let mut wait: Wait = Box::pin(next_change(folder.to_string_lossy().into_owned(), Some(holder.to_owned())));
        assert_eq!(look(&mut wait), None, "{holder} on {folder:?}");
        wait
    }

    // In a process of its own: the list of watched folders is one for the whole program.
    #[test]
    fn a_panel_that_moves_through_folders_watches_the_one_it_shows() {
        const NAME: &str = "files::tests::a_panel_that_moves_through_folders_watches_the_one_it_shows";
        const CHILD: &str = "H0X_ADE_TEST_WATCHED_FOLDERS";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", NAME, "--nocapture"]).env(CHILD, "1").output().unwrap();
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let root = std::env::temp_dir().join(format!("h0x-watch-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let folders_of: Vec<PathBuf> = (0..MAX_FOLDERS + 6)
            .map(|i| {
                let folder = root.join(format!("folder {i}"));
                std::fs::create_dir_all(&folder).unwrap();
                folder.canonicalize().unwrap()
            })
            .collect();
        let (a, b) = (&folders_of[0], &folders_of[1]);

        // A, B and back to A: each move ends the wait before it, and A's changes are not missed.
        let mut on_a = waiting(a, "changes");
        let mut on_b = waiting(b, "changes");
        assert_eq!(look(&mut on_a), Some(Err("stopped watching".into())));
        std::fs::write(a.join("while away"), "x").unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while folders().get(a).unwrap().pending.is_empty() {
            assert!(std::time::Instant::now() < end, "the change never came");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let back = block_on(next_change(a.to_string_lossy().into_owned(), Some("changes".into()))).unwrap();
        assert!(invalidates(&back, &a.join("while away")), "{back:?}");
        assert_eq!(look(&mut on_b), Some(Err("stopped watching".into())));

        // Two panels on one folder both hear of a change, and one that leaves does not end the other's wait.
        let mut files = waiting(a, "files");
        let mut changes = waiting(a, "changes");
        assert!(deliver_pending(a, HashSet::from(["one".to_owned()])));
        assert_eq!((look(&mut files), look(&mut changes)), (Some(Ok(vec!["one".into()])), Some(Ok(vec!["one".into()]))));
        let mut files = waiting(a, "files");
        let mut changes = waiting(a, "changes");
        let _on_b = waiting(b, "changes");
        assert_eq!(look(&mut changes), Some(Err("stopped watching".into())));
        assert_eq!(look(&mut files), None);

        // More folders than may be watched at once, one after another.
        let mut before = files;
        for folder in &folders_of[2..] {
            let wait = waiting(folder, "files");
            assert_eq!(look(&mut before), Some(Err("stopped watching".into())), "{folder:?}");
            before = wait;
        }
        drop(before);

        // As many panels as folders: one more is told so, until one of them goes.
        folders().clear();
        let mut held: Vec<Wait> = folders_of[..MAX_FOLDERS].iter().enumerate().map(|(i, f)| waiting(f, &format!("panel {i}"))).collect();
        let one_more = |holder: &str| next_change(folders_of[MAX_FOLDERS].to_string_lossy().into_owned(), Some(holder.into()));
        assert_eq!(block_on(one_more("another")), Err(format!("already watching {MAX_FOLDERS} folders")));
        assert!(held.iter_mut().all(|w| look(w).is_none()), "the refusal ends nobody's wait");
        let mut moved: Wait = Box::pin(one_more("panel 0"));
        assert_eq!(look(&mut moved), None, "a panel that moves frees its own place");
        drop(moved);
        held.pop();
        waiting(&folders_of[MAX_FOLDERS + 1], "another");

        folders().clear();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Only on Linux is git asked which folders to watch.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_git_that_hangs_in_one_folder_holds_up_no_other() {
        const NAME: &str = "files::tests::a_git_that_hangs_in_one_folder_holds_up_no_other";
        const CHILD: &str = "H0X_ADE_TEST_SLOW_GIT";
        if std::env::var_os(CHILD).is_none() {
            use std::os::unix::fs::PermissionsExt;
            let root = std::env::temp_dir().join(format!("h0x-watch-git-{}", std::process::id()));
            for folder in ["bin", "hangs", "quick"] { std::fs::create_dir_all(root.join(folder)).unwrap(); }
            std::fs::write(root.join("bin/git"), "#!/bin/sh\ncase \"$*\" in */hangs*) exec sleep 5 ;; esac\nexit 1\n").unwrap();
            std::fs::set_permissions(root.join("bin/git"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(CHILD, &root).env("PATH", format!("{}:/usr/bin:/bin", root.join("bin").display()))
                .output().unwrap();
            let _ = std::fs::remove_dir_all(&root);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let root = PathBuf::from(std::env::var_os(CHILD).unwrap());
        let hangs = root.join("hangs");
        std::thread::spawn(move || {
            let mut wait: Wait = Box::pin(next_change(hangs.to_string_lossy().into_owned(), Some("files".into())));
            look(&mut wait);
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
        let start = std::time::Instant::now();
        let _wait = waiting(&root.join("quick"), "changes");
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "{:?}", start.elapsed());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod ls_files_tests {
    #[test]
    fn ls_files_runs_hardened() {
        let command = super::linux::ls_files(std::path::Path::new("/r"));
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[..5], ["-C", "/r", "--no-optional-locks", "-c", "core.fsmonitor=false"]);
        assert!(args[5..].iter().any(|a| *a == "ls-files"));
    }
}
