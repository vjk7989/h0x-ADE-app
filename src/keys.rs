//! ~/.config/h0x-ade/keys.json: string or object actions, reloaded live.
//!
//! ```json
//! {
//!   "global":   { "ctrl-shift-t": "tab.new", "ctrl-1": "tab.select:1" },
//!   "terminal": { "ctrl-left": "send:\u001bb", "ctrl-shift-t": "terminal" },
//!   "layout:terminals": { "ctrl-]": "space.next" },
//!   "mod:editor": { "ctrl-s": "editor.save" }
//! }
//! ```
//!
//! An action is a command (`pane.split:right`: the value fills its first
//! argument), an object (`{"command":"layout.resize","args":{"id":"sidebar","px":240}}`),
//! `send:<text>` (types into the focused terminal),
//! `<mod>.<command>` (delivered to that mod's `nextCommand()`), or `terminal`
//! (the program gets the key: the binding is switched off where this section
//! applies).

mod edit;
pub use edit::{change, check, page};

use crate::settings::KeyChanges;
use gpui::{App, KeyBinding, KeyBindingContextPredicate, Keystroke, Modifiers, NoAction};
use std::rc::Rc;
use gpui_shell::action::ShellAction;
use std::collections::BTreeMap;

/// The reserved shortcut that restores the default layout and keys.
pub const ESCAPE_HATCH: &str = "ctrl-alt-shift-escape";

/// The shipped keys: prefix-free; plain ctrl+letter stays with the program, except
/// ctrl+v (paste) and, on Windows and Linux, ctrl+c while something is selected. HyperOx uses ctrl+shift (defaults/keys.json), or cmd on macOS
/// (defaults/keys.macos.json, with Mac terminal editing keys).
#[cfg(not(target_os = "macos"))]
pub const DEFAULTS: &str = include_str!("../defaults/keys.json");
#[cfg(target_os = "macos")]
pub const DEFAULTS: &str = include_str!("../defaults/keys.macos.json");

// Exact originals from release tags, one per distinct file (named for the first release that
// shipped it; v0.1.28's keys.json is what 0.1.28 to 0.1.30 shipped, v0.1.40's both what 0.1.40
// to 0.1.54 did, v0.1.55's what 0.1.55 to 0.1.61 did).
// Keep these when defaults change: only untouched shipped files may migrate.
#[cfg(any(not(target_os = "macos"), test))]
const SHIPPED_KEYS: &[&str] = &[
    include_str!("keys/shipped/v0.1.0-keys.json"),
    include_str!("keys/shipped/v0.1.5-keys.json"),
    include_str!("keys/shipped/v0.1.8-keys.json"),
    include_str!("keys/shipped/v0.1.19-keys.json"),
    include_str!("keys/shipped/v0.1.28-keys.json"),
    include_str!("keys/shipped/v0.1.40-keys.json"),
    include_str!("keys/shipped/v0.1.55-keys.json"),
];
#[cfg(any(target_os = "macos", test))]
const SHIPPED_MACOS_KEYS: &[&str] = &[
    include_str!("keys/shipped/v0.1.0-keys.macos.json"),
    include_str!("keys/shipped/v0.1.5-keys.macos.json"),
    include_str!("keys/shipped/v0.1.19-keys.macos.json"),
    include_str!("keys/shipped/v0.1.40-keys.macos.json"),
    include_str!("keys/shipped/v0.1.55-keys.macos.json"),
];

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Binding {
    String(String),
    Object(serde_json::Map<String, serde_json::Value>),
}

type Sections = BTreeMap<String, BTreeMap<String, Binding>>;

/// Kept separate from string actions so colon payloads always stay literal.
#[derive(Clone, PartialEq, gpui::Action, serde::Deserialize)]
#[action(no_json)]
pub struct CommandBinding {
    pub value: serde_json::Map<String, serde_json::Value>,
}

impl CommandBinding {
    pub fn command(&self) -> Result<(String, serde_json::Value), String> {
        use serde_json::{Value, json};
        if let Some(key) = self.value.keys().find(|k| !matches!(k.as_str(), "command" | "args")) {
            return Err(format!("unknown key binding field {key:?}; use command and args"));
        }
        let name = self.value.get("command").and_then(Value::as_str)
            .ok_or("key binding command must be a string")?;
        let name = current(name);
        let command = crate::commands::find(&name).ok_or_else(|| format!("unknown key binding command {name:?}"))?;
        let args = self.value.get("args").cloned().unwrap_or_else(|| json!({}));
        if !args.is_object() {
            return Err(format!("{name}: key binding args must be an object"));
        }
        crate::commands::validate_args(command, &args)?;
        Ok((name, args))
    }
}

fn defaults() -> Sections {
    serde_json::from_str(DEFAULTS).expect("defaults/keys.json is valid")
}

/// Each section's keys and the action of each, as they count: old words renamed, gone mods left out.
type Flat = BTreeMap<String, BTreeMap<String, String>>;

/// keys.json as it is on disk; the shipped keys while there is none.
fn base() -> Result<Flat, String> {
    let sections: Sections = match std::fs::read_to_string(path()) {
        Ok(text) => serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => defaults(),
        Err(e) => return Err(e.to_string()),
    };
    Ok(flat(sections))
}

fn flat(sections: Sections) -> Flat {
    let action = |a| match a {
        Binding::String(a) => Some(current(&a)).filter(|a| !gone_mod(a)),
        Binding::Object(a) => Some(serde_json::Value::Object(a).to_string()),
    };
    sections.into_iter().map(|(s, keys)| (s, keys.into_iter().filter_map(|(k, a)| Some((k, action(a)?))).collect())).collect()
}

/// A shortcut's strokes, so that two spellings of it compare equal.
fn strokes(keys: &str) -> Option<Vec<(Modifiers, String)>> {
    let strokes: Option<Vec<_>> = keys.split_whitespace().map(|k| Keystroke::parse(k).ok().map(|k| (k.modifiers, k.key))).collect();
    strokes.filter(|s| !s.is_empty())
}

fn same(a: &str, b: &str) -> bool {
    a == b || strokes(a).is_some_and(|a| Some(a) == strokes(b))
}

/// What one of the person's entries does ("off": nothing), or why it can't be used.
fn change_of(section: &str, keys: &str, value: &serde_json::Value) -> Result<String, String> {
    tab(section)?;
    if strokes(keys).is_none() {
        return Err("not a key".into());
    }
    if same(keys, ESCAPE_HATCH) {
        return Err("the key is reserved for resetting Hyper-0x ADE".into());
    }
    match value {
        serde_json::Value::String(a) if a == "off" => Ok(a.clone()),
        serde_json::Value::String(a) => {
            let a = current(a);
            if gone_mod(&a) || !valid_action(&a) { Err(format!("unknown action {a:?}")) } else { Ok(a) }
        }
        serde_json::Value::Object(_) => Ok(value.to_string()),
        _ => Err("not an action".into()),
    }
}

/// Lays the person's usable changes over keys.json's.
fn overlay(keys: &mut Flat, changes: &KeyChanges) {
    for (section, entries) in changes {
        for (k, value) in entries {
            if let Ok(action) = change_of(section, k, value) {
                let bound = keys.entry(section.clone()).or_default();
                bound.retain(|held, _| !same(held, k));
                if action != "off" {
                    bound.insert(k.clone(), action);
                }
            }
        }
    }
}

/// `overlay` for the bindings themselves.
fn overlay_bindings(mut bindings: Vec<KeyBinding>, changes: &KeyChanges) -> Vec<KeyBinding> {
    for (section, entries) in changes {
        for (keys, value) in entries {
            let (Ok(action), Ok(context), Some(wanted)) = (change_of(section, keys, value), tab(section), strokes(keys)) else { continue };
            bindings.retain(|b| {
                let held = b.keystrokes();
                b.predicate().as_deref() != Some(&context)
                    || held.len() != wanted.len()
                    || held.iter().zip(&wanted).any(|(h, (modifiers, key))| h.modifiers() != modifiers || h.key() != key)
            });
            if action != "off" {
                let one = serde_json::json!({ section.as_str(): { keys.as_str(): value } });
                bindings.extend(parse(&one.to_string()).unwrap_or_default());
            }
        }
    }
    // In keys.json's order of sections: where two apply at the same depth (global, layout), the later one wins.
    bindings.sort_by_key(|b| match b.predicate().as_deref() {
        Some(KeyBindingContextPredicate::Identifier(name)) if &**name == "Terminal" => 3,
        Some(KeyBindingContextPredicate::Equal(key, _)) if &**key == "mod" => 2,
        Some(KeyBindingContextPredicate::Equal(..)) => 1,
        _ => 0,
    });
    bindings
}

/// Every binding as `(section, keys, action)`, for the keybind help.
pub fn listing() -> Vec<(String, String, String)> {
    let mut sections = base().unwrap_or_else(|_| flat(defaults()));
    overlay(&mut sections, &crate::settings::get().keys);
    let mut out: Vec<_> = sections.into_iter().flat_map(|(s, keys)| keys.into_iter().map(move |(k, a)| (s.clone(), k, a))).collect();
    out.push(("global".into(), ESCAPE_HATCH.into(), "app.reset".into()));
    out
}

pub fn path() -> std::path::PathBuf {
    crate::mods::app_dir().join("keys.json")
}

/// The GPUI key tab a section applies in. `global` is the window itself,
/// not "no tab": GPUI ranks a binding without one above every other, so
/// it would beat `layout:` (same depth, added earlier) and only lose to
/// `terminal` and `mod:` by order.
fn tab(section: &str) -> Result<KeyBindingContextPredicate, String> {
    use KeyBindingContextPredicate::{Equal, Identifier};
    match section {
        "global" => Ok(Identifier("HyperOx".into())),
        "terminal" => Ok(Identifier("Terminal".into())),
        s => match (s.strip_prefix("mod:"), s.strip_prefix("layout:")) {
            (Some(p), _) if !p.is_empty() => Ok(Equal("mod".into(), p.to_owned().into())),
            // While layouts/<name>.json is shown (the window's tab says which).
            (_, Some(l)) if !l.is_empty() => Ok(Equal("layout".into(), l.to_owned().into())),
            _ => Err(format!("unknown section {s:?}: use \"global\", \"terminal\", \"layout:<name>\" or \"mod:<name>\"")),
        },
    }
}

/// 0.1.0's words in a keys.json from then (installed once, so still theirs):
/// projects became spaces, contexts tabs, the start popup the new tab.
pub(crate) fn current(action: &str) -> String {
    if action == "mod.open:start" {
        return "tab.new".into();
    }
    let command = |a: &str| crate::commands::find(a.split_once(':').map_or(a, |(n, _)| n)).is_some();
    for (old, new) in [("project.", "space."), ("context.", "tab.")] {
        if let Some(rest) = action.strip_prefix(old) {
            let renamed = format!("{new}{rest}");
            // Only a command that was renamed: a mod named `project` keeps its own.
            if command(&renamed) && !command(action) {
                return renamed;
            }
        }
    }
    action.to_owned()
}

/// A mod's command whose mod is gone (0.1.x's `ribbon.next`): bound to nothing.
fn gone_mod(action: &str) -> bool {
    let name = action.split_once(':').map_or(action, |(n, _)| n);
    crate::commands::find(name).is_none()
        && name.split_once('.').is_some_and(|(m, _)| !m.starts_with("frame-") && !crate::mods::mods_dir().join(m).is_dir())
}

fn valid_action(action: &str) -> bool {
    let name = action.split_once(':').map_or(action, |(n, _)| n);
    crate::commands::find(name).is_some()
        || action == "terminal"
        || action.starts_with("send:")
        || name.split_once('.').is_some_and(|(m, c)| !m.is_empty() && !c.is_empty())
}

/// Reads keys.json, installing or updating untouched defaults, or says what's wrong.
pub fn load() -> Result<Vec<KeyBinding>, String> {
    #[cfg(not(target_os = "macos"))]
    let originals = SHIPPED_KEYS;
    #[cfg(target_os = "macos")]
    let originals = SHIPPED_MACOS_KEYS;
    parse(&load_text(&path(), DEFAULTS, originals)?)
}

fn load_text(path: &std::path::Path, defaults: &str, originals: &[&str]) -> Result<String, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::write(path, defaults).map_err(|e| e.to_string())?;
            return Ok(defaults.to_owned());
        }
        Err(e) => return Err(e.to_string()),
    };
    if text != defaults && originals.contains(&text.as_str()) {
        std::fs::write(path, defaults).map_err(|e| e.to_string())?;
        return Ok(defaults.to_owned());
    }
    Ok(text)
}

pub fn parse(text: &str) -> Result<Vec<KeyBinding>, String> {
    // Some editors add a byte order mark, as for settings.json.
    let sections: Sections = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for (section, keys) in &sections {
        let predicate = match tab(section) {
            Ok(c) => Some(Rc::new(c)),
            Err(e) => {
                problems.push(e);
                continue;
            }
        };
        for (keys, action) in keys {
            let string = match action {
                Binding::String(action) => Some(current(action)),
                Binding::Object(_) => None,
            };
            if let Some(action) = &string {
                if gone_mod(action) {
                    continue;
                }
                if !valid_action(action) {
                    problems.push(format!("{section}.{keys}: unknown action {action:?}"));
                    continue;
                }
            }
            if keys == ESCAPE_HATCH {
                problems.push(format!("{ESCAPE_HATCH} is reserved for resetting Hyper-0x ADE"));
                continue;
            }
            let action: Box<dyn gpui::Action> = if let Binding::Object(value) = action {
                Box::new(CommandBinding { value: value.clone() })
            } else if string.as_deref() == Some("terminal") {
                // Off where this section applies; globally, simply not bound.
                if section == "global" {
                    continue;
                }
                Box::new(NoAction)
            } else {
                let action = string.as_ref().expect("string binding");
                #[cfg(target_os = "macos")]
                let native = crate::macos::action(action);
                #[cfg(not(target_os = "macos"))]
                let native: Option<Box<dyn gpui::Action>> = None;
                native.unwrap_or_else(|| Box::new(ShellAction::new(action.clone())))
            };
            let binding = KeyBinding::load(keys, action, predicate.clone(), false, None, &gpui::DummyKeyboardMapper);
            match binding {
                Ok(b) => out.push(b),
                Err(e) => problems.push(format!("{section}.{keys}: {e}")),
            }
        }
    }
    if problems.is_empty() { Ok(out) } else { Err(problems.join("; ")) }
}

/// keys.json's bindings as last installed, to bind again when only voice's setting changes.
struct UserKeys(Vec<KeyBinding>);
impl gpui::Global for UserKeys {}

/// Where the last `rebind` put HyperOx's bindings in the keymap. The rest are the UI kit's and mods',
/// bound before or after, and stay as they are.
struct OurKeys(std::ops::Range<usize>);
impl gpui::Global for OurKeys {}

/// The bindings before ours and after them; before the first `install`, all of them.
fn others(cx: &App) -> (Vec<KeyBinding>, Vec<KeyBinding>) {
    let mut before: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
    let ours = cx.try_global::<OurKeys>().map_or(before.len()..before.len(), |keys| keys.0.clone());
    let after = before.split_off(ours.end);
    before.truncate(ours.start);
    (before, after)
}

/// Installs user bindings, voice's and the reserved ones in place of the last ones.
pub fn install(bindings: Vec<KeyBinding>, cx: &mut App) {
    cx.set_global(UserKeys(bindings));
    rebind(cx);
}

/// Binds everything again with the settings as they are now; nothing before the first `install`.
pub fn rebind(cx: &mut App) {
    let Some(bindings) = cx.try_global::<UserKeys>().map(|keys| keys.0.clone()) else { return };
    let settings = crate::settings::get();
    let voice = &settings.voice;
    let voice = (voice.enabled && shortcut_problem(&voice.shortcut, cx).is_ok())
        .then(|| KeyBinding::new(&voice.shortcut, ShellAction::new("voice.toggle"), Some("HyperOx")));
    let bindings = overlay_bindings(bindings, &settings.keys);
    let (before, after) = others(cx);
    let start = before.len();
    cx.clear_key_bindings();
    cx.bind_keys(before);
    // Before the person's own, so theirs win.
    cx.bind_keys(voice);
    cx.bind_keys(bindings);
    cx.bind_keys([
        KeyBinding::new(ESCAPE_HATCH, ShellAction::new("app.reset"), None),
        KeyBinding::new("escape", ShellAction::new("overlay.close"), Some("Overlay")),
        // A row recording a key gets these too, not the shell's move to the next control.
        KeyBinding::new("tab", NoAction, Some("KeyCapture")),
        KeyBinding::new("shift-tab", NoAction, Some("KeyCapture")),
        // Nor does a text field in one indent.
        KeyBinding::new("tab", NoAction, Some("KeyCapture > Input")),
        KeyBinding::new("shift-tab", NoAction, Some("KeyCapture > Input")),
    ]);
    let end = cx.key_bindings().borrow().bindings().len();
    cx.set_global(OurKeys(start..end));
    cx.bind_keys(after);
}

/// Whether voice can be bound to `keys`, or why not in plain words.
pub fn shortcut_problem(keys: &str, cx: &App) -> Result<(), String> {
    let (mut kit, after) = others(cx);
    kit.extend(after);
    clash(keys, &listing(), &kit)
}

fn clash(keys: &str, bound: &[(String, String, String)], kit: &[KeyBinding]) -> Result<(), String> {
    let wanted = crate::voice::shortcut(keys)?;
    let same = |held: &Modifiers, key: &str| *held == wanted.modifiers && key == wanted.key;
    let taken = |longer: bool, by: String| {
        let keys = crate::voice::label(&wanted);
        Err(if longer { format!("{keys} already starts a longer shortcut, used by {by}.") } else { format!("{keys} is already used by {by}.") })
    };
    for (_, strokes, action) in bound {
        let mut strokes = strokes.split_whitespace();
        let first = strokes.next().and_then(|stroke| Keystroke::parse(stroke).ok());
        if command_of(action) != "voice.toggle" && first.is_some_and(|s| same(&s.modifiers, &s.key)) {
            return taken(strokes.next().is_some(), format!("\"{}\"", title(action)));
        }
    }
    for binding in kit {
        if let [first, rest @ ..] = binding.keystrokes()
            && same(first.modifiers(), first.key())
        {
            return taken(!rest.is_empty(), "Hyper-0x ADE's text fields and lists".into());
        }
    }
    Ok(())
}

/// What an action in keys.json runs: itself, or an object's `command`.
fn command_of(action: &str) -> String {
    let object: Option<serde_json::Value> = serde_json::from_str(action).ok();
    object.as_ref().and_then(|o| o["command"].as_str()).unwrap_or(action).to_owned()
}

/// An action in keys.json as words: `tab.new` is "New tab", as the palette says it.
fn title(action: &str) -> String {
    if action.starts_with("send:") {
        return "Type into the terminal".into();
    }
    if action == "terminal" {
        return "Give the key to the terminal".into();
    }
    let action = command_of(action);
    if action == "team.only" {
        return "Only the main session".into();
    }
    let (name, value) = action.split_once(':').map_or((action.as_str(), None), |(n, v)| (n, Some(v)));
    let (noun, verb) = name.split_once('.').unwrap_or(("", name));
    let noun = Some(noun).filter(|n| !matches!(*n, "" | "app"));
    let words = [Some(verb), noun, value].into_iter().flatten().collect::<Vec<_>>().join(" ").replace('_', " ");
    let mut words = words.chars();
    words.next().map(|c| c.to_uppercase().chain(words).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    /// Runs `keys::tests::<name>` again in a process with an app home of its own: `listing` reads the
    /// person's keys.json. True in that process; false in this one once it passed.
    fn in_own_home(name: &str) -> bool {
        const CHILD: &str = "H0X_TEST_KEYS_OWN_HOME";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = std::env::temp_dir().join(format!("h0x-ade-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("keys::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    /// A keys.json's bindings as `listing` gives them.
    fn bound(text: &str) -> Vec<(String, String, String)> {
        let sections: super::Sections = serde_json::from_str(text).unwrap();
        sections.into_iter().flat_map(|(section, keys)| keys.into_iter().map(move |(k, a)| (section.clone(), k, match a {
            super::Binding::String(a) => a,
            super::Binding::Object(a) => serde_json::Value::Object(a).to_string(),
        }))).collect()
    }

    /// The action `keys` runs with the keyboard in `contexts` (outermost first).
    fn runs(keys: &str, contexts: &[&str], cx: &gpui::App) -> Option<String> {
        let contexts: Vec<_> = contexts.iter().map(|c| gpui::KeyContext::parse(c).unwrap()).collect();
        let keymap = cx.key_bindings();
        let (found, _) = keymap.borrow().bindings_for_input(&[gpui::Keystroke::parse(keys).unwrap()], &contexts);
        found.first().map(|b| b.action().as_any().downcast_ref::<gpui_shell::action::ShellAction>().expect("a HyperOx action").id().to_owned())
    }

    fn set_voice(enabled: bool, shortcut: &str) {
        let voice = crate::settings::Voice { enabled, shortcut: shortcut.into(), mode: Default::default(), model: None };
        crate::settings::set(crate::settings::Settings { voice, ..Default::default() });
    }

    #[test]
    fn a_voice_shortcut_is_refused_when_any_section_uses_it_and_the_user_is_told_what_for() {
        for (section, action, used_by) in [
            (r#""global""#, r#""tab.new""#, "New tab"),
            (r#""global""#, r#""space.select:3""#, "Select space 3"),
            (r#""global""#, r#""app.zoom_in""#, "Zoom in"),
            (r#""global""#, r#""app.settings""#, "Settings"),
            (r#""terminal""#, r#""terminal.paste_image""#, "Paste image terminal"),
            (r#""terminal""#, r#""send:tab.new {\"command\":1}""#, "Type into the terminal"),
            (r#""mod:todo""#, r#""terminal""#, "Give the key to the terminal"),
            (r#""layout:main""#, r#""pane.split:right""#, "Split pane right"),
            (r#""global""#, r#"{"command":"tab.new","args":{"mod":"editor"}}"#, "New tab"),
        ] {
            let bound = bound(&format!(r#"{{{section}:{{"Shift-CTRL-f7":{action}}}}}"#));
            assert_eq!(super::clash("ctrl-shift-f7", &bound, &[]), Err(format!("{} is already used by \"{used_by}\".", if cfg!(target_os = "macos") { "⌃⇧F7" } else { "Ctrl+Shift+F7" })), "{section} {action}");
            // The same key with other modifiers is free.
            for free in ["f7", "ctrl-f7", "ctrl-shift-alt-f7", "ctrl-shift-f8"] {
                assert_eq!(super::clash(free, &bound, &[]), Ok(()), "{free}");
            }
        }
    }

    #[test]
    fn only_the_first_key_of_a_sequence_is_in_use() {
        let bound = bound(r#"{"terminal":{"ctrl-shift-f7 f9 f10":"tab.new"}, "global":{"not a key-":"tab.new", "":"tab.close"}}"#);
        let used = super::clash("ctrl-shift-f7", &bound, &[]).unwrap_err();
        assert!(used.contains("already starts a longer shortcut, used by \"New tab\"."), "{used}");
        assert_eq!(super::clash("f9", &bound, &[]), Ok(()));
        assert_eq!(super::clash("f10", &bound, &[]), Ok(()));
        // What can't be a shortcut at all says that, not what uses it.
        assert_eq!(super::clash("ctrl-shift-f7 f9", &bound, &[]), crate::voice::shortcut("a b").map(|_| ()));
    }

    // Both systems' defaults against both shipped files, whichever system this runs on.
    #[test]
    fn the_default_voice_shortcuts_are_free_in_both_shipped_keys_files() {
        for text in [include_str!("../defaults/keys.json"), include_str!("../defaults/keys.macos.json")] {
            let bound = bound(text);
            assert!(bound.len() > 40);
            for keys in ["ctrl-shift-m", "cmd-shift-m", crate::voice::DEFAULT_SHORTCUT] {
                assert_eq!(super::clash(keys, &bound, &[]), Ok(()), "{keys}");
            }
            // Every shipped key that could be voice's is refused, by a name that says something.
            for (section, keys, action) in &bound {
                if crate::voice::shortcut(keys).is_ok() {
                    let used = super::clash(keys, &bound, &[]).expect_err(keys);
                    let name = used.split('"').nth(1).unwrap();
                    assert!(name.len() > 2 && !name.contains(['_', ':', '.', '{']), "{section} {keys} {action}: {used}");
                }
            }
        }
    }

    // The person may bind voice in keys.json too, as a string or as an object.
    #[test]
    fn voice_does_not_clash_with_itself() {
        for action in [r#""voice.toggle""#, r#"{"command":"voice.toggle"}"#, r#"{"command":"voice.toggle","args":{}}"#] {
            let bound = bound(&format!(r#"{{"global":{{"ctrl-shift-m":{action}}}}}"#));
            assert_eq!(super::clash("ctrl-shift-m", &bound, &[]), Ok(()), "{action}");
        }
    }

    #[gpui::test]
    fn a_voice_shortcut_the_ui_kit_or_hyperox_reserves_is_refused_and_the_default_is_not(cx: &mut gpui::TestAppContext) {
        if !in_own_home("a_voice_shortcut_the_ui_kit_or_hyperox_reserves_is_refused_and_the_default_is_not") {
            return;
        }
        cx.update(|cx| {
            gpui_shell::init(cx);
            std::fs::write(super::path(), "{}").unwrap();
            set_voice(true, "f8");
            // Before the first install there is nothing to bind again.
            let kit = cx.key_bindings().borrow().bindings().count();
            assert!(kit > 20, "the kit's own keys: {kit}");
            super::rebind(cx);
            assert_eq!(cx.key_bindings().borrow().bindings().count(), kit);
            super::install(vec![], cx);
            assert_eq!(super::shortcut_problem(crate::voice::DEFAULT_SHORTCUT, cx), Ok(()));
            for keys in if cfg!(target_os = "macos") { ["cmd-z", "cmd-shift-z", "alt-backspace"] } else { ["ctrl-shift-home", "ctrl-delete", "shift-ctrl-LEFT"] } {
                let why = super::shortcut_problem(keys, cx).expect_err(keys);
                assert!(why.ends_with(" is already used by Hyper-0x ADE's text fields and lists."), "{why}");
            }
            let why = super::shortcut_problem(super::ESCAPE_HATCH, cx).unwrap_err();
            assert!(why.ends_with(" is already used by \"Reset\"."), "{why}");
        });
    }

    #[gpui::test]
    fn the_voice_key_is_bound_only_while_voice_is_on_and_the_persons_own_key_wins(cx: &mut gpui::TestAppContext) {
        if !in_own_home("the_voice_key_is_bound_only_while_voice_is_on_and_the_persons_own_key_wins") {
            return;
        }
        let key = crate::voice::DEFAULT_SHORTCUT;
        let toggle = Some("voice.toggle".to_owned());
        cx.update(|cx| {
            gpui_shell::init(cx);
            let everywhere: [&[&str]; 4] = [&["HyperOx layout=main"], &["HyperOx layout=main", "Terminal"], &["HyperOx layout=main", "Mod mod=todo"], &["HyperOx layout=main", "Input"]];
            let reload = |cx: &mut gpui::App| super::install(super::load().unwrap(), cx);
            reload(cx);
            let off = cx.key_bindings().borrow().bindings().count();
            assert!(everywhere.iter().all(|at| runs(key, at, cx).is_none()), "off by default");

            set_voice(true, key);
            super::rebind(cx);
            super::rebind(cx);
            reload(cx);
            assert!(everywhere.iter().all(|at| runs(key, at, cx) == toggle), "on, in terminals too");
            assert_eq!(cx.key_bindings().borrow().bindings().count(), off + 1, "bound once");

            set_voice(true, "alt-f8");
            super::rebind(cx);
            assert_eq!((runs(key, everywhere[1], cx), runs("alt-f8", everywhere[1], cx)), (None, toggle.clone()));

            // The person's own binding of that key wins in every section, and voice says why it has none.
            for (section, action, at, runs_now) in [
                ("global", "pane.zoom", everywhere[1], Some("pane.zoom")),
                ("terminal", "send:x", everywhere[1], Some("send:x")),
                ("layout:main", "tab.new", everywhere[0], Some("tab.new")),
                ("mod:todo", "terminal", everywhere[2], None),
                // "terminal" in global leaves the key to the program.
                ("global", "terminal", everywhere[1], None),
            ] {
                std::fs::write(super::path(), serde_json::json!({section: {"alt-f8": action}}).to_string()).unwrap();
                reload(cx);
                assert_eq!(runs("alt-f8", at, cx).as_deref(), runs_now, "{section} {action}");
                assert!(everywhere.iter().all(|at| runs("alt-f8", at, cx) != toggle), "{section} {action}");
                assert!(super::shortcut_problem("alt-f8", cx).unwrap_err().contains("already used by"));
            }
            // A binding taken away again gives voice its key back.
            std::fs::write(super::path(), "{}").unwrap();
            reload(cx);
            assert_eq!(runs("alt-f8", everywhere[1], cx), toggle);

            set_voice(false, "alt-f8");
            super::rebind(cx);
            assert!(everywhere.iter().all(|at| runs("alt-f8", at, cx).is_none()), "off again");
        });
    }

    #[gpui::test]
    fn a_binding_added_after_the_first_install_survives_the_next_ones(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let bind = |keys: &str| gpui::KeyBinding::new(keys, gpui_shell::action::ShellAction::new("x"), None);
            let all = |cx: &gpui::App| cx.key_bindings().borrow().bindings().map(|b| b.keystrokes()[0].inner().unparse()).collect::<Vec<_>>();
            cx.bind_keys([bind("f1")]);
            super::install(vec![bind("f2")], cx);
            cx.bind_keys([bind("f3")]);
            super::install(vec![bind("f4")], cx);
            let once = all(cx);
            assert_eq!((once.first().map(String::as_str), once.last().map(String::as_str)), (Some("f1"), Some("f3")), "{once:?}");
            assert!(once.contains(&"f4".to_owned()) && !once.contains(&"f2".to_owned()), "{once:?}");
            super::rebind(cx);
            super::rebind(cx);
            assert_eq!(all(cx), once);
        });
    }

    #[test]
    fn a_voice_shortcut_in_use_is_refused_with_what_uses_it() {
        let text = if cfg!(target_os = "macos") { r#"{"global":{"cmd-shift-t":"tab.new","cmd-shift-k cmd-s":"space.new"}}"# } else { r#"{"global":{"ctrl-shift-t":"tab.new","ctrl-shift-k ctrl-s":"space.new"}}"# };
        let sections: super::Sections = serde_json::from_str(text).unwrap();
        let bound: Vec<_> = sections["global"].iter().map(|(k, a)| match a {
            super::Binding::String(a) => ("global".to_owned(), k.clone(), a.clone()),
            super::Binding::Object(_) => unreachable!(),
        }).collect();
        let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        // The order the modifiers are written in doesn't matter.
        let used = super::clash(&format!("shift-{main}-t"), &bound, &[]).unwrap_err();
        assert!(used.ends_with("is already used by \"New tab\"."), "{used}");
        let chord = super::clash(&format!("{main}-shift-k"), &bound, &[]).unwrap_err();
        assert!(chord.contains("longer shortcut") && chord.contains("\"New space\""), "{chord}");
        assert_eq!(super::clash(crate::voice::DEFAULT_SHORTCUT, &bound, &[]), Ok(()));
        // The shipped keys leave the default free.
        assert!(!super::DEFAULTS.contains(&format!("\"{}\"", crate::voice::DEFAULT_SHORTCUT)));
    }

    #[test]
    fn only_byte_identical_shipped_keys_are_upgraded() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-keys-migration-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        for (defaults, originals) in [
            (include_str!("../defaults/keys.json"), super::SHIPPED_KEYS),
            (include_str!("../defaults/keys.macos.json"), super::SHIPPED_MACOS_KEYS),
        ] {
            for original in originals {
                std::fs::write(&path, original).unwrap();
                assert_eq!(super::load_text(&path, defaults, originals).unwrap(), defaults);
                assert_eq!(std::fs::read_to_string(&path).unwrap(), defaults);

                // Even a whitespace-only edit is personal, not an untouched original.
                for edited in [format!("{original}\n"), original.replace("tab.new", "pane.zoom")] {
                    std::fs::write(&path, &edited).unwrap();
                    assert_eq!(super::load_text(&path, defaults, originals).unwrap(), edited);
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
                }
            }
            std::fs::write(&path, defaults).unwrap();
            assert_eq!(super::load_text(&path, defaults, originals).unwrap(), defaults);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(super::load_text(&path, defaults, originals).unwrap(), defaults);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), defaults);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn every_shipped_keys_file_is_distinct_and_the_one_before_this_release_is_among_them() {
        for (originals, defaults) in [
            (super::SHIPPED_KEYS, include_str!("../defaults/keys.json")),
            (super::SHIPPED_MACOS_KEYS, include_str!("../defaults/keys.macos.json")),
        ] {
            let mut seen = std::collections::HashSet::new();
            assert!(originals.iter().all(|o| seen.insert(*o)), "a snapshot is listed twice");
            for original in originals {
                assert!(super::parse(original).is_ok());
            }
            // The defaults add `agent.waiting` to what 0.1.55 shipped: that file migrates, the newer one is not its own original.
            assert!(!originals.contains(&defaults));
            let last = originals.last().unwrap();
            assert!(defaults.contains("agent.waiting") && !last.contains("agent.waiting"));
        }
    }

    #[test]
    fn the_agent_slot_keys_are_bound_to_slots_one_to_nine() {
        for (keys, shifted) in [
            (include_str!("../defaults/keys.json"), true),
            (include_str!("../defaults/keys.macos.json"), false),
        ] {
            let sections: serde_json::Value = serde_json::from_str(keys).unwrap();
            let global = &sections["global"];
            for n in 1..=9 {
                assert_eq!(global[format!("ctrl-shift-{n}")], format!("agent.new:{n}"), "{n}");
            }
            // A US layout may report Shift+1 as `!`: the shifted forms are bound where the help keys are.
            for (n, symbol) in "!@#$%^&*(".chars().enumerate() {
                assert_eq!(global.get(format!("ctrl-{symbol}")).is_some(), shifted, "{symbol}");
                if shifted {
                    assert_eq!(global[format!("ctrl-{symbol}")], format!("agent.new:{}", n + 1));
                }
            }
        }
    }

    #[test]
    fn keys_from_0_1_0_mean_the_same_now() {
        assert_eq!(super::current("project.select:2"), "space.select:2");
        assert_eq!(super::current("context.new"), "tab.new");
        assert_eq!(super::current("mod.open:start"), "tab.new");
        assert_eq!(super::current("pane.zoom"), "pane.zoom");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_shifted_punctuation_matches_existing_keys_files() {
        use gpui::{KeybindingKeystroke, Keystroke};
        let bindings = super::parse(include_str!("../defaults/keys.macos.json")).unwrap();
        for (base, shifted) in [("]", "}"), ("[", "{")] {
            let event = Keystroke {
                unshifted_key: Some(base.into()),
                ..Keystroke::parse(&format!("cmd-{shifted}")).unwrap()
            };
            assert!(bindings.iter().any(|binding| binding.match_keystrokes(&[event.clone()]) == Some(false)));
        }
        // Layout-derived aliases, not a US punctuation lookup table.
        for (base, shifted) in [("=", "+"), ("-", "_"), ("ö", "Ö"), ("č", "Č"), ("7", "/")] {
            let event = Keystroke {
                unshifted_key: Some(base.into()),
                ..Keystroke::parse(&format!("cmd-{shifted}")).unwrap()
            };
            for keys in [format!("cmd-shift-{base}"), format!("cmd-{shifted}")] {
                let target = KeybindingKeystroke::from_keystroke(Keystroke::parse(&keys).unwrap());
                assert!(event.should_match(&target), "{keys}");
            }
        }
        assert!(Keystroke::parse("cmd-shift-]").unwrap().unshifted_key.is_none());
        assert!(Keystroke::default().unshifted_key.is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_help_binding_matches_shifted_slash() {
        // Linux reports Ctrl+Shift+/ as Ctrl+? without the Shift modifier.
        let event = gpui::Keystroke::parse("ctrl-?").unwrap();
        let defaults: serde_json::Value = serde_json::from_str(super::DEFAULTS).unwrap();
        let help = defaults["global"].as_object().unwrap().iter()
            .filter(|(_, action)| action.as_str() == Some("app.help"))
            .map(|(keys, action)| (keys.clone(), action.clone()))
            .collect::<serde_json::Map<_, _>>();
        let bindings = super::parse(&serde_json::json!({ "global": help }).to_string()).unwrap();
        assert!(bindings.iter().any(|binding| binding.match_keystrokes(&[event.clone()]) == Some(false)));
    }

    #[test]
    fn ctrl_shift_q_quits_on_windows_and_linux_exactly_once() {
        let text = include_str!("../defaults/keys.json");
        assert_eq!(text.matches("\"ctrl-shift-q\"").count(), 1);
        let defaults: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(defaults["global"]["ctrl-shift-q"], "app.quit");
        let quit_keys = defaults["global"].as_object().unwrap().iter()
            .filter(|(_, action)| action.as_str() == Some("app.quit"))
            .count();
        assert_eq!(quit_keys, 1);
    }

    #[test]
    fn macos_keeps_cmd_q_as_its_only_quit_key_and_leaves_ctrl_shift_q_unbound() {
        let text = include_str!("../defaults/keys.macos.json");
        assert_eq!(text.matches("\"ctrl-shift-q\"").count(), 0);
        assert_eq!(text.matches("\"cmd-q\"").count(), 1);
        let defaults: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(defaults["global"]["cmd-q"], "app.quit");
        let quit_keys = defaults["global"].as_object().unwrap().iter()
            .filter(|(_, action)| action.as_str() == Some("app.quit"))
            .count();
        assert_eq!(quit_keys, 1);
        // The Windows/Linux keymap carries no macOS command key for quitting.
        assert_eq!(include_str!("../defaults/keys.json").matches("\"cmd-q\"").count(), 0);
    }

    #[test]
    fn object_bindings_pass_named_typed_arguments() {
        use serde_json::json;
        for (name, args) in [
            ("layout.resize", json!({"id":"sidebar", "px":240})),
            ("tab.new", json!({"mod":"editor", "props":{"enabled":true, "items":[1,null,"a:b"]}})),
            ("app.help", json!({})),
        ] {
            let bindings = super::parse(&json!({"global":{"f6":{"command":name,"args":args}}}).to_string()).unwrap();
            assert_eq!(bindings.len(), 1);
            let action = bindings[0].action().as_any().downcast_ref::<super::CommandBinding>().unwrap();
            assert_eq!(action.command().unwrap(), (name.into(), args));
        }
        let bindings = super::parse(r#"{"global":{"f6":{"command":"app.help"}}}"#).unwrap();
        let action = bindings[0].action().as_any().downcast_ref::<super::CommandBinding>().unwrap();
        assert_eq!(action.command().unwrap(), ("app.help".into(), json!({})));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn object_bindings_resolve_native_app_actions_after_validation() {
        use serde_json::json;
        for name in ["app.quit", "app.hide", "app.hide_others", "app.show_all", "app.settings"] {
            let bindings = super::parse(&json!({"global":{"f6":{"command":name}}}).to_string()).unwrap();
            let action = bindings[0].action().as_any().downcast_ref::<super::CommandBinding>().unwrap();
            let (command, args) = action.command().unwrap();
            assert_eq!(args, json!({}));
            let native = crate::macos::action(&command).unwrap();
            let expected = crate::macos::action(name).unwrap();
            assert!(native.partial_eq(expected.as_ref()));
            let bad = super::CommandBinding { value: json!({"command":name,"args":{"typo":true}}).as_object().unwrap().clone() };
            assert!(bad.command().is_err());
        }
    }

    #[test]
    fn bad_object_bindings_stay_bound_for_error_toasts() {
        use serde_json::json;
        for value in [
            json!({}), json!({"command":3}), json!({"command":"unknown"}),
            json!({"command":"space.new:{work}"}),
            json!({"command":"app.help","extra":true}),
            json!({"command":"app.help","args":null}),
            json!({"command":"app.help","args":[]}),
            json!({"command":"app.help","args":"{}"}),
            json!({"command":"layout.resize","args":{"typo":240}}),
            json!({"command":"layout.resize","args":{"id":123,"px":240}}),
        ] {
            let bindings = super::parse(&json!({"terminal":{"f6":value}}).to_string()).unwrap();
            assert_eq!(bindings.len(), 1, "{value}");
            assert_eq!(bindings[0].match_keystrokes(&[gpui::Keystroke::parse("f6").unwrap()]), Some(false));
            let action = bindings[0].action().as_any().downcast_ref::<super::CommandBinding>().unwrap();
            assert!(action.command().is_err(), "{value}");
        }
    }

    #[test]
    fn colon_payloads_stay_literal_including_valid_and_invalid_json() {
        use serde_json::json;
        for value in ["{work}", "{}", "{", "  {bad}", r#"{"name":"work"}"#,
            r#"{"name":"work",}"#, r#"{"name":"work"} trailing"#,
            "hello:world", "", "3", "-1", "true", "null", "[]", "[broken", r#""name""#] {
            let action = format!("space.new:{value}");
            let bindings = super::parse(&json!({"global":{"f6":action}}).to_string()).unwrap();
            let bound = bindings[0].action().as_any().downcast_ref::<gpui_shell::action::ShellAction>().unwrap();
            assert_eq!(bound.id(), action);
            let (name, payload) = bound.id().split_once(':').unwrap();
            assert_eq!(crate::commands::shorthand(crate::commands::find(name).unwrap(), payload), json!({"name":value}));
        }
        assert_eq!(crate::commands::shorthand(crate::commands::find("tab.select").unwrap(), "3"), json!({"index":3}));
    }

    #[test]
    fn shipped_keys_load() {
        for keys in [include_str!("../defaults/keys.json"), include_str!("../defaults/keys.macos.json")] {
            assert_eq!(super::parse(keys).err(), None);
        }
    }

    // ---- 0.1.31 edge tests (A31.2) ----

    // An editor that re-saved a shipped file (CRLF line ends, a BOM, a trimmed or extra newline) made it the
    // person's: it is not byte-identical, so it never migrates and is never rewritten.
    #[test]
    fn a_shipped_keys_file_re_saved_by_an_editor_is_personal_and_stays() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-keys-resaved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        for (defaults, originals) in [
            (include_str!("../defaults/keys.json"), super::SHIPPED_KEYS),
            (include_str!("../defaults/keys.macos.json"), super::SHIPPED_MACOS_KEYS),
        ] {
            for original in originals {
                // The other line ending than the checkout's (CRLF for an LF snapshot, LF for a CRLF one).
                let other_ends = if original.contains("\r\n") { original.replace("\r\n", "\n") } else { original.replace('\n', "\r\n") };
                let variants = [
                    other_ends,
                    format!("\u{feff}{original}"),
                    original.trim_end().to_owned(),
                    format!("{original}\n\n"),
                    original.replacen("  ", "\t", 1),
                ];
                for edited in variants {
                    assert_ne!(edited.as_str(), *original);
                    std::fs::write(&path, &edited).unwrap();
                    assert_eq!(super::load_text(&path, defaults, originals).unwrap(), edited);
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), edited, "never rewritten");
                }
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_empty_object_or_an_empty_file_is_the_persons_and_is_never_replaced() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-keys-empty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        let defaults = include_str!("../defaults/keys.json");
        for text in ["{}", "{\"global\":{}}", "", "   \n"] {
            std::fs::write(&path, text).unwrap();
            assert_eq!(super::load_text(&path, defaults, super::SHIPPED_KEYS).unwrap(), text, "{text:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        // `{}` binds nothing (the reserved keys are added at install); an empty file says why it can't load.
        assert!(super::parse("{}").unwrap().is_empty());
        assert!(super::parse("{\"global\":{}}").unwrap().is_empty());
        assert!(super::parse("").is_err());
        assert!(super::parse("   \n").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_keys_json_that_is_a_folder_reports_an_error_and_is_left_alone() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-keys-folder-{}", std::process::id()));
        let path = dir.join("keys.json");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        assert!(super::load_text(&path, include_str!("../defaults/keys.json"), super::SHIPPED_KEYS).is_err());
        assert!(path.join("inside").is_dir());
        std::fs::remove_dir_all(dir).unwrap();
    }

    // serde keeps only the last of two equal keys in a section: a duplicate in the defaults would silently drop a binding.
    #[test]
    fn no_key_is_bound_twice_in_a_section_of_the_defaults() {
        for text in [include_str!("../defaults/keys.json"), include_str!("../defaults/keys.macos.json")] {
            let mut section = String::new();
            let mut seen = std::collections::HashSet::new();
            for line in text.lines() {
                let line = line.trim();
                if line.ends_with('{') {
                    section = line.to_owned();
                    seen.clear();
                } else if let Some(rest) = line.strip_prefix('"') {
                    let key = rest.split('"').next().unwrap().to_owned();
                    assert!(seen.insert(key.clone()), "{section} binds {key:?} twice");
                }
            }
        }
    }

    #[test]
    fn every_agent_slot_key_runs_agent_new_with_its_number_and_no_section_shadows_it() {
        for text in [include_str!("../defaults/keys.json"), include_str!("../defaults/keys.macos.json")] {
            let sections: serde_json::Value = serde_json::from_str(text).unwrap();
            let command = crate::commands::find("agent.new").unwrap();
            let mut slots = std::collections::BTreeSet::new();
            for (key, action) in sections["global"].as_object().unwrap() {
                let Some(n) = action.as_str().and_then(|a| a.strip_prefix("agent.new:")) else { continue };
                let index = crate::commands::shorthand(command, n);
                let slot = crate::programs::slot_number(index.get("index")).unwrap_or_else(|e| panic!("{key}: {e}"));
                assert_eq!(index["index"], serde_json::json!(slot), "{key}: the shorthand gives a number");
                slots.insert(slot);
            }
            assert_eq!(slots.into_iter().collect::<Vec<_>>(), (1..=9).collect::<Vec<_>>());
            // The terminal and mod sections rank above global: none of them may take a slot key.
            for (name, keys) in sections.as_object().unwrap().iter().filter(|(n, _)| n.as_str() != "global") {
                for n in 1..=9 {
                    assert!(keys.get(format!("ctrl-shift-{n}")).is_none(), "{name} shadows ctrl-shift-{n}");
                }
                for symbol in "!@#$%^&*(".chars() {
                    assert!(keys.get(format!("ctrl-{symbol}")).is_none(), "{name} shadows ctrl-{symbol}");
                }
            }
        }
    }

    #[test]
    fn a_shipped_file_with_one_personal_binding_added_keeps_it_and_gets_no_new_keys() {
        let dir = std::env::temp_dir().join(format!("h0x-ade-keys-0130-edited-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("keys.json");
        // The file 0.1.40 shipped, too: it has no `team.only` yet.
        for (shipped, key, added) in [
            (include_str!("keys/shipped/v0.1.28-keys.json"), "ctrl-shift-1", "agent.new"),
            (include_str!("keys/shipped/v0.1.40-keys.json"), "ctrl-shift-s", "team.only"),
            (include_str!("keys/shipped/v0.1.55-keys.json"), "ctrl-shift-g", "agent.waiting"),
        ] {
            let edited = shipped.replacen("\"global\": {", &format!("\"global\": {{\n    \"{key}\": \"pane.zoom\","), 1);
            assert_ne!(edited, shipped);
            std::fs::write(&path, &edited).unwrap();
            let kept = super::load_text(&path, include_str!("../defaults/keys.json"), super::SHIPPED_KEYS).unwrap();
            assert_eq!(kept, edited);
            assert!(!kept.contains(added), "their own binding of {key} wins");
            assert!(super::parse(&kept).is_ok());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn the_inbox_waiting_and_hints_keys_reach_their_commands_past_the_kits_own_keys(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_shell::init(cx);
            let everywhere: [&[&str]; 4] = [&["HyperOx layout=main"], &["HyperOx layout=main", "Terminal"], &["HyperOx layout=main", "Mod mod=todo"], &["HyperOx layout=main", "Input"]];
            for (main, text) in [("ctrl", include_str!("../defaults/keys.json")), ("cmd", include_str!("../defaults/keys.macos.json"))] {
                super::install(super::parse(text).unwrap(), cx);
                for at in everywhere {
                    assert_eq!(runs(&format!("{main}-shift-g"), at, cx).as_deref(), Some("agent.waiting"), "{main} {at:?}");
                    assert_eq!(runs(&format!("{main}-shift-i"), at, cx).as_deref(), Some("mod.open:inbox"), "{main} {at:?}");
                    // Labels are for a terminal's screen; elsewhere the key is free.
                    let hints = at.contains(&"Terminal").then_some("terminal.hints");
                    assert_eq!(runs(&format!("{main}-shift-h"), at, cx).as_deref(), hints, "{main} {at:?}");
                }
            }
        });
    }

    #[test]
    fn a_byte_order_mark_before_the_keys_changes_nothing() {
        if !in_own_home("a_byte_order_mark_before_the_keys_changes_nothing") {
            return;
        }
        let text = r#"{"global": {"ctrl-alt-j": "tab.new"}}"#;
        let marked = format!("\u{feff}{text}");
        assert_eq!(super::parse(&marked).unwrap().len(), super::parse(text).unwrap().len());
        std::fs::write(super::path(), text).unwrap();
        let plain = super::listing();
        assert!(plain.contains(&("global".into(), "ctrl-alt-j".into(), "tab.new".into())), "{plain:?}");
        std::fs::write(super::path(), &marked).unwrap();
        assert_eq!(super::listing(), plain);
        // Nothing behind the mark is as wrong as an empty file, and a mark inside is no mark.
        for bad in ["", "\u{feff}", "\u{feff}{", "{\u{feff}}"] {
            assert!(super::parse(bad).is_err(), "{bad:?}");
        }
    }

    // The person's own changes (Settings > Keyboard).

    fn changes(value: serde_json::Value) -> crate::settings::KeyChanges {
        serde_json::from_value(value).unwrap()
    }

    fn set_keys(value: &serde_json::Value) {
        crate::settings::set(crate::settings::Settings { keys: changes(value.clone()), ..Default::default() });
    }

    /// `change` on `keys`, installed as the app would: the new `keys` and who lost a key.
    fn changed(keys: &serde_json::Value, op: serde_json::Value) -> (serde_json::Value, Vec<String>) {
        let mut done = super::change(keys.clone(), &op).unwrap();
        set_keys(&done["keys"]);
        (done["keys"].take(), serde_json::from_value(done["lost"].take()).unwrap())
    }

    fn keys_of(section: &str, action: &str) -> Vec<String> {
        super::listing().into_iter().filter(|(s, _, a)| s == section && a == action).map(|(_, k, _)| k).collect()
    }

    #[gpui::test]
    fn a_change_is_what_the_keymap_and_the_listing_then_say(cx: &mut gpui::TestAppContext) {
        if !in_own_home("a_change_is_what_the_keymap_and_the_listing_then_say") {
            return;
        }
        use serde_json::json;
        let window = |keys: &str, cx: &gpui::App| runs(keys, &["HyperOx"], cx);
        cx.update(|cx| super::install(super::parse(super::DEFAULTS).unwrap(), cx));
        let main = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        let (shipped, new_tab, free) = (keys_of("global", "tab.new").remove(0), format!("{main}-alt-n"), format!("{main}-alt-m"));
        let others = keys_of("global", "space.select:1");

        let (keys, lost) = changed(&serde_json::Value::Null, json!({"op": "set", "section": "global", "action": "tab.new", "from": shipped, "to": new_tab}));
        assert_eq!(keys, json!({"global": {shipped.as_str(): "off", new_tab.as_str(): "tab.new"}}));
        assert!(lost.is_empty(), "{lost:?}");
        assert_eq!((keys_of("global", "tab.new"), keys_of("global", "space.select:1")), (vec![new_tab.clone()], others));
        cx.update(|cx| {
            super::rebind(cx);
            assert_eq!((window(&new_tab, cx).as_deref(), window(&shipped, cx)), (Some("tab.new"), None));
        });

        // A key another command has: it moves, and that command is named.
        let (taken, lost) = changed(&keys, json!({"op": "set", "section": "global", "action": "space.new", "to": new_tab}));
        assert_eq!(lost, ["New tab"]);
        assert!(keys_of("global", "tab.new").is_empty());
        cx.update(|cx| {
            super::rebind(cx);
            assert_eq!(window(&new_tab, cx).as_deref(), Some("space.new"));
        });
        // Giving the first command its own key again takes it back from the second.
        let (back, lost) = changed(&taken, json!({"op": "reset", "section": "global", "action": "tab.new"}));
        assert!(lost.is_empty() && keys_of("global", "tab.new") == [shipped.clone()], "{back} {lost:?}");

        // Off, and back again: nothing of it is left in the file.
        let (off, _) = changed(&json!({}), json!({"op": "off", "section": "global", "from": shipped}));
        assert_eq!(off, json!({"global": {shipped.as_str(): "off"}}));
        cx.update(|cx| {
            super::rebind(cx);
            assert_eq!(window(&shipped, cx), None, "the program gets it");
        });
        assert_eq!(changed(&off, json!({"op": "reset", "section": "global", "action": "tab.new"})).0, json!({}));

        // Another section's key is taken too, and a reset of its first owner takes the newcomer's.
        let find = keys_of("terminal", "terminal.search").remove(0);
        let (moved, lost) = changed(&json!({}), json!({"op": "set", "section": "global", "action": "tab.new", "from": null, "to": find}));
        assert_eq!(lost, ["Search terminal"]);
        assert!(keys_of("terminal", "terminal.search").is_empty());
        let (restored, lost) = changed(&moved, json!({"op": "reset", "section": "terminal", "action": "terminal.search"}));
        assert_eq!(lost, ["New tab"]);
        assert_eq!((restored, keys_of("global", "tab.new")), (json!({}), vec![shipped.clone()]));

        // An object action keeps its arguments; one key of several changes alone.
        let object = r#"{"command":"app.theme","args":{"name":"x"}}"#;
        let (keys, _) = changed(&json!({}), json!({"op": "set", "section": "global", "action": object, "to": free}));
        assert_eq!(keys["global"][&free], serde_json::from_str::<serde_json::Value>(object).unwrap());
        set_keys(&json!({}));
        let zoom = keys_of("global", "app.zoom_in");
        assert_eq!(zoom.len(), 2, "{zoom:?}");
        changed(&json!({}), json!({"op": "set", "section": "global", "action": "app.zoom_in", "from": zoom[0], "to": free}));
        let mut now = vec![zoom[1].clone(), free.clone()];
        now.sort();
        assert_eq!(keys_of("global", "app.zoom_in"), now);

        for bad in [json!({"op": "set", "section": "global", "action": "tab.new", "to": "m"}), json!({"op": "off", "section": "global"}), json!({"op": "gone", "section": "global"}), json!({})] {
            assert!(super::change(json!({}), &bad).is_err(), "{bad}");
        }
        assert!(super::change(json!(5), &json!({"op": "off", "section": "global", "from": "f2"})).is_err());
    }

    #[gpui::test]
    fn an_entry_that_cannot_be_used_is_shown_and_costs_no_other_key(cx: &mut gpui::TestAppContext) {
        if !in_own_home("an_entry_that_cannot_be_used_is_shown_and_costs_no_other_key") {
            return;
        }
        use serde_json::json;
        let bad = json!({
            "global": {"f7": "gone.mod_command", "f8": "frobnicate", "f9": 7, "": "tab.new", "f2": "nomod.x", "f10": "tab.new", super::ESCAPE_HATCH: "off"},
            "nowhere": {"f11": "tab.new"},
        });
        set_keys(&bad);
        cx.update(|cx| {
            super::install(super::parse(super::DEFAULTS).unwrap(), cx);
            assert_eq!(runs("f10", &["HyperOx"], cx).as_deref(), Some("tab.new"));
            assert_eq!(runs("f2", &["HyperOx"], cx).as_deref(), Some("tab.rename"), "a bad entry turns nothing off");
            assert_eq!(runs("f7", &["HyperOx"], cx), None);
            assert_eq!(runs(super::ESCAPE_HATCH, &["HyperOx"], cx).as_deref(), Some("app.reset"));
        });
        let page = super::page();
        let skipped: Vec<(&str, &str)> = page["skipped"].as_array().unwrap().iter().map(|s| (s["section"].as_str().unwrap(), s["keys"].as_str().unwrap())).collect();
        assert_eq!(skipped, [("global", ""), ("global", super::ESCAPE_HATCH), ("global", "f2"), ("global", "f7"), ("global", "f8"), ("global", "f9"), ("nowhere", "f11")]);
        assert_eq!(page["problem"], serde_json::Value::Null);
    }

    #[test]
    fn a_press_is_refused_warned_about_or_says_who_has_it() {
        if !in_own_home("a_press_is_refused_warned_about_or_says_who_has_it") {
            return;
        }
        use serde_json::json;
        for refused in ["m", "shift-m", "enter", "tab", "shift-tab", "up", "space", "", "ctrl-a ctrl-b", super::ESCAPE_HATCH] {
            assert!(super::check("global", "tab.new", refused)["problem"].is_string(), "{refused:?}");
        }
        for free in ["f5", "shift-f5", "ctrl-alt-m", "alt-enter", "ctrl-shift-m"] {
            let found = super::check("global", "tab.new", free);
            assert_eq!((&found["problem"], &found["note"]), (&serde_json::Value::Null, &serde_json::Value::Null), "{free}: {found}");
        }
        assert!(super::check("global", "tab.new", "ctrl-a")["note"].is_string());
        // Its own key is no clash; another's is, in any spelling and from a section in force with it.
        assert_eq!(super::check("global", "tab.rename", "f2")["taken"], json!([]));
        assert_eq!(super::check("global", "tab.new", "f2")["taken"], json!(["Rename tab"]));
        assert_eq!(super::check("terminal", "terminal.copy", "f2")["taken"], json!(["Rename tab"]));
        // The voice key counts while voice is on, and voice sees a changed key.
        let voice = |enabled, keys: &serde_json::Value| {
            let voice = crate::settings::Voice { enabled, shortcut: "f6".into(), mode: Default::default(), model: None };
            crate::settings::set(crate::settings::Settings { voice, keys: changes(keys.clone()), ..Default::default() });
        };
        voice(true, &json!({}));
        assert_eq!(super::check("global", "tab.new", "f6")["taken"], json!(["Voice typing"]));
        voice(false, &json!({}));
        assert_eq!(super::check("global", "tab.new", "f6")["taken"], json!([]));
        voice(true, &json!({"global": {"f6": "tab.new"}}));
        assert!(super::clash("f6", &super::listing(), &[]).unwrap_err().contains("New tab"));
        voice(true, &json!({"global": {"f2": "off"}}));
        assert!(super::clash("f2", &super::listing(), &[]).is_ok());
    }

    #[test]
    fn the_page_lists_every_shortcut_and_says_what_cannot_be_read() {
        if !in_own_home("the_page_lists_every_shortcut_and_says_what_cannot_be_read") {
            return;
        }
        use serde_json::json;
        let rows = |page: &serde_json::Value| page["rows"].as_array().unwrap().clone();
        let page = super::page();
        for row in rows(&page) {
            let words = row["words"].as_str().unwrap();
            assert!(!words.is_empty() && !words.contains('.') && row["group"] != "Mods" || row["group"] == "Mods", "{row}");
            assert_eq!(row["changed"], false, "{row}");
        }
        set_keys(&json!({"global": {"f2": "off"}}));
        let page = super::page();
        let renamed = rows(&page).into_iter().find(|r| r["action"] == "tab.rename").expect("a row with its key off stays");
        assert_eq!((&renamed["keys"], &renamed["changed"], &renamed["words"]), (&json!([]), &json!(true), &json!("Rename tab")));

        std::fs::write(super::path(), "{").unwrap();
        assert!(super::page()["problem"].as_str().unwrap().contains("keys.json"));
        assert!(super::change(json!({}), &json!({"op": "off", "section": "global", "from": "f2"})).is_err());
        assert_eq!(std::fs::read_to_string(super::path()).unwrap(), "{");
        std::fs::remove_file(super::path()).unwrap();
        for bad in ["[", r#"{"keys": 5}"#, r#"{"keys": {"global": 5}}"#] {
            std::fs::write(crate::settings::path(), bad).unwrap();
            assert!(super::page()["problem"].as_str().unwrap().contains("settings.json"), "{bad}");
            assert_eq!(std::fs::read_to_string(crate::settings::path()).unwrap(), bad);
        }
    }

    #[test]
    fn the_keys_in_settings_json_are_read_kept_and_left_out_when_there_are_none() {
        if !in_own_home("the_keys_in_settings_json_are_read_kept_and_left_out_when_there_are_none") {
            return;
        }
        use serde_json::json;
        let mine = json!({"global": {"f2": "off"}});
        std::fs::write(crate::settings::path(), json!({"zoom": 1.2, "keys": mine, "newer": true}).to_string()).unwrap();
        let person = crate::settings::load_person().unwrap();
        assert_eq!(person.keys, changes(mine.clone()));
        // Saving something else leaves them and a newer version's key.
        let mut next = person.clone();
        next.zoom = 1.3;
        crate::settings::write_changes(&person, &next).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(crate::settings::path()).unwrap()).unwrap();
        assert_eq!((&saved["keys"], &saved["newer"]), (&mine, &json!(true)));
        let mut cleared = next.clone();
        cleared.keys.clear();
        crate::settings::write_changes(&next, &cleared).unwrap();
        assert!(!std::fs::read_to_string(crate::settings::path()).unwrap().contains("\"keys\""));
        assert!(!serde_json::to_string(&crate::settings::Person::default()).unwrap().contains("\"keys\""));
    }

    fn own_key(section: &str, action: &str) -> String {
        keys_of(section, action).into_iter().next().unwrap_or_else(|| panic!("no shipped key for {action}"))
    }

    /// Where the keymap, with the keyboard in `contexts`, runs something else than the listing says.
    /// `sections` are those in force there, the strongest first.
    fn disagreements(sections: &[&str], contexts: &[&str], cx: &gpui::App) -> Vec<String> {
        let listing = super::listing();
        let contexts: Vec<_> = contexts.iter().map(|c| gpui::KeyContext::parse(c).unwrap()).collect();
        let keymap = cx.key_bindings();
        let mut wrong = Vec::new();
        for (_, keys, _) in listing.iter().filter(|(_, k, _)| k != super::ESCAPE_HATCH && super::strokes(k).is_some_and(|s| s.len() == 1)) {
            let says = sections.iter().find_map(|at| listing.iter().find(|(s, k, _)| s == at && super::same(k, keys)));
            let Some((section, _, action)) = says else { continue };
            let value = serde_json::from_str(action).ok().filter(serde_json::Value::is_object).unwrap_or_else(|| serde_json::json!(action));
            let said = super::parse(&serde_json::json!({ section.as_str(): { keys.as_str(): value } }).to_string()).unwrap();
            let said = said.first().filter(|_| action != "terminal");
            let (found, _) = keymap.borrow().bindings_for_input(&[gpui::Keystroke::parse(keys).unwrap()], &contexts);
            let agree = match (said, found.first()) {
                (None, None) => true,
                (Some(a), Some(b)) => a.action().partial_eq(b.action()),
                _ => false,
            };
            if !agree {
                wrong.push(format!("{keys}: listed as {action} ({section}), runs {:?}", found.first().map(|b| format!("{:?}", b.action()))));
            }
        }
        wrong
    }

    fn all_agree(after: &str, cx: &gpui::App) {
        let places: [(&[&str], &[&str]); 3] = [
            (&["layout:main", "global"], &["HyperOx layout=main"]),
            (&["terminal", "layout:main", "global"], &["HyperOx layout=main", "Terminal"]),
            (&["mod:todo", "layout:main", "global"], &["HyperOx layout=main", "Mod mod=todo"]),
        ];
        for (sections, contexts) in places {
            let wrong = disagreements(sections, contexts, cx);
            assert!(wrong.is_empty(), "after {after}, in {contexts:?}: {wrong:#?}");
        }
        // The page's rows are the same list.
        let page = super::page();
        let mut rows: Vec<(String, String, String)> = page["rows"].as_array().unwrap().iter().flat_map(|r| {
            let of = |name: &str| r[name].as_str().unwrap().to_owned();
            r["keys"].as_array().unwrap().iter().map(move |k| (of("section"), k.as_str().unwrap().to_owned(), of("action")))
        }).collect();
        let mut listed: Vec<_> = super::listing().into_iter().filter(|(.., a)| a != "terminal").collect();
        // Tab belongs to the file editor, not to the keymap: the page only tells of it.
        let told: Vec<_> = rows.extract_if(.., |(.., a)| a == "editor.suggestion").collect();
        assert_eq!(told, [("global".into(), "tab".into(), "editor.suggestion".into())], "after {after}");
        rows.sort();
        listed.sort();
        assert_eq!(rows, listed, "after {after}");
    }

    #[gpui::test]
    fn keymap_listing_and_page_agree_after_every_change_in_every_section(cx: &mut gpui::TestAppContext) {
        if !in_own_home("keymap_listing_and_page_agree_after_every_change_in_every_section") {
            return;
        }
        use serde_json::json;
        cx.update(|cx| super::install(super::parse(super::DEFAULTS).unwrap(), cx));
        cx.update(|cx| all_agree("nothing", cx));
        let (tab, space, find) = (own_key("global", "tab.new"), own_key("global", "space.new"), own_key("terminal", "terminal.search"));
        let set = |section: &str, action: &str, from: Option<&str>, to: &str| json!({"op": "set", "section": section, "action": action, "from": from, "to": to});
        let reset = |section: &str, action: &str| json!({"op": "reset", "section": section, "action": action});
        let mut keys = json!({});
        // The change, who loses a key, and whether voice may then have New tab's shipped key.
        for (op, lost, free) in [
            (set("global", "tab.new", Some(&tab), &tab), vec![], false),
            (set("global", "tab.new", Some(&tab), "ctrl-alt-m"), vec![], true),
            (set("global", "tab.new", Some("ctrl-alt-m"), "alt-ctrl-m"), vec![], true),
            (reset("global", "tab.new"), vec![], false),
            (set("global", "tab.new", Some(&tab), &find), vec!["Search terminal"], true),
            (set("terminal", "terminal.search", None, &find), vec!["New tab"], true),
            (reset("global", "tab.new"), vec![], false),
            (set("mod:todo", "pane.zoom", None, &space), vec!["New space"], false),
            (set("layout:main", "app.palette", None, &space), vec!["Zoom pane"], false),
            (reset("global", "space.new"), vec!["Command palette"], false),
            (set("terminal", "terminal.search", Some(&find), &tab), vec!["New tab"], false),
            (json!({"op": "off", "section": "terminal", "from": tab}), vec![], true),
            (reset("terminal", "terminal.search"), vec![], true),
            (reset("global", "tab.new"), vec![], false),
        ] {
            let (next, said) = changed(&keys, op.clone());
            keys = next;
            assert_eq!(said, lost, "{op}");
            cx.update(|cx| {
                super::rebind(cx);
                all_agree(&op.to_string(), cx);
            });
            assert_eq!(super::clash(&tab, &super::listing(), &[]).is_ok(), free, "{op}");
        }
        assert_eq!(keys, json!({}), "everything was reset");
    }

    #[gpui::test]
    fn a_layouts_own_key_stays_stronger_than_a_changed_one_for_the_window(cx: &mut gpui::TestAppContext) {
        if !in_own_home("a_layouts_own_key_stays_stronger_than_a_changed_one_for_the_window") {
            return;
        }
        std::fs::write(super::path(), r#"{"global":{"f6":"space.new"},"layout:main":{"f5":"terminal","f6":"pane.zoom"}}"#).unwrap();
        // f5 is what the page saves: it does not ask, as the layout gives that key to the program.
        set_keys(&serde_json::json!({"global": {"f5": "tab.new", "f6": "app.palette"}}));
        cx.update(|cx| {
            super::install(super::load().unwrap(), cx);
            all_agree("a changed key a layout has too", cx);
        });
    }

    #[gpui::test]
    fn a_key_moves_between_voice_typing_and_a_command_as_it_is_said(cx: &mut gpui::TestAppContext) {
        if !in_own_home("a_key_moves_between_voice_typing_and_a_command_as_it_is_said") {
            return;
        }
        use serde_json::json;
        let places: [&[&str]; 2] = [&["HyperOx"], &["HyperOx", "Terminal"]];
        let voice_on = |shortcut: &str, keys: &serde_json::Value, cx: &mut gpui::App| {
            let voice = crate::settings::Voice { enabled: true, shortcut: shortcut.into(), mode: Default::default(), model: None };
            crate::settings::set(crate::settings::Settings { voice, keys: changes(keys.clone()), ..Default::default() });
            super::rebind(cx);
        };
        let run = |keys: &str, cx: &gpui::App| places.map(|at| runs(keys, at, cx).unwrap_or_default());
        let key = crate::voice::DEFAULT_SHORTCUT;
        cx.update(|cx| {
            super::install(super::parse(super::DEFAULTS).unwrap(), cx);
            voice_on(key, &json!({}), cx);
            assert_eq!(run(key, cx), ["voice.toggle", "voice.toggle"]);
            assert_eq!(super::check("global", "tab.new", key)["taken"], json!(["Voice typing"]));

            for (section, action, now) in [("global", "tab.new", ["tab.new", "tab.new"]), ("terminal", "terminal.search", ["", "terminal.search"])] {
                let taken = super::change(json!({}), &json!({"op": "set", "section": section, "action": action, "to": key})).unwrap();
                voice_on(key, &taken["keys"], cx);
                assert_eq!(run(key, cx), now, "voice has it nowhere");
                assert!(super::shortcut_problem(key, cx).unwrap_err().contains("already used by"));
                let back = super::change(taken["keys"].clone(), &json!({"op": "reset", "section": section, "action": action})).unwrap();
                assert_eq!(back, json!({"keys": {}, "lost": []}));
                voice_on(key, &back["keys"], cx);
                assert_eq!(run(key, cx), ["voice.toggle", "voice.toggle"]);
                assert!(super::shortcut_problem(key, cx).is_ok());
            }

            // Voice on a key New tab gave up: a reset takes it back and says so.
            let shipped = own_key("global", "tab.new");
            let given = json!({"global": {shipped.as_str(): "off"}});
            voice_on(&shipped, &given, cx);
            assert_eq!(run(&shipped, cx), ["voice.toggle", "voice.toggle"]);
            let back = super::change(given, &json!({"op": "reset", "section": "global", "action": "tab.new"})).unwrap();
            assert_eq!(back, json!({"keys": {}, "lost": ["Voice typing"]}));
            voice_on(&shipped, &back["keys"], cx);
            assert_eq!(run(&shipped, cx), ["tab.new", "tab.new"]);
            assert!(super::shortcut_problem(&shipped, cx).unwrap_err().contains("New tab"));
        });
    }

    #[test]
    fn voice_typing_is_not_said_to_lose_a_key_it_does_not_have() {
        if !in_own_home("voice_typing_is_not_said_to_lose_a_key_it_does_not_have") {
            return;
        }
        use serde_json::json;
        // Chosen by hand in settings.json: New tab has it, so voice is not bound.
        let shipped = own_key("global", "tab.new");
        let keys = json!({"global": {"ctrl-alt-m": "tab.new"}});
        let voice = crate::settings::Voice { enabled: true, shortcut: shipped.clone(), mode: Default::default(), model: None };
        crate::settings::set(crate::settings::Settings { voice, keys: changes(keys.clone()), ..Default::default() });
        let asked = super::check("global", "space.new", &shipped)["taken"].clone();
        let reset = super::change(keys, &json!({"op": "reset", "section": "global", "action": "tab.new"})).unwrap()["lost"].clone();
        assert_eq!((asked, reset), (json!(["New tab"]), json!([])));
    }

    #[test]
    fn a_reset_names_the_command_of_the_same_section_that_loses_its_key() {
        if !in_own_home("a_reset_names_the_command_of_the_same_section_that_loses_its_key") {
            return;
        }
        use serde_json::json;
        let (tab, palette) = (own_key("global", "tab.new"), own_key("global", "app.palette"));
        let (keys, lost) = changed(&json!({}), json!({"op": "set", "section": "global", "action": "tab.new", "from": tab, "to": palette}));
        assert_eq!(lost, ["Command palette"]);
        let (_, lost) = changed(&keys, json!({"op": "reset", "section": "global", "action": "app.palette"}));
        assert_eq!((keys_of("global", "app.palette"), keys_of("global", "tab.new")), (vec![palette], vec![]));
        assert_eq!(lost, ["New tab"], "New tab has no key left and nobody is told");
    }

    #[gpui::test]
    fn entries_written_by_hand_are_used_or_kept_and_never_take_the_reset_key(cx: &mut gpui::TestAppContext) {
        if !in_own_home("entries_written_by_hand_are_used_or_kept_and_never_take_the_reset_key") {
            return;
        }
        use serde_json::json;
        let respelled = "shift-alt-ctrl-escape";
        let chord = format!("{} a", super::ESCAPE_HATCH);
        let mine = json!({
            "global": {
                "alt-ctrl-m": "tab.new", "ctrl-alt-m": "space.new", "ctrl-alt-k ctrl-alt-s": "pane.zoom",
                "f7": null, "f8": ["tab.new"], "f9": "", respelled: "tab.new", chord.as_str(): "tab.new",
            },
            "terminal": {},
            "mod:": {"f5": "tab.new"},
        });
        let hatch = |cx: &gpui::App| {
            let keymap = cx.key_bindings();
            let at = [gpui::KeyContext::parse("HyperOx").unwrap()];
            let (found, waits) = keymap.borrow().bindings_for_input(&[gpui::Keystroke::parse(super::ESCAPE_HATCH).unwrap()], &at);
            (found.first().map(|b| b.action().as_any().downcast_ref::<gpui_shell::action::ShellAction>().unwrap().id().to_owned()), waits)
        };
        set_keys(&mine);
        cx.update(|cx| {
            super::install(super::parse(super::DEFAULTS).unwrap(), cx);
            all_agree("entries by hand", cx);
            assert_eq!(runs("ctrl-alt-m", &["HyperOx"], cx).as_deref(), Some("space.new"), "one of two spellings counts");
            assert_eq!(hatch(cx), (Some("app.reset".into()), false));
        });
        let page = super::page();
        let mut skipped: Vec<&str> = page["skipped"].as_array().unwrap().iter().map(|s| s["keys"].as_str().unwrap()).collect();
        skipped.sort_unstable();
        assert_eq!(skipped, ["f5", "f7", "f8", "f9", respelled]);

        // The first stroke of a longer shortcut: asked, then the longer one goes.
        assert_eq!(super::check("global", "app.palette", "ctrl-alt-k")["taken"], json!(["Zoom pane"]));
        let (keys, lost) = changed(&mine, json!({"op": "set", "section": "global", "action": "app.palette", "to": "ctrl-alt-k"}));
        assert_eq!(lost, ["Zoom pane"]);
        cx.update(|cx| {
            super::rebind(cx);
            assert_eq!(runs("ctrl-alt-k", &["HyperOx"], cx).as_deref(), Some("app.palette"));
        });
        // What can't be used is theirs to correct: a change next to it keeps it.
        for entry in ["f7", "f8", "f9", respelled] {
            assert_eq!(keys["global"].get(entry), mine["global"].get(entry), "{entry}");
        }
        assert_eq!(keys["mod:"], mine["mod:"]);
    }

    #[test]
    fn changes_lie_over_a_keys_json_edited_by_hand_or_missing() {
        if !in_own_home("changes_lie_over_a_keys_json_edited_by_hand_or_missing") {
            return;
        }
        use serde_json::json;
        assert!(!super::path().exists());
        let shipped = own_key("global", "tab.new");
        assert_eq!(changed(&json!({}), json!({"op": "off", "section": "global", "from": shipped})).0, json!({"global": {shipped.as_str(): "off"}}));

        // The same saved change over the person's own file: it names a key that is not there, which harms nothing.
        std::fs::write(super::path(), "\u{feff}{\"global\":{\"f5\":\"tab.new\"}}").unwrap();
        assert_eq!(keys_of("global", "tab.new"), ["f5"]);
        let (keys, _) = changed(&json!({}), json!({"op": "set", "section": "global", "action": "tab.new", "from": "f5", "to": "f6"}));
        assert_eq!((&keys, keys_of("global", "tab.new")), (&json!({"global": {"f5": "off", "f6": "tab.new"}}), vec!["f6".to_owned()]));
        assert_eq!(changed(&keys, json!({"op": "reset", "section": "global", "action": "tab.new"})).0, json!({}));
        assert_eq!(keys_of("global", "tab.new"), ["f5"]);

        // There, but not to be read: said, and nothing is made of it.
        std::fs::remove_file(super::path()).unwrap();
        std::fs::create_dir(super::path()).unwrap();
        assert!(super::page()["problem"].as_str().unwrap().contains("keys.json"));
        assert!(super::change(json!({}), &json!({"op": "off", "section": "global", "from": "f5"})).is_err());
    }

    #[test]
    fn the_page_says_when_one_bad_entry_keeps_keys_json_from_being_used() {
        if !in_own_home("the_page_says_when_one_bad_entry_keeps_keys_json_from_being_used") {
            return;
        }
        let mut quiet = Vec::new();
        for bad in [r#"{"global":{"f5":"tab.new","f6":"frobnicate"}}"#, r#"{"global":{"f5":"tab.new"},"nowhere":{}}"#] {
            std::fs::write(super::path(), bad).unwrap();
            assert!(super::load().is_err(), "none of it is bound: {bad}");
            if super::page()["problem"].is_null() {
                quiet.push(bad);
            }
        }
        assert!(quiet.is_empty(), "the page lists f5 as New tab's although nothing is bound, without a word: {quiet:#?}");
    }

    #[gpui::test]
    fn every_shortcut_can_be_turned_off_and_reset_and_the_reset_key_stays(cx: &mut gpui::TestAppContext) {
        if !in_own_home("every_shortcut_can_be_turned_off_and_reset_and_the_reset_key_stays") {
            return;
        }
        use serde_json::json;
        cx.update(|cx| super::install(super::parse(super::DEFAULTS).unwrap(), cx));
        let before = super::listing();
        let mut keys = json!({});
        for (section, k, _) in before.iter().filter(|(.., a)| a != "app.reset" && a != "terminal") {
            keys = changed(&keys, json!({"op": "off", "section": section, "from": k})).0;
        }
        assert!(super::listing().iter().all(|(.., a)| a == "terminal" || a == "app.reset"), "{:?}", super::listing());
        cx.update(|cx| {
            super::rebind(cx);
            for (_, k, _) in before.iter().filter(|(.., a)| a != "app.reset") {
                assert_eq!(runs(k, &["HyperOx", "Terminal"], cx), None, "{k}");
            }
            assert_eq!(runs(super::ESCAPE_HATCH, &["HyperOx", "Terminal"], cx).as_deref(), Some("app.reset"));
        });
        let page = super::page();
        for row in page["rows"].as_array().unwrap().iter().filter(|r| r["fixed"] != true) {
            assert_eq!((&row["keys"], &row["changed"]), (&json!([]), &json!(true)), "{row}");
            let (next, lost) = changed(&keys, json!({"op": "reset", "section": row["section"], "action": row["action"]}));
            assert!(lost.is_empty(), "{row} {lost:?}");
            keys = next;
        }
        assert_eq!((keys, super::listing()), (json!({}), before));
    }
}
