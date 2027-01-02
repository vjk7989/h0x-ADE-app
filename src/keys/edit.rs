//! Settings > Keyboard: what its rows show, and what a change makes of settings.json's `keys`.
//! Nothing here writes: the page writes what `change` returns.

use super::{
    ESCAPE_HATCH, Flat, KeyChanges, base, change_of, clash, command_of, current, defaults, flat, overlay, parse, path, same, strokes, title,
};
use gpui::{Keystroke, Modifiers};
use serde_json::{Value, json};

const GROUPS: [&str; 9] = ["Tab", "Pane", "Space", "Layout", "Terminal", "Agent", "Window", "App", "Mods"];

/// An action as the command palette says it.
fn words(action: &str) -> String {
    if let Some(text) = action.strip_prefix("send:") {
        return match text {
            "\u{17}" => "Delete the word before the cursor".into(),
            "\u{1b}b" => "Back one word".into(),
            "\u{1b}f" => "Forward one word".into(),
            _ => format!("Type {} into the terminal", json!(text)),
        };
    }
    let action = command_of(action);
    let (name, value) = action.split_once(':').unwrap_or((&action, ""));
    match (name, value) {
        ("mod.open", "picker") => "Go to space or tab\u{2026}",
        ("mod.open", "inbox") => "Agents that need you",
        ("pane.split", "right") => "Split right",
        ("pane.split", "down") => "Split down",
        ("pane.go", _) => return format!("Focus pane {value}"),
        ("pane.swap", _) => return format!("Swap pane {value}"),
        ("tab.prev", _) => "Previous tab",
        ("space.prev", _) => "Previous space",
        ("agent.prev", _) => "Previous agent",
        ("agent.new", _) => return format!("New session of agent {value}"),
        ("agent.waiting", _) => "Next agent that needs you",
        ("layout.switch", "") => "Next layout",
        ("layout.toggle", _) => return format!("Show or hide the {value}"),
        ("terminal.open", _) => "New terminal",
        ("terminal.copy", _) => "Copy",
        ("terminal.select_left", _) => "Select text to the left",
        ("terminal.select_right", _) => "Select text to the right",
        ("terminal.paste", _) => "Paste",
        ("terminal.hints", _) => "Copy a link or path on screen",
        ("app.palette", _) => "Command palette",
        ("app.help", _) => "Keys",
        ("app.settings", "") => "Settings",
        ("app.reset", _) => "Reset to the default screen",
        ("app.zoom_reset", _) => "Reset zoom",
        ("app.quit", _) => "Quit Hyper-0x",
        _ => return title(&action),
    }
    .into()
}

fn group(action: &str) -> usize {
    let action = command_of(action);
    let name = match action.as_str() {
        "mod.open:picker" => "tab",
        "mod.open:inbox" => "agent",
        "team.only" => "pane",
        a if a.starts_with("send:") => "terminal",
        a if a.starts_with("voice.") => "app",
        a => a.split_once('.').map_or(a, |(noun, _)| noun),
    };
    GROUPS.iter().position(|g| g.eq_ignore_ascii_case(name)).unwrap_or(GROUPS.len() - 1)
}

/// Where a section's keys count, when not everywhere.
fn place(section: &str) -> String {
    match section.split_once(':') {
        Some(("mod", name)) => format!("in {name}"),
        Some((_, name)) => format!("in the {name} layout"),
        None if section == "terminal" => "in a terminal".into(),
        None => String::new(),
    }
}

/// Why the page can't change anything now: a file it would have to guess at.
fn unreadable() -> Option<String> {
    if let Err(e) = crate::settings::load_person() {
        return Some(format!("settings.json can't be read ({e}). Fix the file, then change shortcuts here."));
    }
    if crate::settings::wrong_values().iter().any(|key| key == "keys") {
        return Some("settings.json's \"keys\" can't be used, so none of your changes count. Fix or remove it, then change shortcuts here.".into());
    }
    // As `load` reads it: one entry it refuses keeps the whole file from being used.
    let broken = match std::fs::read_to_string(path()) {
        Ok(text) => parse(&text).err(),
        Err(e) => (e.kind() != std::io::ErrorKind::NotFound).then(|| e.to_string()),
    };
    broken.map(|e| format!("keys.json can't be read ({e}), so the keys below may not be the ones in use. Fix the file, then change shortcuts here."))
}

/// The keys `action` has in `section`.
fn keys_of<'a>(keys: &'a Flat, section: &str, action: &str) -> Vec<&'a str> {
    keys.get(section).into_iter().flatten().filter(|(_, a)| *a == action).map(|(k, _)| k.as_str()).collect()
}

/// The page's rows: every action with a shortcut, now or before the person's changes.
pub fn page() -> Value {
    let base = base().unwrap_or_else(|_| flat(defaults()));
    let changes = crate::settings::get().keys.clone();
    let mut now = base.clone();
    overlay(&mut now, &changes);
    let mut rows: Vec<_> = base.iter().chain(&now).flat_map(|(section, keys)| keys.values().map(move |a| (group(a), words(a), section, a))).collect();
    rows.sort();
    rows.dedup();
    let mut rows: Vec<Value> = rows
        .into_iter()
        .filter(|(.., action)| *action != "terminal")
        .map(|(group, words, section, action)| {
            let keys = keys_of(&now, section, action);
            let changed = keys != keys_of(&base, section, action);
            json!({ "section": section, "action": action, "words": words, "group": GROUPS[group], "where": place(section), "keys": keys, "changed": changed })
        })
        .collect();
    rows.push(json!({ "section": "global", "action": "app.reset", "words": "Reset to the default screen", "group": "App", "where": "reserved", "keys": [ESCAPE_HATCH], "changed": false, "fixed": true }));
    rows.push(json!({ "section": "global", "action": "editor.suggestion", "words": "Take the suggested word in the file editor", "group": "App", "where": "in the file editor", "keys": ["tab"], "changed": false, "fixed": true }));
    let skipped: Vec<Value> = changes
        .iter()
        .flat_map(|(section, keys)| {
            keys.iter().filter_map(move |(k, v)| change_of(section, k, v).err().map(|why| json!({ "section": section, "keys": k, "why": why })))
        })
        .collect();
    json!({ "rows": rows, "skipped": skipped, "changed": !changes.is_empty(), "problem": unreadable() })
}

/// Why `keys` can't be a shortcut.
fn refusal(keys: &str) -> Option<String> {
    let Some(stroke) = Keystroke::parse(keys).ok().filter(|_| strokes(keys).is_some_and(|s| s.len() == 1)) else {
        return Some("That key can't be used.".into());
    };
    if same(keys, ESCAPE_HATCH) {
        return Some(format!("{keys} is reserved for resetting Hyper-0x ADE."));
    }
    let m = stroke.modifiers;
    let function_key = stroke.key.strip_prefix('f').is_some_and(|n| n.parse::<u8>().is_ok());
    (!m.control && !m.alt && !m.platform && !function_key)
        .then(|| format!("Programs in the terminal need {keys} for typing. Press it together with Ctrl, Alt or Cmd."))
}

/// Two sections can both be in force, except two mods or two layouts.
fn overlaps(a: &str, b: &str) -> bool {
    let kind = |s: &str| s.split(':').next().unwrap_or_default().to_owned();
    a == b || kind(a) != kind(b)
}

/// What else runs on `keys` where `section`'s keys count, as `(section, keys, action)`.
fn holders(now: &Flat, section: &str, keys: &str, action: &str) -> Vec<(String, String, String)> {
    let Some(wanted) = strokes(keys) else { return Vec::new() };
    now.iter()
        .filter(|(s, _)| overlaps(s, section))
        .flat_map(|(s, bound)| bound.iter().map(move |(k, a)| (s, k, a)))
        .filter(|(s, k, a)| strokes(k).is_some_and(|k| k.first() == wanted.first()) && *a != "terminal" && !(*s == section && *a == action))
        .map(|(s, k, a)| (s.clone(), k.clone(), a.clone()))
        .collect()
}

/// Whether voice typing's shortcut is `keys` and it is really bound: on, and nothing in `now` uses it.
fn voice_has(now: &Flat, keys: &str) -> bool {
    let voice = crate::settings::get().voice.clone();
    let listed: Vec<_> = now.iter().flat_map(|(s, bound)| bound.iter().map(move |(k, a)| (s.clone(), k.clone(), a.clone()))).collect();
    voice.enabled && same(&voice.shortcut, keys) && clash(&voice.shortcut, &listed, &[]).is_ok()
}

/// Who has `keys` where `section`'s keys count, other than `action` there.
fn users(now: &Flat, section: &str, keys: &str, action: &str) -> Vec<String> {
    let mut users: Vec<String> = holders(now, section, keys, action).iter().map(|(.., a)| words(a)).collect();
    if action != "voice.toggle" && voice_has(now, keys) {
        users.push("Voice typing".into());
    }
    users.dedup();
    users
}

/// What a press means before it is saved: refused, a warning, or who has it.
pub fn check(section: &str, action: &str, keys: &str) -> Value {
    let refused = refusal(keys);
    let mut taken = Vec::new();
    if refused.is_none() {
        let mut now = base().unwrap_or_else(|_| flat(defaults()));
        overlay(&mut now, &crate::settings::get().keys);
        taken = users(&now, section, keys, action);
    }
    let ctrl_letter = Keystroke::parse(keys)
        .is_ok_and(|k| k.modifiers == Modifiers::control() && k.key.len() == 1 && k.key.chars().all(|c| c.is_ascii_alphabetic()));
    let note = (refused.is_none() && ctrl_letter).then_some("Programs in the terminal will no longer get this key.");
    json!({ "problem": refused, "note": note, "taken": taken })
}

/// `keys` without the shortcut in `section`: the person's own entry goes, keys.json's is turned off.
fn release(changes: &mut KeyChanges, base: &Flat, section: &str, keys: &str) {
    let entries = changes.entry(section.to_owned()).or_default();
    entries.retain(|k, _| !same(k, keys));
    if let Some(shipped) = base.get(section).into_iter().flatten().map(|(k, _)| k).find(|k| same(k, keys)) {
        entries.insert(shipped.clone(), "off".into());
    }
}

/// The action an entry gives its key, if any.
fn given(value: &Value) -> Option<String> {
    match value {
        Value::String(a) if a != "off" => Some(current(a)),
        Value::Object(_) => Some(value.to_string()),
        _ => None,
    }
}

/// settings.json's `keys` after `op`: `{op: "set", section, action, to, from?}` (whoever else has `to` loses it),
/// `{op: "off", section, from}`, `{op: "reset", section, action}` or `{op: "reset_all"}`. Returns `{keys, lost}`,
/// who lost a key by it; for "off", also `has`, who has that key now.
pub fn change(keys: Value, op: &Value) -> Result<Value, String> {
    let mut changes: KeyChanges = match keys {
        Value::Null => KeyChanges::new(),
        keys => serde_json::from_value(keys).map_err(|e| format!("settings.json's \"keys\" can't be used: {e}"))?,
    };
    let base = base()?;
    let text = |name: &str| op[name].as_str().ok_or_else(|| format!("{name} is missing"));
    let op_name = text("op")?;
    let mut now = base.clone();
    overlay(&mut now, &changes);
    if op_name == "reset_all" {
        let voice = crate::settings::get().voice.shortcut.clone();
        let lost: &[&str] = if voice_has(&now, &voice) && !voice_has(&base, &voice) { &["Voice typing"] } else { &[] };
        return Ok(json!({ "keys": {}, "lost": lost }));
    }
    let section = text("section")?;
    // The action the change is for, and the keys whose users it may change.
    let (action, touched): (&str, Vec<&str>) = match op_name {
        "set" => (text("action")?, vec![text("to")?]),
        "off" => ("", vec![text("from")?]),
        "reset" => (text("action")?, keys_of(&base, section, text("action")?)),
        op => return Err(format!("unknown change {op:?}")),
    };
    let of = |now: &Flat| -> Vec<String> { touched.iter().flat_map(|k| users(now, section, k, action)).collect() };
    let had = of(&now);
    match op_name {
        "set" => {
            let to = text("to")?;
            if let Some(why) = refusal(to) {
                return Err(why);
            }
            for (s, k, a) in holders(&now, section, to, action) {
                release(&mut changes, &base, &s, &k);
            }
            if let Some(from) = op["from"].as_str() {
                release(&mut changes, &base, section, from);
            }
            let entries = changes.entry(section.to_owned()).or_default();
            entries.retain(|k, _| !same(k, to));
            let shipped = base.get(section).into_iter().flatten().find(|(k, _)| same(k, to));
            if shipped.is_none_or(|(_, a)| a != action) {
                let value = serde_json::from_str::<Value>(action).ok().filter(Value::is_object).unwrap_or_else(|| action.into());
                entries.insert(to.to_owned(), value);
            }
        }
        "off" => release(&mut changes, &base, section, text("from")?),
        _ => {
            let shipped = &touched;
            if let Some(entries) = changes.get_mut(section) {
                entries.retain(|k, v| given(v).as_deref() != Some(action) && !shipped.iter().any(|s| same(s, k)));
            }
            // A key that comes back may have been given away in another section.
            for key in shipped {
                for (s, k, _) in holders(&now, section, key, action) {
                    if s != section
                        && let Some(entries) = changes.get_mut(&s)
                    {
                        entries.remove(&k);
                    }
                }
            }
        }
    }
    changes.retain(|_, entries| !entries.is_empty());
    let mut after = base.clone();
    overlay(&mut after, &changes);
    let has = of(&after);
    if op_name == "off" {
        return Ok(json!({ "keys": changes, "lost": [], "has": has }));
    }
    let mut lost: Vec<String> = had.into_iter().filter(|user| !has.contains(user)).collect();
    lost.dedup();
    Ok(json!({ "keys": changes, "lost": lost }))
}
