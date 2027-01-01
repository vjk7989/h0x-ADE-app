//! Live settings and the resolved layout look, including persisted app zoom.
//!
//! A theme is a palette plus optional color overrides: a built-in preset
//! (graphite, ink, moss, paper) or `themes/<name>.json`. Chrome colors are
//! derived from the palette (dark or light by its background), so every
//! theme is consistent and overrides only need what they change.

use crate::vt::Rgb;
use gpui::{Hsla, Pixels, Rgba, px};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

/// A terminal palette, as h0x-ade shipped them.
#[derive(Clone)]
struct Palette {
    background: u32,
    foreground: u32,
    selection: u32,
    cursor: Option<u32>,
    ansi: [u32; 16],
    /// working, blocked, done: the presets pick their own; theme files take
    /// them from ansi (yellow, red, blue). Idle is grey: it needs nobody.
    status: Option<[u32; 3]>,
}

const DARK_STATUS: Option<[u32; 3]> = Some([0xe5c07b, 0xf0705f, 0x76a8ff]);

const GRAPHITE: Palette = Palette {
    background: 0x17191d,
    foreground: 0xd2d4d9,
    selection: 0x394454,
    cursor: None,
    status: DARK_STATUS,
    ansi: [
        0x45484f, 0xdc8c95, 0xa6bd91, 0xd8be87, 0x96b2d7, 0xb5a2ce, 0x8cbdc3, 0xd2d4d9, 0x818793, 0xf0a5ad, 0xbad5a2, 0xead2a1, 0xb0cbef,
        0xcbb7e6, 0xa4d5db, 0xf0f0f2,
    ],
};
const INK: Palette = Palette {
    background: 0x111720,
    foreground: 0xcdd6e4,
    selection: 0x344861,
    cursor: None,
    status: DARK_STATUS,
    ansi: [
        0x414b5a, 0xe58c9a, 0x89c5aa, 0xd9be82, 0x91b6ee, 0xb9a0e2, 0x85c4d0, 0xcdd6e4, 0x7f91a7, 0xf5a5b2, 0xa5dec3, 0xedd39c, 0xaccbfa,
        0xd0b7f4, 0xa0dce5, 0xf0f5fc,
    ],
};
const MOSS: Palette = Palette {
    background: 0x151c19,
    foreground: 0xcdd7ce,
    selection: 0x354a40,
    cursor: None,
    status: DARK_STATUS,
    ansi: [
        0x435248, 0xdf978d, 0xa0c4a2, 0xd4bc8b, 0x99b9cd, 0xbba4c8, 0x8bbdb5, 0xcdd7ce, 0x82968a, 0xf1afa3, 0xb8dab9, 0xe9d2a5, 0xb1d0e2,
        0xd1bddc, 0xa4d6ca, 0xeff5ee,
    ],
};

/// Light: white paper, dark ink. Every ANSI color stays readable on white
/// (bright white is ink, not white: programs write it as "strong" text).
const PAPER: Palette = Palette {
    background: 0xffffff,
    foreground: 0x25272c,
    selection: 0xcfdcf5,
    cursor: Some(0x25272c),
    status: Some([0x9a6700, 0xc93c2c, 0x2f6fe4]),
    ansi: [
        0x25272c, 0xc62a2a, 0x1a7f37, 0x8f5d00, 0x1f62d0, 0x7a45c8, 0x0f6f74, 0x5f6068, 0x7b7e87, 0xd1242f, 0x1f883d, 0x9a6700, 0x0969da,
        0x8250df, 0x1b7c83, 0x111214,
    ],
};

pub const PRESETS: &[&str] = &["graphite", "ink", "moss", "paper"];

/// The theme a layout without one shows, by appearance.
pub const DEFAULT_DARK: &str = "darkmatter";
pub const DEFAULT_LIGHT: &str = "paper";

fn preset(name: &str) -> Option<&'static Palette> {
    match name {
        "graphite" => Some(&GRAPHITE),
        "ink" => Some(&INK),
        "moss" => Some(&MOSS),
        "paper" => Some(&PAPER),
        _ => None,
    }
}

/// The shipped theme files (defaults/themes), written to `themes/` when missing.
const THEMES: &[(&str, &str)] = &[
    ("atom-one-dark", include_str!("../defaults/themes/atom-one-dark.json")),
    ("win98", include_str!("../defaults/themes/win98.json")),
    ("amber-minimal", include_str!("../defaults/themes/amber-minimal.json")),
    ("candyland", include_str!("../defaults/themes/candyland.json")),
    ("claymorphism", include_str!("../defaults/themes/claymorphism.json")),
    ("darkmatter", include_str!("../defaults/themes/darkmatter.json")),
    ("soft-pop", include_str!("../defaults/themes/soft-pop.json")),
    ("neo-brutalism", include_str!("../defaults/themes/neo-brutalism.json")),
    ("sodium", include_str!("../defaults/themes/sodium.json")),
    ("voltage", include_str!("../defaults/themes/voltage.json")),
    ("phosphor", include_str!("../defaults/themes/phosphor.json")),
];

/// `themes/<name>.json`: a palette, plus `colors` overrides like settings.json's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThemeFile {
    background: String,
    foreground: String,
    selection: String,
    cursor: Option<String>,
    ansi: [String; 16],
    #[serde(default)]
    colors: BTreeMap<String, String>,
    /// The voice wave's five colours; anything else leaves the wave in the accent colour.
    #[serde(default)]
    wave: serde_json::Value,
}

fn theme_path(name: &str) -> std::path::PathBuf {
    crate::mods::app_dir().join("themes").join(format!("{name}.json"))
}

// Only these exact shipped versions may be replaced; personal themes stay intact.
const PREVIOUS_THEMES: &[(&str, &str)] = &[
    ("atom-one-dark", r##"{
  "background": "#21252b",
  "foreground": "#abb2bf",
  "selection": "#323844",
  "cursor": "#abb2bf",
  "ansi": [
    "#21252b", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf",
    "#767676", "#e06c75", "#98c379", "#e5c07b", "#61afef", "#c678dd", "#56b6c2", "#abb2bf"
  ]
}
"##),
    ("win98", r##"{
  "background": "#ffffff",
  "foreground": "#c0c0c0",
  "selection": "#000080",
  "cursor": "#c0c0c0",
  "ansi": [
    "#000000", "#aa0000", "#00aa00", "#aa5500", "#0000aa", "#aa00aa", "#00aaaa", "#aaaaaa",
    "#555555", "#ff5555", "#55ff55", "#ffff55", "#5555ff", "#ff55ff", "#55ffff", "#ffffff"
  ],
  "colors": {
    "foreground": "#000000",
    "surface": "#c0c0c0",
    "popover": "#c0c0c0",
    "raised": "#dfdfdf",
    "hover": "#dfdfdf",
    "border": "#808080",
    "input": "#ffffff",
    "muted": "#404040",
    "dim": "#808080",
    "accent": "#000080",
    "accent_foreground": "#ffffff",
    "ring": "#000000",
    "working": "#808000",
    "blocked": "#ff0000",
    "done": "#0000ff",
    "idle": "#808080",
    "unknown": "#808080"
  }
}
"##),
    ("win98", r##"{
  "background": "#ffffff",
  "foreground": "#c0c0c0",
  "selection": "#000080",
  "cursor": "#c0c0c0",
  "ansi": [
    "#555555", "#aa0000", "#00aa00", "#aa5500", "#0000bb", "#aa00aa", "#00aaaa", "#aaaaaa",
    "#555555", "#ff5555", "#55ff55", "#ffff55", "#5555ff", "#ff55ff", "#55ffff", "#ffffff"
  ],
  "colors": {
    "background": "#000000",
    "foreground": "#000000",
    "surface": "#c0c0c0",
    "popover": "#c0c0c0",
    "raised": "#dfdfdf",
    "hover": "#dfdfdf",
    "border": "#808080",
    "input": "#ffffff",
    "muted": "#404040",
    "dim": "#808080",
    "accent": "#000080",
    "accent_foreground": "#ffffff",
    "ring": "#000000",
    "working": "#808000",
    "blocked": "#ff0000",
    "done": "#0000ff",
    "idle": "#808080",
    "unknown": "#808080"
  }
}
"##),
];

pub fn install_themes() {
    let _ = crate::mods::ensure_app_dir().and_then(|home| std::fs::create_dir_all(home.join("themes")));
    for (name, text) in THEMES {
        install_theme(&theme_path(name), name, text);
    }
}

fn install_theme(path: &std::path::Path, name: &str, text: &str) {
    let mut previous = PREVIOUS_THEMES.iter().filter(|(n, _)| *n == name);
    // A copy from before `wave` was added is still the shipped one.
    let before_wave: String = text.split_inclusive('\n').filter(|line| !line.starts_with("  \"wave\":")).collect();
    // A checkout or an editor may end lines with CRLF: that alone is no difference.
    let lf = |s: &str| s.replace("\r\n", "\n");
    let outdated = |s: String| {
        let s = lf(&s);
        s != lf(text) && (previous.any(|(_, p)| s == lf(p)) || s == lf(&before_wave))
    };
    if !path.exists() || std::fs::read_to_string(path).ok().is_some_and(outdated) {
        let _ = crate::persist::write_atomic(path, text.as_bytes());
    }
}

/// A theme by name: a preset, or `themes/<name>.json`.
fn palette(name: &str) -> Result<(Palette, BTreeMap<String, String>), String> {
    if let Some(p) = preset(name) {
        return Ok((p.clone(), BTreeMap::new()));
    }
    let unknown = || format!("theme {name:?} is not one of {} and there is no themes/{name}.json", PRESETS.join(", "));
    // Only a plain file name goes into a path.
    if name.contains(['/', '\\', ':']) || name.contains("..") {
        return Err(unknown());
    }
    let path = theme_path(name);
    // A shipped theme is always there: its file is installed at start, and until then (or if
    // it was deleted) the copy built into the app stands in.
    let shipped = || THEMES.iter().find(|(n, _)| *n == name).map(|(_, text)| (*text).to_owned());
    // Only a missing file falls back to that copy: one that can't be read (or isn't text) is a problem to report.
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            shipped().ok_or_else(unknown)?
        }
        Err(e) => return Err(format!("themes/{name}.json: cannot read it: {e}")),
    };
    parse_theme_file(name, &text)
}

fn parse_theme_file(name: &str, text: &str) -> Result<(Palette, BTreeMap<String, String>), String> {
    let f: ThemeFile = serde_json::from_str(text).map_err(|e| format!("themes/{name}.json: {e}"))?;
    let c = |k: &str, v: &str| {
        let h = v.trim().trim_start_matches('#');
        (h.len() == 6).then(|| u32::from_str_radix(h, 16).ok()).flatten().ok_or(format!("themes/{name}.json: {k} {v:?} is not #rrggbb"))
    };
    let mut ansi = [0; 16];
    for (i, v) in f.ansi.iter().enumerate() {
        ansi[i] = c(&format!("ansi[{i}]"), v)?;
    }
    for (k, v) in &f.colors {
        if parse_hex(v).is_none() {
            return Err(format!("themes/{name}.json: colors.{k}: {v:?} is not #rrggbb or #rrggbbaa"));
        }
    }
    let cursor = f.cursor.as_deref().map(|v| c("cursor", v)).transpose()?;
    let p = Palette {
        background: c("background", &f.background)?,
        foreground: c("foreground", &f.foreground)?,
        selection: c("selection", &f.selection)?,
        cursor,
        ansi,
        status: None,
    };
    let mut colors = f.colors;
    // A `wave` that is not five colours is left out, not an error.
    if let Ok(wave) = serde_json::from_value::<[String; 5]>(f.wave)
        && wave.iter().all(|v| parse_hex(v).is_some())
    {
        colors.extend(wave.into_iter().enumerate().map(|(i, v)| (format!("wave{}", i + 1), v)));
    }
    Ok((p, colors))
}

#[test]
fn a_theme_s_wave_is_five_colours_or_left_out() {
    let text = THEMES.iter().find(|(n, _)| *n == "soft-pop").unwrap().1;
    let colors = |wave: serde_json::Value| {
        let mut file: serde_json::Value = serde_json::from_str(text).unwrap();
        file["wave"] = wave;
        parse_theme_file("soft-pop", &file.to_string()).unwrap().1
    };
    let five = ["#4f46e5", "#14b8a6", "#f59e0b", "#ec4899", "#22c55e"];
    let themed = parse_theme_file("soft-pop", text).unwrap().1;
    assert_eq!([1, 2, 3, 4, 5].map(|n| themed[&format!("wave{n}")].as_str()), five);
    for bad in [serde_json::Value::Null, "#4f46e5".into(), five[..4].into(), [five.as_slice(), &["#000000"]].concat().into(), ["red"; 5].as_slice().into()] {
        assert!(!colors(bad.clone()).contains_key("wave1"), "{bad}");
    }
}

#[test]
fn an_unedited_theme_from_before_the_wave_gets_it() {
    let path = std::env::temp_dir().join(format!("h0x-ade-theme-wave-{}.json", std::process::id()));
    let current = THEMES.iter().find(|(n, _)| *n == "soft-pop").unwrap().1;
    let before: String = current.split_inclusive('\n').filter(|line| !line.contains("\"wave\"")).collect();
    assert_ne!(before, current);
    for (found, left) in [(before.clone(), current.to_owned()), (before.replace("#000000", "#010101"), before.replace("#000000", "#010101"))] {
        std::fs::write(&path, found).unwrap();
        install_theme(&path, "soft-pop", current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), left);
    }
    std::fs::remove_file(path).unwrap();
}

#[test]
fn shipped_theme_upgrades_preserve_personal_edits() {
    let root = std::env::temp_dir().join(format!("h0x-ade-theme-upgrades-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    for (name, previous) in PREVIOUS_THEMES {
        let path = root.join(format!("{name}.json"));
        let current = THEMES.iter().find(|(n, _)| n == name).unwrap().1;
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        std::fs::write(&path, previous).unwrap();
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), current);
        let edited = previous.replace("#abb2bf", "#abcdef").replace("#c0c0c0", "#abcdef");
        std::fs::write(&path, &edited).unwrap();
        install_theme(&path, name, current);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), edited);
        std::fs::remove_file(&path).unwrap();
    }
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn shipped_theme_files() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("defaults/themes");
    let mut found = std::collections::BTreeSet::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") { continue; }
        let name = path.file_stem().unwrap().to_str().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        parse_theme_file(name, &text).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(THEMES.iter().find(|(n, _)| *n == name).unwrap().1, text);
        found.insert(name.to_owned());
    }
    assert_eq!(found, THEMES.iter().map(|(n, _)| n.to_string()).collect());
}

/// Whether `name` is a theme that can be shown.
pub fn theme_exists(name: &str) -> bool {
    palette(name).is_ok()
}

/// Whether a theme is light (by its background), for picking its half of a pair.
pub fn theme_is_light(name: &str) -> bool {
    palette(name).map(|(p, _)| is_light(p.background)).unwrap_or(false)
}

fn is_light(c: u32) -> bool {
    let ch = |s: u32| ((c >> s) & 255) as f32 / 255.0;
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0) > 0.5
}

/// Every theme that can be shown, presets first, each with its colors
/// (the settings screen draws them as swatches).
pub fn themes() -> Vec<(String, Theme)> {
    let mut files: Vec<String> = std::fs::read_dir(crate::mods::app_dir().join("themes"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
        .filter(|n| !PRESETS.contains(&n.as_str()))
        .collect();
    files.sort();
    PRESETS
        .iter()
        .map(|n| n.to_string())
        .chain(files)
        .filter_map(|n| palette(&n).ok().map(|(p, o)| (n, resolve(&p, &o))))
        .collect()
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    [16, 8, 0].iter().fold(0, |acc, s| {
        let (x, y) = (((a >> s) & 255) as f32, ((b >> s) & 255) as f32);
        acc | (((x * (1.0 - t) + y * t).round() as u32) << s)
    })
}

/// Every color the app and mods use, resolved. Values are `#rrggbb` or `#rrggbbaa`.
pub type Theme = BTreeMap<String, String>;

/// The panel colors around a palette. `chrome` (sidebars, bars) and
/// `canvas` (behind cards) step away from the terminal's background:
/// darker on a dark theme, toward warm grey on a light one.
fn resolve(p: &Palette, overrides: &BTreeMap<String, String>) -> Theme {
    let bg = p.background;
    let light = is_light(bg);
    let fg = if light { 0x1b1b1e } else { 0xeeeeef };
    let [working, blocked, done] = p.status.unwrap_or([p.ansi[3], p.ansi[1], p.ansi[4]]);
    let (popover, raised, hover, selected, border, input, canvas, chrome) = if light {
        let warm = 0xe8e8e2;
        (hex(bg), hex(mix(bg, 0, 0.035)), "#0000000c".into(), "#00000012".into(), "#00000017".into(), "#00000026".into(), mix(bg, warm, 0.2), mix(bg, warm, 0.6))
    } else {
        (
            hex(mix(bg, 0xffffff, 0.06)),
            hex(mix(bg, 0xffffff, 0.09)),
            "#ffffff0e".into(),
            "#ffffff17".into(),
            "#ffffff18".into(),
            "#ffffff24".into(),
            mix(bg, 0, 0.16),
            mix(bg, 0, 0.32),
        )
    };
    let mut t: Theme = [
        ("background", hex(bg)),
        ("terminal_foreground", hex(p.foreground)),
        ("foreground", hex(fg)),
        ("surface", hex(bg)),
        ("canvas", hex(canvas)),
        ("chrome", hex(chrome)),
        ("popover", popover),
        ("raised", raised),
        ("hover", hover),
        ("selected", selected),
        ("border", border),
        ("input", input),
        ("muted", hex(mix(bg, fg, if light { 0.66 } else { 0.6 }))),
        ("dim", hex(mix(bg, fg, if light { 0.46 } else { 0.38 }))),
        ("accent", hex(p.ansi[4])),
        ("accent_foreground", hex(bg)),
        ("solid", hex(fg)),
        ("solid_foreground", hex(if light { 0xffffff } else { mix(bg, 0, 0.28) })),
        ("ring", hex(mix(bg, fg, 0.7))),
        ("selection", hex(p.selection)),
        ("cursor", hex(p.cursor.unwrap_or(p.foreground))),
        ("working", hex(working)),
        ("blocked", hex(blocked)),
        ("done", hex(done)),
        ("idle", hex(mix(bg, fg, 0.38))),
        ("unknown", hex(mix(bg, fg, 0.38))),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    for (i, c) in p.ansi.iter().enumerate() {
        t.insert(format!("ansi{i}"), hex(*c));
    }
    for (k, v) in overrides {
        t.insert(k.clone(), v.clone());
    }
    // Unless a theme gives terminals their own, they take the background.
    let background = t["background"].clone();
    t.entry("terminal_background".to_owned()).or_insert(background);
    t
}

/// settings.json: preferences used where a layout leaves its look unset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    /// How big the whole app is drawn (1 = as designed). The zoom keys change it.
    pub zoom: f32,
    pub sounds: Sounds,
    pub notifications: Notifications,
    pub voice: Voice,
    /// Settings > Keyboard's changes.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: KeyChanges,
    /// The h0x-core to use, when it isn't where HyperOx looks (core_bin.rs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub core: Option<String>,
    /// Fonts for layouts that don't set their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Enable programming ligatures in terminal fonts.
    pub font_ligatures: bool,
    /// The panels' font (their sizes follow zoom).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ui_font: Option<String>,
    /// Allow terminal programs (including remote ones) to copy text locally
    /// (OSC 52). Off unless set: any output could replace the clipboard.
    #[serde(skip_serializing_if = "is_false")]
    pub clipboard_write: bool,
    /// Look for HyperOx and h0x-core updates in the background; "Check now" always works.
    #[serde(skip_serializing_if = "is_true")]
    pub check_updates: bool,
    /// Send usage analytics (Settings > Info). Failure reports are not governed by this.
    #[serde(skip_serializing_if = "is_true", deserialize_with = "bool_or_true")]
    pub share_analytics: bool,
    /// 0x Modes > Token Saver: shrink big tool outputs before an agent reads them. On unless turned off.
    #[serde(skip_serializing_if = "is_true", deserialize_with = "bool_or_true")]
    pub token_saver: bool,
    /// 0x Modes > Smart routing (needs Token Saver): pick the tools and model for a task started with a prompt. Off unless set.
    #[serde(skip_serializing_if = "is_false", deserialize_with = "bool_or_false")]
    pub smart_routing: bool,
    /// Pavii Memory: agents remember past decisions and fixes. Off unless set.
    #[serde(skip_serializing_if = "is_false", deserialize_with = "bool_or_false")]
    pub pavii_memory: bool,
    /// New sessions started by an agent get a pane beside it. On unless turned off.
    #[serde(skip_serializing_if = "is_true", deserialize_with = "bool_or_true")]
    pub sessions_beside: bool,
    /// How the next such pane is placed.
    #[serde(skip_serializing_if = "SessionsLayout::is_main_left", deserialize_with = "layout_or_main_left")]
    pub sessions_layout: SessionsLayout,
    /// Such a pane closes when its session's task is done. On unless turned off.
    #[serde(skip_serializing_if = "is_true", deserialize_with = "bool_or_true")]
    pub sessions_close_when_done: bool,
    /// Open the HyperOx window when the person logs in to the computer. Off unless set.
    #[serde(skip_serializing_if = "is_false", deserialize_with = "bool_or_false")]
    pub start_at_login: bool,
    /// What closing the app does with this computer's terminals.
    #[serde(skip_serializing_if = "OnClose::is_ask", deserialize_with = "on_close_or_ask")]
    pub on_close: OnClose,
    /// The welcome's one-time "How did you find HyperOx?": the choice, or "skip". Set means asked.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "string_or_none")]
    pub found_via: Option<String>,
    /// The terms the person agreed to on the sign-in screen: the version and when (unix seconds). Absent means never.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "consent_or_none")]
    pub consent: Option<Consent>,
    /// A draggable scroll position thumb at a terminal pane's right edge.
    #[serde(skip_serializing_if = "is_true")]
    pub pane_scrollbars: bool,
    /// Minimum terminal text contrast ratio; 1 leaves program colors unchanged.
    pub minimum_contrast: f32,
    /// Scrollback lines kept per terminal pane (new panes). Anything not a whole
    /// number in SCROLLBACK_MIN..=SCROLLBACK_MAX falls back to the default.
    #[serde(skip_serializing_if = "is_default_scrollback", deserialize_with = "scrollback_or_default")]
    pub scrollback_lines: u32,
    /// macOS Option sends Alt shortcuts, or follows the keyboard layout.
    #[serde(skip_serializing_if = "OptionAsAlt::is_auto")]
    pub option_as_alt: OptionAsAlt,
    /// Light or dark: the system's, or one always.
    #[serde(skip_serializing_if = "Appearance::is_system")]
    pub appearance: Appearance,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<crate::layout::ThemeChoice>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub colors: BTreeMap<String, String>,
    /// Mods that did not ship with HyperOx: whether the person let them run,
    /// for the code they had then (ADR-048).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mods: BTreeMap<String, ModChoice>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnClose {
    #[default]
    Ask,
    Close,
    Keep,
}

impl OnClose {
    fn is_ask(&self) -> bool {
        *self == Self::Ask
    }
}

fn on_close_or_ask<'de, D: serde::Deserializer<'de>>(d: D) -> Result<OnClose, D::Error> {
    Ok(match serde_json::Value::deserialize(d)?.as_str() {
        Some("close") => OnClose::Close,
        Some("keep") => OnClose::Keep,
        _ => OnClose::Ask,
    })
}

/// The person's answer for one mod's code (`mods::trust`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModChoice {
    pub hash: String,
    pub allow: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn is_system(&self) -> bool {
        *self == Appearance::System
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionAsAlt {
    #[default]
    Auto,
    Off,
    On,
    Left,
    Right,
}

impl OptionAsAlt {
    fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// Where the panes of sessions an agent starts go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SessionsLayout {
    /// The agent on the left, its sessions below each other on the right.
    #[default]
    MainLeft,
    /// Two by two.
    Grid,
    /// Each next to the others.
    Columns,
}

impl SessionsLayout {
    fn is_main_left(&self) -> bool {
        *self == Self::MainLeft
    }
}

/// A layout's name; anything else is the default, so one bad value can't discard the file.
fn layout_or_main_left<'de, D: serde::Deserializer<'de>>(d: D) -> Result<SessionsLayout, D::Error> {
    Ok(match serde_json::Value::deserialize(d)?.as_str() {
        Some("grid") => SessionsLayout::Grid,
        Some("columns") => SessionsLayout::Columns,
        _ => SessionsLayout::MainLeft,
    })
}

/// Scrollback per terminal pane. The default keeps the long-standing 10,000
/// lines; the range keeps a pane between ~1 MB and ~100 MB (see `Vt::new`).
pub const SCROLLBACK_DEFAULT: u32 = 10_000;
pub const SCROLLBACK_MIN: u32 = 1_000;
pub const SCROLLBACK_MAX: u32 = 100_000;

fn is_default_scrollback(n: &u32) -> bool {
    *n == SCROLLBACK_DEFAULT
}

/// A whole number in range (2000.0 and 2e3 count), else the default (never an error: a typo here must not discard the file).
fn scrollback_or_default<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_f64().filter(|n| n.fract() == 0.0 && (SCROLLBACK_MIN as f64..=SCROLLBACK_MAX as f64).contains(n)).map_or(SCROLLBACK_DEFAULT, |n| n as u32))
}

/// This install's random ID (128 bits, hex): `install-id` in `dir`, the app home. Made on first
/// need and reused; made again only if the file is missing or not 32 hex digits.
#[allow(dead_code)] // sent by the analytics step
pub fn install_id(dir: &std::path::Path) -> String {
    let file = dir.join("install-id");
    if let Ok(text) = std::fs::read_to_string(&file) {
        let id = text.trim();
        if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            let lower = id.to_ascii_lowercase();
            if lower != id {
                let _ = std::fs::write(&file, &lower);
            }
            return lower;
        }
    }
    use std::hash::{BuildHasher, Hasher};
    // RandomState is seeded by the OS (as Model::fresh_id does).
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    let id = format!("{:016x}{:016x}", random(), random());
    if let Err(e) = std::fs::create_dir_all(dir).and_then(|()| std::fs::write(&file, &id)) {
        tracing::warn!("install-id not saved: {e}");
        // Not saved: keep one id for this process (one app home per process) so each call isn't a new install.
        static UNSAVED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        return UNSAVED.get_or_init(|| id).clone();
    }
    id
}

/// A bool; any other type is the default (true), so one bad value can't discard the file.
fn bool_or_true<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_bool().unwrap_or(true))
}

/// A bool; any other type is false, so one bad value can't discard the file.
fn bool_or_false<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(d)?.as_bool().unwrap_or(false))
}

/// A string; any other type is None (not yet asked).
fn string_or_none<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    })
}

/// The version of the Terms and Privacy Policy shown on the sign-in screen; raising it asks everyone again.
pub const TERMS_VERSION: &str = "beta-1";

/// An agreement to the terms: which version, and when (unix seconds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Consent {
    pub version: String,
    pub at: u64,
}

/// A well-formed consent; anything else is None (asked again).
fn consent_or_none<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Consent>, D::Error> {
    Ok(Consent::deserialize(serde_json::Value::deserialize(d)?).ok())
}

impl Person {
    /// Whether the stored agreement is to the current terms.
    pub fn consent_current(&self) -> bool {
        self.consent.as_ref().is_some_and(|c| c.version == TERMS_VERSION)
    }

    /// Records the agreement to the current terms at `now`; false (nothing changed) when it was already given.
    pub fn accept_terms(&mut self, now: u64) -> bool {
        if self.consent_current() {
            return false;
        }
        self.consent = Some(Consent { version: TERMS_VERSION.into(), at: now });
        true
    }
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Default for Person {
    fn default() -> Self {
        Person {
            zoom: 1.0,
            sounds: Sounds::default(),
            notifications: Notifications::default(),
            voice: Voice::default(),
            keys: BTreeMap::new(),
            core: None,
            font: None,
            font_size: None,
            font_ligatures: false,
            ui_font: None,
            clipboard_write: false,
            check_updates: true,
            share_analytics: true,
            token_saver: true,
            smart_routing: false,
            pavii_memory: false,
            sessions_beside: true,
            sessions_layout: SessionsLayout::MainLeft,
            sessions_close_when_done: true,
            start_at_login: false,
            on_close: OnClose::Ask,
            found_via: None,
            consent: None,
            pane_scrollbars: true,
            minimum_contrast: 1.0,
            scrollback_lines: SCROLLBACK_DEFAULT,
            option_as_alt: OptionAsAlt::Auto,
            appearance: Appearance::System,
            theme: None,
            colors: BTreeMap::new(),
            mods: BTreeMap::new(),
        }
    }
}

/// What the app runs with: the shown layout's look over the defaults, at
/// the person's zoom. Everything reads this one value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub font_family: String,
    pub font_size: f32,
    pub font_ligatures: bool,
    pub ui_font_family: String,
    pub ui_font_size: f32,
    /// How big the whole app is drawn (1 = as designed). The zoom keys change it.
    pub zoom: f32,
    /// The theme showing: a preset or a file in themes/.
    pub theme: String,
    /// The layout's theme for each appearance (the same one twice when it names one).
    pub theme_light: String,
    pub theme_dark: String,
    /// Whether the window is dark now (the person's `appearance`, else the system's).
    pub dark: bool,
    /// Any theme color by name (see `theme()` in h0x.d.ts), `#rrggbb` or `#rrggbbaa`.
    pub colors: BTreeMap<String, String>,
    /// A draggable scroll position thumb at a terminal pane's right edge.
    pub pane_scrollbars: bool,
    /// Space between a terminal's edge and its text, in px: [x, y].
    pub terminal_padding: [f32; 2],
    /// 0..1: below 1, what's behind a terminal shows through.
    pub terminal_opacity: f32,
    pub clipboard_write: bool,
    pub check_updates: bool,
    pub share_analytics: bool,
    pub token_saver: bool,
    pub smart_routing: bool,
    pub pavii_memory: bool,
    pub sessions_beside: bool,
    pub sessions_layout: SessionsLayout,
    pub sessions_close_when_done: bool,
    pub start_at_login: bool,
    pub minimum_contrast: f32,
    /// Scrollback lines per new terminal pane.
    pub scrollback_lines: u32,
    pub option_as_alt: OptionAsAlt,
    pub sounds: Sounds,
    pub notifications: Notifications,
    pub voice: Voice,
    pub keys: KeyChanges,
}

/// The person's own shortcuts, laid over keys.json: `{section: {keys: action or "off"}}`.
/// An entry's value is checked where it is used (keys.rs), so a bad one costs only itself.
pub type KeyChanges = BTreeMap<String, BTreeMap<String, serde_json::Value>>;

/// Attention sounds: when an agent needs you, and when one finished while you
/// weren't looking. `done` / `blocked`: an MP3 file instead of the bundled one
/// (absolute, or relative to ~/.config/h0x-ade).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sounds {
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

impl Default for Sounds {
    fn default() -> Self {
        Sounds { enabled: true, done: None, blocked: None }
    }
}

/// `desktop`: a system notification when an agent needs you or finished and
/// HyperOx isn't in front.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notifications {
    pub desktop: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Notifications { desktop: true }
    }
}

/// Voice typing: whether its key is bound, the key, and the chosen speech model's id.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Voice {
    pub enabled: bool,
    pub shortcut: String,
    pub mode: crate::voice::shortcut::Mode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Default for Voice {
    fn default() -> Self {
        Voice { enabled: false, shortcut: crate::voice::DEFAULT_SHORTCUT.into(), mode: Default::default(), model: None }
    }
}

/// Each value that can't be used is its default, never an error: a typo here must not discard the file.
impl<'de> Deserialize<'de> for Voice {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        let default = Voice::default();
        Ok(Voice {
            enabled: v["enabled"].as_bool().unwrap_or(default.enabled),
            shortcut: v["shortcut"].as_str().filter(|s| crate::voice::shortcut(s).is_ok()).map_or(default.shortcut, str::to_owned),
            mode: match v["mode"].as_str() {
                Some("hold") => crate::voice::shortcut::Mode::Hold,
                Some("auto") => crate::voice::shortcut::Mode::Auto,
                _ => default.mode,
            },
            model: v["model"].as_str().filter(|id| crate::voice::model(id).is_some()).map(str::to_owned),
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            font_family: DEFAULT_FONT.into(),
            font_size: 14.0,
            font_ligatures: false,
            ui_font_family: "Geist".into(),
            ui_font_size: 13.0,
            zoom: 1.0,
            theme: DEFAULT_DARK.into(),
            theme_light: DEFAULT_LIGHT.into(),
            theme_dark: DEFAULT_DARK.into(),
            dark: true,
            colors: BTreeMap::new(),
            pane_scrollbars: true,
            terminal_padding: [10.0, 6.0],
            terminal_opacity: 1.0,
            clipboard_write: false,
            check_updates: true,
            share_analytics: true,
            token_saver: true,
            smart_routing: false,
            pavii_memory: false,
            sessions_beside: true,
            sessions_layout: SessionsLayout::MainLeft,
            sessions_close_when_done: true,
            start_at_login: false,
            minimum_contrast: 1.0,
            scrollback_lines: SCROLLBACK_DEFAULT,
            option_as_alt: OptionAsAlt::Auto,
            sounds: Sounds::default(),
            notifications: Notifications::default(),
            voice: Voice::default(),
            keys: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn compose(person: &Person, look: &crate::layout::Look, system_dark: bool) -> Settings {
        let d = Settings::default();
        let mut colors = person.colors.clone();
        colors.extend(look.colors.clone().unwrap_or_default());
        let dark = match person.appearance {
            Appearance::System => system_dark,
            Appearance::Light => false,
            Appearance::Dark => true,
        };
        let (theme_light, theme_dark) = match look.theme.as_ref().or(person.theme.as_ref()) {
            Some(c) => (c.pick(false).to_owned(), c.pick(true).to_owned()),
            None => (DEFAULT_LIGHT.to_owned(), DEFAULT_DARK.to_owned()),
        };
        Settings {
            // The layout's own, else the person's, else HyperOx's.
            font_family: look.font.clone().or(person.font.clone()).unwrap_or(d.font_family),
            font_size: look.font_size.or(person.font_size).unwrap_or(d.font_size),
            font_ligatures: person.font_ligatures,
            ui_font_family: look.ui_font.clone().or(person.ui_font.clone()).unwrap_or(d.ui_font_family),
            ui_font_size: d.ui_font_size,
            zoom: person.zoom,
            theme: if dark { theme_dark.clone() } else { theme_light.clone() },
            theme_light,
            theme_dark,
            dark,
            colors,
            pane_scrollbars: person.pane_scrollbars,
            terminal_padding: look.terminal_padding.unwrap_or(d.terminal_padding),
            terminal_opacity: look.terminal_opacity.unwrap_or(1.0).clamp(0.0, 1.0),
            sounds: person.sounds.clone(),
            notifications: person.notifications.clone(),
            voice: person.voice.clone(),
            keys: person.keys.clone(),
            clipboard_write: person.clipboard_write,
            check_updates: person.check_updates,
            share_analytics: person.share_analytics,
            token_saver: person.token_saver,
            smart_routing: person.smart_routing,
            pavii_memory: person.pavii_memory,
            sessions_beside: person.sessions_beside,
            sessions_layout: person.sessions_layout,
            sessions_close_when_done: person.sessions_close_when_done,
            start_at_login: person.start_at_login,
            minimum_contrast: person.minimum_contrast,
            scrollback_lines: person.scrollback_lines,
            option_as_alt: person.option_as_alt,
        }
    }
}

pub fn parse_hex(s: &str) -> Option<Hsla> {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(h, 16).ok()?;
    let (rgb, a) = match h.len() {
        6 => (v, 255),
        8 => (v >> 8, v & 255),
        _ => return None,
    };
    Some(
        Rgba {
            r: ((rgb >> 16) & 255) as f32 / 255.0,
            g: ((rgb >> 8) & 255) as f32 / 255.0,
            b: (rgb & 255) as f32 / 255.0,
            a: a as f32 / 255.0,
        }
        .into(),
    )
}

pub fn rgb(s: &str) -> Rgb {
    let h = s.trim().trim_start_matches('#');
    let v = u32::from_str_radix(&h[..h.len().min(6)], 16).unwrap_or(0xff00ff);
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

impl Settings {
    /// Problems an agent should hear about before the file is applied.
    pub fn problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for name in [&self.theme_light, &self.theme_dark] {
            if let Err(e) = palette(name) {
                out.push(e);
            }
        }
        out.dedup();
        for (k, v) in &self.colors {
            if parse_hex(v).is_none() {
                out.push(format!("colors.{k}: {v:?} is not #rrggbb or #rrggbbaa"));
            }
        }
        if !(1.0..=21.0).contains(&self.minimum_contrast) {
            out.push(format!("minimum_contrast {} is outside 1..21", self.minimum_contrast));
        }
        if !(6.0..=72.0).contains(&self.font_size) {
            out.push(format!("font_size {} is outside 6..72", self.font_size));
        }
        out
    }
}

pub fn path() -> std::path::PathBuf {
    crate::mods::app_dir().join("settings.json")
}

thread_local! {
    static CURRENT: RefCell<(Rc<Settings>, Rc<Theme>)> =
        RefCell::new((Rc::new(Settings::default()), Rc::new(resolve(&GRAPHITE, &BTreeMap::new()))));
}

const ZOOM_MIN: f32 = 0.5;
const ZOOM_MAX: f32 = 3.0;

pub fn get() -> Rc<Settings> {
    CURRENT.with(|c| c.borrow().0.clone())
}

/// The resolved theme: every color by name.
pub fn theme() -> Rc<Theme> {
    CURRENT.with(|c| c.borrow().1.clone())
}

/// A theme color as GPUI paint (magenta if missing, so mistakes show).
pub fn color(name: &str) -> Hsla {
    theme().get(name).and_then(|v| parse_hex(v)).unwrap_or(gpui::hsla(0.83, 1.0, 0.5, 1.0))
}

/// A theme color name, or a literal `#rrggbb[aa]`.
pub fn color_or_literal(v: &str) -> Hsla {
    parse_hex(v).unwrap_or_else(|| color(v))
}

/// Reads settings.json (writing the defaults if it's missing), or says why it can't be used.
pub fn load_person() -> Result<Person, String> {
    let p = path();
    if matches!(p.try_exists(), Ok(false)) {
        let _ = crate::persist::write_atomic(&p, serde_json::to_string_pretty(&Person::default()).unwrap() + "\n");
    }
    parse_person(&std::fs::read_to_string(&p).map_err(|e| e.to_string())?)
}

/// settings.json's text as the person's settings; a leading UTF-8 BOM (some editors add one) is ignored.
/// A wrong value costs only its own setting (the default); text that is not a JSON object is an error.
fn parse_person(text: &str) -> Result<Person, String> {
    let text = text.trim_start_matches('\u{feff}');
    // Asked first: a `Person` would also read from an array.
    let mut all = match serde_json::from_str(text).map_err(|e| e.to_string())? {
        serde_json::Value::Object(all) => all,
        _ => return Err("not a JSON object".into()),
    };
    serde_json::from_str(text).map_err(|e| e.to_string()).and_then(checked).or_else(|e| {
        // A key written twice stays an error: which of the two was meant is unknown.
        if e.starts_with("duplicate field") || writes_a_key_twice(text) {
            return Err(e);
        }
        all.retain(|key, value| usable(key, value));
        serde_json::from_value(all.into()).map_err(|e| e.to_string()).and_then(checked)
    })
}

/// Whether the JSON object `text` writes one of its own keys twice.
fn writes_a_key_twice(text: &str) -> bool {
    struct Keys;
    impl<'de> serde::de::Visitor<'de> for Keys {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
            let (mut seen, mut twice) = (std::collections::BTreeSet::new(), false);
            while let Some((key, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                twice |= !seen.insert(key);
            }
            Ok(twice)
        }
    }
    serde::Deserializer::deserialize_map(&mut serde_json::Deserializer::from_str(text), Keys).unwrap_or(false)
}

/// The keys of settings.json whose values can't be used: their settings are at their defaults.
pub fn wrong_values() -> Vec<String> {
    let text = std::fs::read_to_string(path()).unwrap_or_default();
    match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(serde_json::Value::Object(all)) => all.into_iter().filter(|(key, value)| !usable(key, value)).map(|(key, _)| key).collect(),
        _ => Vec::new(),
    }
}

/// Whether one top-level key of settings.json can be used.
fn usable(key: &str, value: &serde_json::Value) -> bool {
    let alone = serde_json::Value::Object([(key.to_owned(), value.clone())].into_iter().collect());
    serde_json::from_value(alone).map_err(|e| e.to_string()).and_then(checked).is_ok()
}

fn checked(person: Person) -> Result<Person, String> {
    if !(ZOOM_MIN..=ZOOM_MAX).contains(&person.zoom) {
        return Err(format!("zoom {} is outside {ZOOM_MIN}..{ZOOM_MAX}", person.zoom));
    }
    Ok(person)
}

/// Makes settings.json say what `person` says, as [`write_changes`] does.
pub fn write_person(person: &Person) -> std::io::Result<()> {
    let from = std::fs::read_to_string(path()).ok().and_then(|text| parse_person(&text).ok()).unwrap_or_default();
    write_changes(&from, person)
}

/// Writes what differs between `from` and `to` into settings.json and leaves the rest of the file: changes made to
/// it meanwhile, values that can't be used, and keys of a newer version. A file that can't be used is not written over.
pub fn write_changes(from: &Person, to: &Person) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(path()) {
        Ok(text) if text.trim_start_matches('\u{feff}').trim().is_empty() => serde_json::to_string_pretty(to)?,
        Ok(text) => {
            parse_person(&text).map_err(|e| std::io::Error::other(format!("settings.json has a mistake: {e}")))?;
            let mut all = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
            carry(&mut all, &keys_of(from), &keys_of(to));
            serde_json::to_string_pretty(&all)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::to_string_pretty(to)?,
        Err(e) => return Err(std::io::Error::new(e.kind(), format!("settings.json can't be read: {e}"))),
    };
    crate::persist::write_atomic(&path(), text + "\n")
}

/// `theirs` with what differs between `from` and `to`.
pub fn with_changes(theirs: &Person, from: &Person, to: &Person) -> Person {
    let mut all = keys_of(theirs);
    carry(&mut all, &keys_of(from), &keys_of(to));
    serde_json::from_value(all.into()).unwrap_or_else(|_| theirs.clone())
}

type Keys = serde_json::Map<String, serde_json::Value>;

/// Through the text, so numbers keep the digits they have in the file.
fn keys_of(person: &Person) -> Keys {
    serde_json::to_string(person).and_then(|text| serde_json::from_str(&text)).unwrap_or_default()
}

fn carry(all: &mut Keys, from: &Keys, to: &Keys) {
    use serde_json::Value::Object;
    for key in from.keys().chain(to.keys()) {
        let (old, new) = (from.get(key), to.get(key));
        if old == new {
            continue;
        }
        match (new, all.get_mut(key), old) {
            (None, ..) => {
                all.remove(key);
            }
            (Some(Object(new)), Some(Object(here)), Some(Object(old))) => carry(here, old, new),
            (Some(new), ..) => {
                all.insert(key.clone(), new.clone());
            }
        }
    }
}

/// Installs new settings; returns whether anything changed.
pub fn set(s: Settings) -> bool {
    crate::update::set_auto(s.check_updates);
    #[cfg(target_os = "macos")]
    gpui_macos::set_option_as_alt(match s.option_as_alt {
        OptionAsAlt::Auto => None,
        OptionAsAlt::Off => Some(gpui_macos::OptionAsAlt::None),
        OptionAsAlt::On => Some(gpui_macos::OptionAsAlt::Both),
        OptionAsAlt::Left => Some(gpui_macos::OptionAsAlt::Left),
        OptionAsAlt::Right => Some(gpui_macos::OptionAsAlt::Right),
    });
    CURRENT.with(|c| {
        // Read the theme even when the settings are the same: its file may
        // have new colors under the same name.
        let (p, mut colors) = palette(&s.theme).unwrap_or_else(|_| (GRAPHITE.clone(), BTreeMap::new()));
        colors.extend(s.colors.clone());
        let theme = resolve(&p, &colors);
        if *c.borrow().0 == s && *c.borrow().1 == theme {
            return false;
        }
        gpui_shell::set_pixel_scale(s.zoom);
        *c.borrow_mut() = (Rc::new(s), Rc::new(theme));
        true
    })
}

/// The zoom a first start picks: the system's text size (GNOME's large text,
/// Windows' "make text bigger"), a little more on a big screen at 100%
/// (logical px: a scaled screen already draws bigger), in tenths.
pub fn first_zoom(display_width: Option<f32>) -> f32 {
    let text = system_text_scale().clamp(1.0, 2.0);
    let screen = if display_width.is_some_and(|w| w >= 2400.0) { 1.15 } else { 1.0 };
    ((text * screen * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX)
}

fn system_text_scale() -> f32 {
    let run = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = crate::spawn::command(cmd).args(args).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    if cfg!(windows) {
        // Percent, 100..225, as REG_DWORD hex.
        return run("reg", &["query", r"HKCU\Software\Microsoft\Accessibility", "/v", "TextScaleFactor"])
            .and_then(|o| o.split_whitespace().last().and_then(|h| u32::from_str_radix(h.trim_start_matches("0x"), 16).ok()))
            .map_or(1.0, |p| p as f32 / 100.0);
    }
    if cfg!(target_os = "linux") {
        return run("gsettings", &["get", "org.gnome.desktop.interface", "text-scaling-factor"]).and_then(|o| o.trim().parse().ok()).unwrap_or(1.0);
    }
    1.0
}

/// The next zoom level in `steps` tenths (0 resets).
pub fn next_zoom(steps: i32) -> f32 {
    if steps == 0 {
        return 1.0;
    }
    ((zoom() * 10.0).round() + steps as f32).clamp(ZOOM_MIN * 10.0, ZOOM_MAX * 10.0) / 10.0
}

pub fn zoom() -> f32 {
    get().zoom
}

/// A designed size in px, at the current zoom.
pub fn z(v: f32) -> Pixels {
    px(v * zoom())
}

pub fn font_size() -> f32 {
    get().font_size * zoom()
}

pub fn ui_font_size() -> f32 {
    get().ui_font_size * zoom()
}

/// Font families on this machine (the bundled ones and the home's included).
static FONTS: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);

pub fn note_fonts(names: Vec<String>) {
    *FONTS.lock().unwrap() = Some(names.into_iter().map(|n| n.to_lowercase()).collect());
}

/// Where fonts load from: `home/fonts` and the `fonts/` of each mod that may
/// run (HyperOx's own, or allowed by the person for its current code). A mod
/// not allowed yet, or denied, loads none: font files are parsed natively.
fn font_dirs(home: &Path, mods: &[crate::mods::Found], choices: &BTreeMap<String, ModChoice>) -> Vec<PathBuf> {
    let mut dirs = vec![home.join("fonts")];
    dirs.extend(mods.iter().filter(|m| crate::mods::trust(m, choices) == crate::mods::Trust::Allowed).map(|m| m.dir.join("fonts")));
    dirs
}

/// Font files the home brings: `fonts/` and each allowed mod's `fonts/` (a
/// layout's look travels with its mod, as HyperOx 98's does). Loads the ones
/// not loaded yet; true when any was.
pub fn load_home_fonts(cx: &mut gpui::App) -> bool {
    static LOADED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    let home = crate::mods::app_dir();
    let person = load_person().unwrap_or_default();
    let dirs = font_dirs(&home, &crate::mods::scan(), &person.mods);
    let mut new = Vec::new();
    let mut loaded = LOADED.lock().unwrap();
    for dir in dirs {
        for path in std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()) {
            let font = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "ttf" | "otf" | "ttc"));
            if font && !loaded.contains(&path) && let Ok(bytes) = std::fs::read(&path) {
                new.push(std::borrow::Cow::Owned(bytes));
                loaded.push(path);
            }
        }
    }
    if new.is_empty() {
        return false;
    }
    if let Err(e) = cx.text_system().add_fonts(new) {
        tracing::warn!("fonts in {} not loaded: {e:#}", home.display());
    }
    FONTS_ADDED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    note_fonts(cx.text_system().all_font_names());
    true
}

static FONTS_ADDED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many times fonts were added while running: text shaped before may now
/// fall back to other glyphs.
pub fn fonts_added() -> u64 {
    FONTS_ADDED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The terminal font, or the bundled default when this machine lacks it:
/// the platform's own fallback is proportional and breaks the grid.
pub fn terminal_font() -> String {
    let family = get().font_family.clone();
    match FONTS.lock().unwrap().as_ref() {
        Some(have) if !have.contains(&family.to_lowercase()) => DEFAULT_FONT.into(),
        _ => family,
    }
}

/// Fonts HyperOx ships, so the defaults look the same everywhere.
pub const BUNDLED_FONTS: &[&[u8]] = &[
    include_bytes!("../assets/fonts/GeistMono-Variable.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Italic-Variable.ttf"),
    include_bytes!("../assets/fonts/Geist.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf"),
    include_bytes!("../assets/fonts/JetBrainsMono-Italic-Variable.ttf"),
    SYMBOLS_FONT_FILE,
];

/// The symbols font itself: terminals read icons' glyphs from it directly.
pub const SYMBOLS_FONT_FILE: &[u8] = include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf");

/// Nerd Font icons for terminals, under any font (MIT, nerd-fonts).
pub const SYMBOLS_FONT: &str = "Symbols Nerd Font";

/// Terminals' font unless a layout or settings.json picks another.
pub const DEFAULT_FONT: &str = "JetBrains Mono";

#[cfg(test)]
mod tests {
    #[test]
    fn desktop_notifications_default_on_and_an_old_file_without_the_key_loads() {
        use super::*;
        assert!(Settings::default().notifications.desktop);
        let person: Person = serde_json::from_str(r#"{"sounds":{"enabled":false},"zoom":1.5}"#).unwrap();
        assert!(person.notifications.desktop);
        assert!(Settings::compose(&person, &crate::layout::Look::default(), true).notifications.desktop);
        let off: Person = serde_json::from_str(r#"{"notifications":{"desktop":false}}"#).unwrap();
        assert!(!Settings::compose(&off, &crate::layout::Look::default(), true).notifications.desktop);
        let empty: Person = serde_json::from_str(r#"{"notifications":{}}"#).unwrap();
        assert!(empty.notifications.desktop);
        assert!(serde_json::from_str::<Person>(r#"{"notifications":{"desktop":"yes"}}"#).is_err());
        let saved = serde_json::to_string(&off).unwrap();
        assert!(!serde_json::from_str::<Person>(&saved).unwrap().notifications.desktop);
    }

    #[test]
    fn an_unknown_or_damaged_closing_choice_means_ask_and_harms_no_other_setting() {
        use super::*;
        for (saved, want) in [
            (r#""close""#, OnClose::Close), (r#""keep""#, OnClose::Keep), (r#""ask""#, OnClose::Ask),
            (r#""Close""#, OnClose::Ask), (r#""""#, OnClose::Ask), (r#""sometimes""#, OnClose::Ask),
            ("null", OnClose::Ask), ("true", OnClose::Ask), ("7", OnClose::Ask), (r#"["close"]"#, OnClose::Ask), (r#"{"close":true}"#, OnClose::Ask),
        ] {
            let person: Person = serde_json::from_str(&format!(r#"{{"zoom":1.5,"on_close":{saved},"start_at_login":true}}"#)).unwrap_or_else(|e| panic!("{saved}: {e}"));
            assert_eq!(person.on_close, want, "{saved}");
            assert!(person.start_at_login && person.zoom == 1.5, "{saved}");
            // Asking is the default and is not written.
            let written = serde_json::to_value(&person).unwrap();
            assert_eq!(written.get("on_close").and_then(|v| v.as_str()), match want { OnClose::Ask => None, OnClose::Close => Some("close"), OnClose::Keep => Some("keep") }, "{saved}");
        }
        assert_eq!(serde_json::from_str::<Person>("{}").unwrap().on_close, OnClose::Ask);
    }

    #[test]
    fn odd_notifications_values_load_or_fail_exactly_like_the_sounds_setting() {
        use super::*;
        // The same odd value under `notifications` (flag `desktop`) and under `sounds` (flag `enabled`).
        for (odd, sounds) in [
            ("null", "null"),
            ("[]", "[]"),
            ("[false]", "[false]"),
            ("true", "true"),
            ("\"off\"", "\"off\""),
            ("{}", "{}"),
            (r#"{"desktop":null}"#, r#"{"enabled":null}"#),
            (r#"{"desktop":0}"#, r#"{"enabled":0}"#),
            (r#"{"desktop":"false"}"#, r#"{"enabled":"false"}"#),
            (r#"{"Desktop":false}"#, r#"{"Enabled":false}"#),
            (r#"{"desktop":false,"desktop":true}"#, r#"{"enabled":false,"enabled":true}"#),
            (r#"{"desktop":false,"later":{"a":[1]}}"#, r#"{"enabled":false,"later":{"a":[1]}}"#),
        ] {
            let notice = parse_person(&format!(r#"{{"zoom":1.5,"notifications":{odd}}}"#));
            let sound = parse_person(&format!(r#"{{"zoom":1.5,"sounds":{sounds}}}"#));
            assert_eq!(notice.is_ok(), sound.is_ok(), "{odd}: {notice:?} / {sounds}: {sound:?}");
            if let (Ok(n), Ok(s)) = (&notice, &sound) {
                assert_eq!(n.notifications.desktop, s.sounds.enabled, "{odd}");
                assert_eq!(n.zoom, 1.5, "{odd}");
            }
        }
        // Not a struct, or a flag that is not a bool: that setting alone is its default.
        for odd in ["null", "true", "\"off\"", r#"{"desktop":null}"#, r#"{"desktop":0}"#, r#"{"desktop":"false"}"#] {
            assert!(parse_person(&format!(r#"{{"notifications":{odd}}}"#)).unwrap().notifications.desktop, "{odd}");
        }
        // Unknown keys (and a key in another case) are ignored; the flag keeps its default or its value.
        assert!(parse_person(r#"{"notifications":{"Desktop":false}}"#).unwrap().notifications.desktop);
        assert!(!parse_person(r#"{"notifications":{"desktop":false,"later":{"a":[1]}}}"#).unwrap().notifications.desktop);
        // A byte order mark in front still reads the flag.
        assert!(!parse_person("\u{feff}{\"notifications\":{\"desktop\":false}}").unwrap().notifications.desktop);
        // Written out, the default names the flag, so a person can find and change it by hand.
        let written = serde_json::to_string_pretty(&Person::default()).unwrap();
        assert!(written.contains("\"notifications\"") && written.contains("\"desktop\": true"), "{written}");
    }

    #[test]
    fn terminal_ligatures_default_off_and_can_be_enabled() {
        use super::*;
        let person: Person = serde_json::from_str("{}").unwrap();
        assert!(!Settings::compose(&person, &crate::layout::Look::default(), true).font_ligatures);
        assert!(!Settings::default().font_ligatures);
        let person: Person = serde_json::from_str(r#"{"font_ligatures":true}"#).unwrap();
        let saved = serde_json::to_string(&person).unwrap();
        let restored: Person = serde_json::from_str(&saved).unwrap();
        assert!(Settings::compose(&restored, &crate::layout::Look::default(), true).font_ligatures);
        assert!(serde_json::from_str::<Person>(r#"{"font_ligatures":"yes"}"#).is_err());
    }

    #[test]
    fn an_old_settings_file_with_telemetry_still_loads_and_keeps_its_other_keys() {
        for telemetry in ["true", "false", "\"garbage\"", "null", "{}"] {
            let text = format!(r#"{{"telemetry": {telemetry}, "font_ligatures": true, "zoom": 1.25, "clipboard_write": false}}"#);
            let person: Person = serde_json::from_str(&text).unwrap_or_else(|e| panic!("telemetry {telemetry}: {e}"));
            assert!(person.font_ligatures, "telemetry {telemetry}");
            assert_eq!(person.zoom, 1.25, "telemetry {telemetry}");
            assert!(!person.clipboard_write, "telemetry {telemetry}");
            // Saving it again drops the retired key.
            assert!(serde_json::to_value(&person).unwrap().get("telemetry").is_none(), "telemetry {telemetry}");
        }
    }

    use super::*;

    #[test]
    fn layout_look_wins_and_settings_fill_what_it_leaves_unset() {
        let person = Person {
            font: Some("person".into()), font_size: Some(19.0), ui_font: Some("person-ui".into()),
            theme: Some(crate::layout::ThemeChoice::One("paper".into())),
            colors: [("accent".into(), "#123456".into())].into(),
            ..Person::default()
        };
        let look = crate::layout::Look {
            font: Some("layout".into()), font_size: Some(14.0), ui_font: Some("layout-ui".into()),
            theme: Some(crate::layout::ThemeChoice::One("ink".into())),
            colors: Some([("accent".into(), "#abcdef".into()), ("text".into(), "#ffffff".into())].into()),
            ..Default::default()
        };
        let inherited = Settings::compose(&person, &crate::layout::Look::default(), true);
        assert_eq!((inherited.font_family.as_str(), inherited.font_size, inherited.ui_font_family.as_str(), inherited.theme.as_str()), ("person", 19.0, "person-ui", "paper"));
        assert_eq!(inherited.colors["accent"], "#123456");
        let own = Settings::compose(&person, &look, true);
        assert_eq!((own.font_family.as_str(), own.font_size, own.ui_font_family.as_str(), own.theme.as_str()), ("layout", 14.0, "layout-ui", "ink"));
        assert_eq!(own.colors["accent"], "#abcdef");
        assert_eq!(own.colors["text"], "#ffffff");
    }

    #[test]
    fn option_as_alt_defaults_to_auto_and_round_trips() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(default.option_as_alt, OptionAsAlt::Auto);
        for (value, expected) in [("auto", OptionAsAlt::Auto), ("off", OptionAsAlt::Off), ("on", OptionAsAlt::On), ("left", OptionAsAlt::Left), ("right", OptionAsAlt::Right)] {
            let person: Person = serde_json::from_value(serde_json::json!({"option_as_alt": value})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.option_as_alt, expected);
            assert_eq!(serde_json::to_value(settings).unwrap()["option_as_alt"], value);
        }
        assert!(serde_json::from_value::<Person>(serde_json::json!({"option_as_alt": "invalid"})).is_err());
    }

    #[test]
    fn minimum_contrast_defaults_off_and_validates_the_ratio() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(default.minimum_contrast, 1.0);
        assert_eq!(Settings::default().minimum_contrast, 1.0);
        for ratio in [1.0, 1.6, 21.0, 0.0, 21.1] {
            let person: Person = serde_json::from_value(serde_json::json!({"minimum_contrast": ratio})).unwrap();
            let settings = Settings::compose(&person, &crate::layout::Look::default(), true);
            assert_eq!(settings.minimum_contrast, ratio);
            assert_eq!(serde_json::to_value(person).unwrap()["minimum_contrast"], serde_json::json!(ratio));
            assert_eq!(settings.problems().is_empty(), (1.0..=21.0).contains(&ratio));
        }
    }

    #[test]
    fn scrollback_lines_defaults_to_ten_thousand_and_bad_values_fall_back() {
        assert_eq!(SCROLLBACK_DEFAULT, 10_000);
        assert_eq!(Settings::default().scrollback_lines, 10_000);
        let lines = |text: &str| serde_json::from_str::<Person>(text).unwrap().scrollback_lines;
        assert_eq!(lines("{}"), 10_000);
        assert_eq!(lines(r#"{"scrollback_lines": 1000}"#), 1_000);
        assert_eq!(lines(r#"{"scrollback_lines": 100000}"#), 100_000);
        assert_eq!(lines(r#"{"scrollback_lines": 50000}"#), 50_000);
        // A whole number written with a fraction part or an exponent is still that number.
        for whole in ["2000.0", "2e3", "2.0E3", "1000.0", "100000.0", "1e5"] {
            let want = whole.parse::<f64>().unwrap() as u32;
            assert_eq!(lines(&format!(r#"{{"scrollback_lines": {whole}}}"#)), want, "{whole}");
        }
        for bad in ["2000.5", "999.0", "100001.0", "1e6", "1e-3"] {
            assert_eq!(lines(&format!(r#"{{"scrollback_lines": {bad}}}"#)), 10_000, "{bad}");
        }
        for bad in ["999", "100001", "0", "-5", "5000.5", "\"5000\"", "null", "true", "[]", "99999999999"] {
            assert_eq!(lines(&format!(r#"{{"scrollback_lines": {bad}}}"#)), 10_000, "{bad}");
        }
        let person: Person = serde_json::from_str(r#"{"scrollback_lines": 2000}"#).unwrap();
        assert_eq!(Settings::compose(&person, &crate::layout::Look::default(), true).scrollback_lines, 2_000);
        assert_eq!(serde_json::to_value(&person).unwrap()["scrollback_lines"], serde_json::json!(2000));
        assert!(serde_json::to_value(Person::default()).unwrap().get("scrollback_lines").is_none());
    }

    #[test]
    fn a_settings_file_with_a_byte_order_mark_loads() {
        let person = parse_person("\u{feff}{\"scrollback_lines\": 2000, \"font_ligatures\": true}").unwrap();
        assert_eq!((person.scrollback_lines, person.font_ligatures), (2_000, true));
        assert_eq!(parse_person("\u{feff}{}").unwrap(), Person::default());
        assert!(parse_person("\u{feff}").is_err(), "an empty file is still reported");
        assert_eq!(parse_person("{\"zoom\": 9}").unwrap().zoom, 1.0);
    }

    #[test]
    fn a_hand_edited_scrollback_value_with_whitespace_and_crlf_still_applies() {
        let lines = |text: &str| serde_json::from_str::<Person>(text).unwrap_or_else(|e| panic!("{text:?}: {e}")).scrollback_lines;
        assert_eq!(lines("{\r\n  \"scrollback_lines\" :\t 7500 \r\n}\r\n"), 7_500);
        assert_eq!(lines("\n\n{\"scrollback_lines\":1000}\n\n"), 1_000);
        // Whitespace inside a quoted number is still a string, not a whole number.
        for padded in ["\" 7500\"", "\"7500 \"", "\"\"", "\"1e3\""] {
            assert_eq!(lines(&format!("{{\"scrollback_lines\": {padded}}}")), SCROLLBACK_DEFAULT, "{padded}");
        }
    }

    #[test]
    fn a_bad_scrollback_value_keeps_the_rest_of_the_settings_and_a_good_one_survives_other_out_of_range_values() {
        let bad = serde_json::from_str::<Person>(
            r#"{"scrollback_lines": 999, "font_ligatures": true, "clipboard_write": true, "minimum_contrast": 4.5, "zoom": 1.5, "font": "Mono"}"#,
        )
        .unwrap();
        assert_eq!(bad.scrollback_lines, SCROLLBACK_DEFAULT);
        assert!(bad.font_ligatures && bad.clipboard_write);
        assert_eq!((bad.minimum_contrast, bad.zoom, bad.font.as_deref()), (4.5, 1.5, Some("Mono")));
        let s = Settings::compose(&bad, &crate::layout::Look::default(), true);
        assert_eq!((s.scrollback_lines, s.font_family.as_str()), (SCROLLBACK_DEFAULT, "Mono"));
        assert!(s.problems().is_empty(), "a fallen-back scrollback value is not a problem: {:?}", s.problems());

        // Other values out of range are reported, and the good scrollback value stays.
        let good = serde_json::from_str::<Person>(r#"{"scrollback_lines": 2000, "minimum_contrast": 50, "font_size": 100}"#).unwrap();
        let s = Settings::compose(&good, &crate::layout::Look::default(), true);
        assert_eq!(s.scrollback_lines, 2_000);
        let problems = s.problems();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems.iter().all(|p| !p.contains("scrollback")), "{problems:?}");

        // A wrongly typed other key still rejects the whole file (the app keeps what it had).
        assert!(serde_json::from_str::<Person>(r#"{"scrollback_lines": 2000, "check_updates": "yes"}"#).is_err());
    }

    #[test]
    fn scrollback_lines_written_by_the_stepper_round_trip_through_the_settings_file() {
        // The stepper's stops, plus a value set by hand between two of them.
        for n in [1_000, 2_000, 5_000, 7_500, 10_000, 20_000, 50_000, 100_000] {
            let person = Person { scrollback_lines: n, font_ligatures: true, ..Person::default() };
            let file = serde_json::to_string_pretty(&person).unwrap() + "\n";
            let back: Person = serde_json::from_str(&file).unwrap_or_else(|e| panic!("{n}: {e}\n{file}"));
            assert_eq!(back.scrollback_lines, n, "{file}");
            assert!(back.font_ligatures, "{file}");
            assert_eq!(file.contains("scrollback_lines"), n != SCROLLBACK_DEFAULT, "only a non-default value is written: {file}");
            assert_eq!(Settings::compose(&back, &crate::layout::Look::default(), false).scrollback_lines, n);
        }
    }

    #[test]
    fn an_empty_settings_file_is_an_error_and_an_empty_object_means_the_default() {
        // load_person reports these (settings.error) and the app keeps the settings it had.
        for empty in ["", "\n", "  \r\n"] {
            assert!(serde_json::from_str::<Person>(empty).is_err(), "{empty:?}");
        }
        let person: Person = serde_json::from_str("{}").unwrap();
        assert_eq!(person.scrollback_lines, SCROLLBACK_DEFAULT);
        assert!(!serde_json::to_string_pretty(&person).unwrap().contains("scrollback_lines"));
    }

    #[test]
    fn each_wrong_value_costs_only_its_own_setting_alone_and_all_together() {
        use serde_json::json;
        let good = json!({"share_analytics": false, "token_saver": false, "ui_font": "Inter", "scrollback_lines": 2000});
        let want = Person { share_analytics: false, token_saver: false, ui_font: Some("Inter".into()), scrollback_lines: 2_000, ..Person::default() };
        // Also what must never read as more than the default: a consent, a mod allowed to run, the clipboard, the login start.
        let wrong = [
            ("zoom", json!("big")),
            ("zoom", json!(0.49)),
            ("zoom", json!(null)),
            ("sounds", json!("off")),
            ("notifications", json!({"desktop": "no"})),
            ("core", json!(["C:\\Tools\\h0x-core.exe"])),
            ("font", json!(5)),
            ("font_size", json!("14")),
            ("font_ligatures", json!("yes")),
            ("clipboard_write", json!("true")),
            ("check_updates", json!(0)),
            ("start_at_login", json!("true")),
            ("consent", json!({"version": TERMS_VERSION, "at": "now"})),
            ("pane_scrollbars", json!(1)),
            ("minimum_contrast", json!("high")),
            ("option_as_alt", json!("both")),
            ("appearance", json!("blue")),
            ("theme", json!(7)),
            ("colors", json!({"accent": 5})),
            ("mods", json!({"evil": {"hash": "x", "allow": "yes"}})),
        ];
        let mut all = good.clone();
        for (key, value) in wrong {
            let mut one = good.clone();
            one[key] = value.clone();
            all[key] = value;
            assert_eq!(parse_person(&one.to_string()).unwrap_or_else(|e| panic!("{one}: {e}")), want, "{one}");
        }
        assert_eq!(parse_person(&all.to_string()).unwrap(), want, "{all}");
        // Sharing itself: a wrong value is the default, and alone it is never an agreement.
        let odd = parse_person(r#"{"share_analytics":"no","zoom":"big"}"#).unwrap();
        assert!(odd == Person::default() && !odd.consent_current());
    }

    #[test]
    fn a_settings_file_that_is_not_an_object_or_writes_a_key_twice_is_refused() {
        for text in ["[]", "[1.5]", "null", "true", "5", "\"zoom\"", "{not json", "{\"zoom\":1.5", "{} {}", "\u{feff}[]"] {
            assert!(parse_person(text).is_err(), "{text:?}");
        }
        // Twice stays refused when a wrong value stands before it: sharing turned off must not come back on.
        for text in [
            r#"{"zoom":1.5,"zoom":1.25}"#,
            r#"{"share_analytics":false,"share_analytics":true,"zoom":"big"}"#,
            r#"{"zoom":"big","share_analytics":false,"share_analytics":true}"#,
        ] {
            assert!(parse_person(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_wrong_value_stays_in_the_file_until_its_setting_is_changed() {
        if !in_own_theme_home("a_wrong_value_stays_in_the_file_until_its_setting_is_changed") {
            return;
        }
        let saved = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path()).unwrap()).unwrap();
        std::fs::write(path(), "\u{feff}{\r\n\"zoom\": \"big\",\r\n\"font_size\": \"huge\",\r\n\"share_analytics\": false\r\n}\r\n").unwrap();
        let mut person = load_person().unwrap();
        assert!(person.accept_terms(7));
        write_person(&person).unwrap();
        let v = saved();
        assert!(v["zoom"] == "big" && v["font_size"] == "huge" && v["share_analytics"] == false, "{v}");
        person = load_person().unwrap();
        assert!(person.consent_current() && !person.share_analytics && person.zoom == 1.0);
        // Changing one replaces its value only; the other follows when it is changed.
        person.zoom = 1.25;
        write_person(&person).unwrap();
        let v = saved();
        assert!(v["zoom"] == 1.25 && v["font_size"] == "huge", "{v}");
        person.font_size = Some(16.0);
        write_person(&person).unwrap();
        assert_eq!(saved()["font_size"], 16.0);
        assert_eq!(load_person().unwrap(), person);
    }

    #[test]
    fn a_layout_cannot_change_the_scrollback() {
        // Layouts (local, a mod's, or a remote machine's) carry only a Look;
        // a scrollback key in one is ignored and the person's value is used.
        let look: crate::layout::Look = serde_json::from_str(r#"{"scrollback_lines": 1000, "font_size": 20}"#).unwrap();
        assert_eq!(look.font_size, Some(20.0));
        let person = Person { scrollback_lines: 50_000, ..Person::default() };
        for dark in [true, false] {
            assert_eq!(Settings::compose(&person, &look, dark).scrollback_lines, 50_000);
            assert_eq!(Settings::compose(&Person::default(), &look, dark).scrollback_lines, SCROLLBACK_DEFAULT);
        }
    }

    #[test]
    fn program_clipboard_writes_default_off_and_can_be_enabled() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert!(!default.clipboard_write);
        assert!(!Settings::compose(&default, &crate::layout::Look::default(), true).clipboard_write);
        assert!(serde_json::to_value(&default).unwrap().get("clipboard_write").is_none());
        let on: Person = serde_json::from_str(r#"{"clipboard_write":true}"#).unwrap();
        assert!(Settings::compose(&on, &crate::layout::Look::default(), true).clipboard_write);
        assert_eq!(serde_json::to_value(on).unwrap()["clipboard_write"], true);
        let off: Person = serde_json::from_str(r#"{"clipboard_write":false}"#).unwrap();
        assert!(!off.clipboard_write);
    }

    #[test]
    fn update_checks_default_on_and_can_be_turned_off() {
        let default: Person = serde_json::from_str("{}").unwrap();
        assert!(default.check_updates);
        assert!(serde_json::to_value(&default).unwrap().get("check_updates").is_none());
        let off: Person = serde_json::from_str(r#"{"check_updates":false}"#).unwrap();
        assert!(!Settings::compose(&off, &crate::layout::Look::default(), true).check_updates);
        assert_eq!(serde_json::to_value(off).unwrap()["check_updates"], false);
    }

    #[test]
    fn fonts_load_only_from_mods_that_may_run() {
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let found = |id: &str| {
            let dir = root.join("mods").join(id);
            std::fs::create_dir_all(dir.join("fonts")).unwrap();
            std::fs::write(dir.join("main.js"), id).unwrap();
            crate::mods::Found { id: id.into(), dir, hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH }
        };
        let (allowed, denied, unasked, stale) = (found("allowed"), found("denied"), found("unasked"), found("stale"));
        let choice = |m: &crate::mods::Found, allow, hash: Option<String>| ModChoice { hash: hash.unwrap_or_else(|| crate::mods::content_hash(&m.dir)), allow };
        let choices: BTreeMap<String, ModChoice> = [
            ("allowed".to_owned(), choice(&allowed, true, None)),
            ("denied".to_owned(), choice(&denied, false, None)),
            ("stale".to_owned(), choice(&stale, true, Some("old code".into()))),
        ]
        .into();
        let mods = [allowed.clone(), denied, unasked, stale];
        assert_eq!(font_dirs(&root, &mods, &choices), vec![root.join("fonts"), allowed.dir.join("fonts")]);
        assert_eq!(font_dirs(&root, &mods, &BTreeMap::new()), vec![root.join("fonts")], "no consent, no mod fonts");
        assert_eq!(font_dirs(&root, &[], &choices), vec![root.join("fonts")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mod_whose_fonts_change_after_it_was_allowed_loads_none() {
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-changed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("mods").join("O\u{2019}Neil fonts");
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("main.js"), "export default 1").unwrap();
        let found = crate::mods::Found { id: "O\u{2019}Neil fonts".into(), dir: dir.clone(), hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH };
        let choices: BTreeMap<String, ModChoice> = [(found.id.clone(), ModChoice { hash: crate::mods::content_hash(&dir), allow: true })].into();
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &choices), vec![root.join("fonts"), dir.join("fonts")]);
        // A font file added after the person said yes is new code: ask again.
        std::fs::write(dir.join("fonts").join("planted.ttf"), b"not a font").unwrap();
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &choices), vec![root.join("fonts")], "stale answer");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_mod_fonts_link_to_elsewhere_counts_toward_its_hash() {
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let elsewhere = root.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let dir = root.join("mods").join("linked");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.js"), "export default 1").unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("fonts")).unwrap();
        let found = crate::mods::Found { id: "linked".into(), dir: dir.clone(), hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH };
        let choices: BTreeMap<String, ModChoice> = [("linked".to_owned(), ModChoice { hash: crate::mods::content_hash(&dir), allow: true })].into();
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &choices).len(), 2);
        // Changing what the link points at changes the mod's code.
        std::fs::write(elsewhere.join("planted.ttf"), b"not a font").unwrap();
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &choices), vec![root.join("fonts")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_shipped_mod_brings_its_fonts_without_asking_until_it_is_changed() {
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-shipped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let name = "toast";
        let dir = root.join("mods").join(name);
        let mut files = 0;
        for (path, bytes) in crate::mods::DEFAULT_MODS {
            let Some(rel) = path.strip_prefix(&format!("{name}/")) else { continue };
            let to = dir.join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, bytes).unwrap();
            files += 1;
        }
        assert!(files > 0, "HyperOx ships a {name} mod");
        let found = crate::mods::Found { id: name.into(), dir: dir.clone(), hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH };
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &BTreeMap::new()), vec![root.join("fonts"), dir.join("fonts")]);
        // A font added to a shipped mod makes it someone else's code.
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("fonts").join("planted.ttf"), b"not a font").unwrap();
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &BTreeMap::new()), vec![root.join("fonts")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_todo_mod_ships_the_handwriting_font_its_panel_asks_for() {
        let file = |path: &str| crate::mods::DEFAULT_MODS.iter().find(|(p, _)| *p == path).map(|(_, b)| *b).unwrap_or_else(|| panic!("{path} is not shipped"));
        let font = file("todo/fonts/PatrickHand-Regular.ttf");
        assert!(font.len() > 1024 && font[..4] == [0, 1, 0, 0], "a TrueType file, not {:?}", &font[..font.len().min(4)]);
        // The family the panel names is the one in the font's (UTF-16BE) name table.
        let family: Vec<u8> = "Patrick Hand".encode_utf16().flat_map(u16::to_be_bytes).collect();
        assert!(font.windows(family.len()).any(|w| w == family.as_slice()), "the font's family is Patrick Hand");
        assert!(String::from_utf8_lossy(file("todo/main.js")).contains("\"Patrick Hand\""));
        assert!(String::from_utf8_lossy(file("todo/fonts/OFL-PatrickHand.txt")).contains("SIL OPEN FONT LICENSE Version 1.1"));
        // As shipped, the todo mod's fonts load without a question.
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-todo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("mods").join("todo");
        for (path, bytes) in crate::mods::DEFAULT_MODS {
            let Some(rel) = path.strip_prefix("todo/") else { continue };
            std::fs::create_dir_all(dir.join(rel).parent().unwrap()).unwrap();
            std::fs::write(dir.join(rel), bytes).unwrap();
        }
        let found = crate::mods::Found { id: "todo".into(), dir: dir.clone(), hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH };
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &BTreeMap::new()), vec![root.join("fonts"), dir.join("fonts")]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_or_malformed_settings_allow_no_mod_fonts() {
        let root = std::env::temp_dir().join(format!("h0x-ade-fonts-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("mods").join("mine");
        std::fs::create_dir_all(dir.join("fonts")).unwrap();
        std::fs::write(dir.join("main.js"), "export default 1").unwrap();
        let found = crate::mods::Found { id: "mine".into(), dir: dir.clone(), hint: Default::default(), stamp: std::time::SystemTime::UNIX_EPOCH };
        let mods = format!(r#""mods":{{"mine":{{"hash":"{}","allow":true}}}}"#, crate::mods::content_hash(&dir));
        // As load_home_fonts reads settings.json: unreadable means the defaults.
        let dirs = |text: &str| font_dirs(&root, std::slice::from_ref(&found), &serde_json::from_str::<Person>(text).unwrap_or_default().mods);
        assert_eq!(dirs(&format!("{{{mods}}}")), vec![root.join("fonts"), dir.join("fonts")], "well-formed control");
        for bad in [
            format!(r#"{{{mods},"check_updates":"no"}}"#),
            format!(r#"{{{mods},"clipboard_write":null}}"#),
            format!("{{{mods}"),
            String::new(),
        ] {
            assert_eq!(dirs(&bad), vec![root.join("fonts")], "{bad:?}");
        }
        assert_eq!(font_dirs(&root, std::slice::from_ref(&found), &Person::default().mods), vec![root.join("fonts")], "missing settings.json");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clipboard_and_update_switches_round_trip_and_reject_wrong_types() {
        let look = crate::layout::Look::default();
        assert!(!Settings::default().clipboard_write && Settings::default().check_updates);
        // The settings toggle: on, saved, reloaded, off again, saved without the default.
        let p = Person { clipboard_write: true, check_updates: false, ..Person::default() };
        let saved = serde_json::to_string(&p).unwrap();
        let mut back: Person = serde_json::from_str(&saved).unwrap();
        let s = Settings::compose(&back, &look, true);
        assert!(s.clipboard_write && !s.check_updates);
        back.clipboard_write = false;
        back.check_updates = true;
        let value = serde_json::to_value(&back).unwrap();
        assert!(value.get("clipboard_write").is_none() && value.get("check_updates").is_none(), "{value}");
        for bad in [r#"{"check_updates":"no"}"#, r#"{"check_updates":0}"#, r#"{"check_updates":null}"#, r#"{"clipboard_write":null}"#, r#"{"clipboard_write":"true"}"#, r#"{"clipboard_write":1}"#] {
            assert!(serde_json::from_str::<Person>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn shipped_looks_and_theme_clicks_have_the_same_precedence() {
        use crate::layout::{Node, ThemeChoice};
        let person = Person { font_size: Some(19.0), theme: Some(ThemeChoice::One("moss".into())), ..Person::default() };
        let main: Node = serde_json::from_str(include_str!("../defaults/layouts/main.json")).unwrap();
        assert!(main.look.theme.is_none() && main.look.colors.is_none() && main.look.font.is_none() && main.look.font_size.is_none() && main.look.ui_font.is_none());
        assert_eq!(Settings::compose(&Person::default(), &main.look, true).font_size, 14.0);
        assert_eq!(main.look.terminal_padding, Some([14.0, 12.0]));
        let terminals: Node = serde_json::from_str(include_str!("../defaults/layouts/terminals.json")).unwrap();
        assert_eq!(Settings::compose(&person, &terminals.look, true).font_size, 15.0);
        let main_settings = Settings::compose(&person, &main.look, true);
        assert_eq!((main_settings.font_size, main_settings.theme.as_str()), (19.0, "moss"));
        let mut win98: Node = serde_json::from_str(include_str!("../defaults/layouts/win98.json")).unwrap();
        let win_settings = Settings::compose(&person, &win98.look, true);
        assert_eq!(win_settings.theme, "win98");
        assert_eq!(win_settings.font_family, "PxPlus IBM VGA 8x16");
        let clicks = crate::layout_sync::State { theme: Some(ThemeChoice::One("ink".into())), ..Default::default() };
        clicks.apply(&mut win98);
        assert_eq!(Settings::compose(&person, &win98.look, true).theme, "ink");
    }

    /// The guide agents read (written to the home folder) explains every
    /// settings.json key.
    #[test]
    fn the_guide_explains_every_setting() {
        let all = Person { core: Some(String::new()), font: Some(String::new()), font_size: Some(1.0), ui_font: Some(String::new()), clipboard_write: false, token_saver: false, appearance: Appearance::Light, theme: Some(crate::layout::ThemeChoice::One(String::new())), colors: [("text".into(), String::new())].into(), mods: [("m".into(), ModChoice::default())].into(), ..Person::default() };
        let keys: Vec<String> = serde_json::to_value(&all).unwrap().as_object().unwrap().keys().cloned().collect();
        let guide = include_str!("../defaults/AGENTS.md");
        let section = guide.split("## The person").nth(1).and_then(|s| s.split("\n## ").next()).unwrap_or_default();
        let missing: Vec<&String> = keys.iter().filter(|k| !section.contains(&format!("`{k}`"))).collect();
        assert!(missing.is_empty(), "defaults/AGENTS.md (## The person) doesn't explain: {missing:?}");
    }

    #[test]
    fn each_voice_field_falls_back_alone() {
        use serde_json::json;
        let key = crate::voice::DEFAULT_SHORTCUT;
        assert_eq!(Voice::default(), Voice { enabled: false, shortcut: key.into(), mode: Default::default(), model: None });
        let voice = |v: serde_json::Value| {
            let person = parse_person(&json!({"zoom": 1.5, "voice": v}).to_string()).unwrap_or_else(|e| panic!("{v}: {e}"));
            assert_eq!(person.zoom, 1.5, "{v}");
            person.voice
        };
        let good = Voice { enabled: true, shortcut: "f8".into(), mode: Default::default(), model: Some("whisper-base".into()) };
        for bad in [json!(null), json!(0), json!(1), json!("true"), json!([true]), json!({})] {
            let read = voice(json!({"enabled": bad, "shortcut": "f8", "model": "whisper-base"}));
            assert_eq!(read, Voice { enabled: false, ..good.clone() }, "enabled {bad}");
        }
        for bad in [json!(null), json!(8), json!(["f8"]), json!({}), json!(""), json!(" "), json!("m"), json!("ctrl-c"), json!("f8 f9"), json!("f36"), json!("m".repeat(100_000))] {
            let read = voice(json!({"enabled": true, "shortcut": bad, "model": "whisper-base"}));
            assert_eq!(read, Voice { shortcut: key.into(), ..good.clone() });
        }
        for bad in [json!(null), json!(7), json!(["whisper-base"]), json!({}), json!(""), json!("Whisper-Base"), json!(" whisper-base "), json!("../whisper-base")] {
            let read = voice(json!({"enabled": true, "shortcut": "f8", "model": bad}));
            assert_eq!(read, Voice { model: None, ..good.clone() }, "model {bad}");
        }
        // A mode that is missing or unknown is toggle, and costs nothing else.
        use crate::voice::shortcut::Mode;
        for bad in [json!(null), json!(1), json!(["hold"]), json!(""), json!("Hold"), json!("press")] {
            let read = voice(json!({"enabled": true, "shortcut": "f8", "mode": bad, "model": "whisper-base"}));
            assert_eq!(read, good, "mode {bad}");
        }
        for (set, mode) in [("toggle", Mode::Toggle), ("hold", Mode::Hold), ("auto", Mode::Auto)] {
            let read = voice(json!({"enabled": true, "shortcut": "f8", "mode": set, "model": "whisper-base"}));
            assert_eq!(read, Voice { mode, ..good.clone() }, "mode {set}");
        }
        assert_eq!(voice(json!({"enabled": true, "shortcut": "f8", "model": "whisper-base", "speed": 2, "": null})), good);
        for bad in [json!([]), json!([true, "f8"]), json!(true), json!(3.5)] {
            assert_eq!(voice(bad), Voice::default());
        }
    }

    #[test]
    fn voice_survives_a_save_and_a_reload_with_the_other_settings() {
        if !in_own_theme_home("voice_survives_a_save_and_a_reload_with_the_other_settings") {
            return;
        }
        let saved = || serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(path()).unwrap()).unwrap();
        // The file a first start writes: off, and no `model` rather than a null one.
        assert_eq!(load_person().unwrap().voice, Voice::default());
        assert_eq!(saved()["voice"], serde_json::json!({"enabled": false, "shortcut": crate::voice::DEFAULT_SHORTCUT, "mode": "toggle"}));
        std::fs::write(path(), r#"{"zoom":1.25,"theme":"sodium","notifications":{"desktop":false},"check_updates":false,"voice":{"enabled":true,"shortcut":"Shift-CTRL-f8","model":"whisper-base"}}"#).unwrap();
        let person = load_person().unwrap();
        write_person(&person).unwrap();
        let again = load_person().unwrap();
        assert_eq!(serde_json::to_value(&again).unwrap(), serde_json::to_value(&person).unwrap());
        assert_eq!(again.voice, Voice { enabled: true, shortcut: "Shift-CTRL-f8".into(), mode: Default::default(), model: Some("whisper-base".into()) });
        assert!(again.zoom == 1.25 && !again.notifications.desktop && !again.check_updates);
        assert_eq!(saved()["theme"], "sodium");
        let mut unchosen = again;
        unchosen.voice.model = None;
        write_person(&unchosen).unwrap();
        assert!(saved()["voice"].get("model").is_none());
        assert_eq!(load_person().unwrap().voice, unchosen.voice);
    }

    #[test]
    fn voice_values_that_cannot_be_used_are_their_defaults_and_the_file_is_kept() {
        for bad in [r#"{"zoom":1.5}"#, r#"{"zoom":1.5,"voice":null}"#, r#"{"zoom":1.5,"voice":"on"}"#, r#"{"zoom":1.5,"voice":{}}"#, r#"{"zoom":1.5,"voice":{"enabled":"yes","shortcut":"m","model":"gpt"}}"#] {
            let person = parse_person(bad).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert!(person.voice == Voice::default() && person.zoom == 1.5, "{bad}");
        }
        let on = parse_person(r#"{"voice":{"enabled":true,"shortcut":"f8","model":"whisper-base"}}"#).unwrap();
        let shown = Settings::compose(&on, &crate::layout::Look::default(), true).voice;
        assert_eq!(shown, Voice { enabled: true, shortcut: "f8".into(), mode: Default::default(), model: Some("whisper-base".into()) });
    }

    #[test]
    fn token_saver_defaults_on_and_round_trips() {
        let absent: Person = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert!(absent.token_saver && Person::default().token_saver && Settings::default().token_saver);
        assert!(serde_json::to_value(&absent).unwrap().get("token_saver").is_none());
        let off: Person = serde_json::from_str(r#"{"token_saver":false}"#).unwrap();
        assert!(!off.token_saver && !Settings::compose(&off, &crate::layout::Look::default(), true).token_saver);
        assert_eq!(serde_json::to_value(&off).unwrap()["token_saver"], serde_json::json!(false));
        let back: Person = serde_json::from_value(serde_json::to_value(&off).unwrap()).unwrap();
        assert!(!back.token_saver);
    }

    #[test]
    fn a_token_saver_that_is_not_a_bool_reads_as_on_and_keeps_the_file() {
        // A wrong type is the default (on), never a panic, and the rest of the file is kept.
        for bad in [r#"{"token_saver":"no"}"#, r#"{"token_saver":0}"#, r#"{"token_saver":null}"#, r#"{"token_saver":"false"}"#, r#"{"token_saver":[]}"#, "\u{feff}{\"token_saver\":0,\"zoom\":1.5}"] {
            let person = parse_person(bad).unwrap_or_else(|e| panic!("{bad:?}: {e}"));
            assert!(person.token_saver, "{bad:?}");
            assert!(person.zoom == if bad.contains("zoom") { 1.5 } else { Person::default().zoom }, "{bad:?}");
        }
        // Only a real false turns it off (also behind a BOM); true is the default and is not written back.
        let on = parse_person(r#"{"token_saver":true,"zoom":1.5}"#).unwrap();
        assert!(on.token_saver && serde_json::to_value(&on).unwrap().get("token_saver").is_none());
        assert!(!parse_person("\u{feff}{\"token_saver\":false}").unwrap().token_saver);
        assert!(parse_person("{}").unwrap().token_saver);
    }

    #[test]
    fn smart_routing_defaults_off_round_trips_and_a_bad_value_keeps_the_file() {
        let absent: Person = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert!(!absent.smart_routing && !Person::default().smart_routing && !Settings::default().smart_routing);
        assert!(serde_json::to_value(&absent).unwrap().get("smart_routing").is_none());
        let on: Person = serde_json::from_str(r#"{"smart_routing":true}"#).unwrap();
        assert!(on.smart_routing && Settings::compose(&on, &crate::layout::Look::default(), true).smart_routing);
        assert_eq!(serde_json::to_value(&on).unwrap()["smart_routing"], serde_json::json!(true));
        for bad in [r#"{"smart_routing":"yes"}"#, r#"{"smart_routing":1}"#, r#"{"smart_routing":null}"#, r#"{"smart_routing":[]}"#, r#"{"smart_routing":"true","zoom":1.5}"#] {
            let person = parse_person(bad).unwrap_or_else(|e| panic!("{bad:?}: {e}"));
            assert!(!person.smart_routing, "{bad:?}");
        }
        assert!(parse_person(r#"{"smart_routing":false,"zoom":1.5}"#).unwrap().zoom == 1.5);
    }

    #[test]
    fn pavii_memory_defaults_off_round_trips_and_a_bad_value_keeps_the_file() {
        let absent: Person = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert!(!absent.pavii_memory && !Person::default().pavii_memory && !Settings::default().pavii_memory);
        assert!(serde_json::to_value(&absent).unwrap().get("pavii_memory").is_none());
        let on: Person = serde_json::from_str(r#"{"pavii_memory":true}"#).unwrap();
        assert!(on.pavii_memory && Settings::compose(&on, &crate::layout::Look::default(), true).pavii_memory);
        assert_eq!(serde_json::to_value(&on).unwrap()["pavii_memory"], serde_json::json!(true));
        let bad = parse_person(r#"{"pavii_memory":"true","zoom":1.5}"#).unwrap();
        assert!(!bad.pavii_memory && bad.zoom == 1.5);
    }

    #[test]
    fn pavii_memory_turns_on_only_for_a_real_true_and_the_rest_of_the_file_is_kept() {
        for bad in ["null", "0", "1", "-1.5", r#""""#, r#""on""#, r#""TRUE""#, "[]", "[true]", "{}", r#"{"pavii_memory":true}"#, "false"] {
            // Also behind a BOM and with CRLF line ends.
            for text in [format!(r#"{{"zoom":1.5,"pavii_memory":{bad},"token_saver":false}}"#), format!("\u{feff}{{\r\n\"pavii_memory\": {bad},\r\n\"zoom\": 1.5,\r\n\"token_saver\": false\r\n}}\r\n")] {
                let person = parse_person(&text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
                assert!(!person.pavii_memory && !Settings::compose(&person, &crate::layout::Look::default(), true).pavii_memory, "{text:?}");
                assert!(person.zoom == 1.5 && !person.token_saver, "the rest is kept: {text:?}");
            }
        }
        // Another name is not this setting.
        for text in [r#"{"Pavii_Memory":true}"#, r#"{"pavii_memory ":true}"#, r#"{"pavii-memory":true}"#, "{}"] {
            assert!(!parse_person(text).unwrap().pavii_memory, "{text:?}");
        }
        // A wrong value elsewhere does not turn it off, and the key written twice is refused.
        let person = parse_person(r#"{"pavii_memory":true,"zoom":99}"#).unwrap();
        assert!(person.pavii_memory && person.zoom == Person::default().zoom);
        assert!(parse_person(r#"{"pavii_memory":true,"pavii_memory":false}"#).is_err());
    }

    #[test]
    fn pavii_memory_survives_a_save_and_a_load_each_time_it_is_switched() {
        let mut person = parse_person(r#"{"zoom":1.25,"token_saver":false}"#).unwrap();
        for on in [true, false, true, false] {
            person.pavii_memory = on;
            let text = serde_json::to_string_pretty(&person).unwrap();
            assert_eq!(text.contains("pavii_memory"), on, "off is not written: {text}");
            person = parse_person(&text).unwrap();
            assert_eq!((person.pavii_memory, person.token_saver, person.zoom), (on, false, 1.25), "{text}");
        }
    }

    #[test]
    fn start_at_login_defaults_off_round_trips_and_a_bad_value_keeps_the_file() {
        let absent: Person = serde_json::from_str(r#"{"zoom":1.5}"#).unwrap();
        assert!(!absent.start_at_login && !Person::default().start_at_login && !Settings::default().start_at_login);
        assert!(serde_json::to_value(&absent).unwrap().get("start_at_login").is_none());
        let on: Person = serde_json::from_str(r#"{"start_at_login":true}"#).unwrap();
        assert!(on.start_at_login && Settings::compose(&on, &crate::layout::Look::default(), true).start_at_login);
        assert_eq!(serde_json::to_value(&on).unwrap()["start_at_login"], serde_json::json!(true));
        for bad in [r#"{"start_at_login":"yes"}"#, r#"{"start_at_login":1}"#, r#"{"start_at_login":null}"#, r#"{"start_at_login":"true","zoom":1.5}"#] {
            let person = parse_person(bad).unwrap_or_else(|e| panic!("{bad:?}: {e}"));
            assert!(!person.start_at_login, "{bad:?}");
        }
        assert!(parse_person(r#"{"start_at_login":false,"zoom":1.5}"#).unwrap().zoom == 1.5);
    }

    #[test]
    fn start_at_login_survives_a_write_and_read_both_ways_and_crlf() {
        let mut person = parse_person(r#"{"zoom":1.25,"smart_routing":true}"#).unwrap();
        assert!(!person.start_at_login && !Settings::compose(&person, &crate::layout::Look::default(), true).start_at_login);
        for on in [true, false, true] {
            person.start_at_login = on;
            let text = serde_json::to_string_pretty(&person).unwrap();
            assert_eq!(text.contains("start_at_login"), on, "off is not written: {text}");
            let back = parse_person(&text).unwrap();
            assert_eq!(back.start_at_login, on, "{text}");
            assert!(back.zoom == 1.25 && back.smart_routing, "neighbours kept: {text}");
            assert_eq!(Settings::compose(&back, &crate::layout::Look::default(), true).start_at_login, on);
            assert_eq!(parse_person(&text.replace('\n', "\r\n")).unwrap().start_at_login, on, "CRLF");
        }
        assert!(parse_person("\u{feff}{\"start_at_login\":true}").unwrap().start_at_login, "BOM");
        assert!(!parse_person("{}").unwrap().start_at_login && !parse_person("").map(|p| p.start_at_login).unwrap_or(false));
    }

    #[test]
    fn smart_routing_is_kept_apart_from_token_saver_and_reads_from_crlf_files() {
        // Stored with Token Saver off: it is read and written back as is, so turning Token Saver on again finds it.
        let alone = parse_person(r#"{"token_saver":false,"smart_routing":true}"#).unwrap();
        assert!(alone.smart_routing && !alone.token_saver);
        let back = serde_json::to_value(&alone).unwrap();
        assert!(back["smart_routing"] == serde_json::json!(true) && back["token_saver"] == serde_json::json!(false), "{back}");
        assert!(parse_person(r#"{"smart_routing":true}"#).unwrap().token_saver);
        // CRLF line ends, with and without a BOM, read like LF.
        for text in ["{\r\n  \"token_saver\": true,\r\n  \"smart_routing\": true\r\n}\r\n", "\u{feff}{\r\n\"smart_routing\":true,\r\n\"token_saver\":true}\r\n"] {
            let person = parse_person(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            assert!(person.smart_routing && person.token_saver, "{text:?}");
        }
        // An empty or blank file is not a person at all, so it is refused rather than read as off.
        for empty in ["", "   ", "\r\n", "\u{feff}"] {
            assert!(parse_person(empty).is_err(), "{empty:?}");
        }
    }

    #[test]
    fn token_saver_reads_on_for_every_odd_value_and_only_a_real_false_survives_load_and_save() {
        // Numbers, a nested object, a nested false and keys in another case are not a real false: on, and not written back.
        for text in [r#"{"token_saver":1}"#, r#"{"token_saver":-0.0}"#, r#"{"token_saver":{"token_saver":false}}"#, r#"{"token_saver":[false]}"#, r#"{"Token_Saver":false}"#, r#"{"TOKEN_SAVER":false,"zoom":1.5}"#, r#"{"token_saver ":false}"#] {
            let person = parse_person(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            assert!(person.token_saver, "{text:?}");
            let back = serde_json::to_value(&person).unwrap();
            assert!(back.get("token_saver").is_none(), "{text:?}: {back}");
        }
        // A duplicate key is refused as a whole (serde), never read as one of the two values.
        for dup in [r#"{"token_saver":false,"token_saver":true}"#, r#"{"token_saver":true,"token_saver":false}"#] {
            assert!(parse_person(dup).is_err(), "{dup:?}");
        }
        // A very large file (a 1 MB value under a key the app does not know) still reads the false.
        let big = format!(r#"{{"notes":"{}","token_saver":false,"zoom":1.5}}"#, "x".repeat(1 << 20));
        let person = parse_person(&big).unwrap();
        assert!(!person.token_saver && person.zoom == 1.5);
        // The file load_person writes when there is none has no token_saver key and reads back on; loading a file without the key adds none.
        let fresh = serde_json::to_string_pretty(&Person::default()).unwrap() + "\n";
        assert!(!fresh.contains("token_saver"), "{fresh}");
        assert!(parse_person(&fresh).unwrap().token_saver);
        for text in ["{}", "\u{feff}{}", r#"{"zoom":1.5}"#, "{\r\n}\r\n"] {
            let loaded = parse_person(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            assert!(loaded.token_saver && serde_json::to_value(&loaded).unwrap().get("token_saver").is_none(), "{text:?}");
        }
        // Off then on, again and again: off is exactly false, on leaves no key, and each state survives a save and a load.
        let mut person = Person::default();
        for round in 0..5 {
            person.token_saver = false;
            let saved = serde_json::to_string_pretty(&person).unwrap();
            assert_eq!(serde_json::from_str::<serde_json::Value>(&saved).unwrap()["token_saver"], serde_json::json!(false), "{round}");
            person = parse_person(&saved).unwrap();
            assert!(!person.token_saver, "{round}");
            person.token_saver = true;
            let saved = serde_json::to_string_pretty(&person).unwrap();
            assert!(!saved.contains("token_saver"), "{round}: {saved}");
            person = parse_person(&saved).unwrap();
            assert!(person.token_saver, "{round}");
        }
        assert_eq!(serde_json::to_value(&person).unwrap(), serde_json::to_value(Person::default()).unwrap());
        // Settings follow the person: on by default with Smart routing off; an explicit false is off however Smart routing is set.
        let look = crate::layout::Look::default();
        let default = Settings::compose(&Person::default(), &look, false);
        assert!(default.token_saver && !default.smart_routing);
        let inert = Settings::compose(&parse_person(r#"{"token_saver":false,"smart_routing":true}"#).unwrap(), &look, true);
        assert!(!inert.token_saver && inert.smart_routing);
    }

    #[test]
    fn new_sessions_settings_default_round_trip_and_a_bad_value_harms_no_other() {
        let read = |p: &Person| {
            let s = Settings::compose(p, &crate::layout::Look::default(), true);
            assert_eq!((s.sessions_beside, s.sessions_layout, s.sessions_close_when_done), (p.sessions_beside, p.sessions_layout, p.sessions_close_when_done));
            (p.sessions_beside, p.sessions_layout, p.sessions_close_when_done, p.zoom)
        };
        use SessionsLayout::{Columns, Grid, MainLeft};
        let s = Settings::default();
        assert_eq!((s.sessions_beside, s.sessions_layout, s.sessions_close_when_done), (true, MainLeft, true));
        // What is read, and what is written back: a default isn't.
        for (text, want, kept) in [
            (r#"{"zoom":1.5}"#, (true, MainLeft, true, 1.5), r#"{}"#),
            (r#"{"zoom":1.5,"sessions_beside":true,"sessions_layout":"main-left","sessions_close_when_done":true}"#, (true, MainLeft, true, 1.5), r#"{}"#),
            (r#"{"zoom":1.5,"sessions_beside":false}"#, (false, MainLeft, true, 1.5), r#"{"sessions_beside":false}"#),
            (r#"{"zoom":1.5,"sessions_layout":"grid"}"#, (true, Grid, true, 1.5), r#"{"sessions_layout":"grid"}"#),
            (r#"{"zoom":1.5,"sessions_layout":"columns","sessions_close_when_done":false}"#, (true, Columns, false, 1.5), r#"{"sessions_layout":"columns","sessions_close_when_done":false}"#),
            // One wrong value: the default for it alone.
            (r#"{"zoom":1.5,"sessions_beside":"no","sessions_layout":"grid","sessions_close_when_done":false}"#, (true, Grid, false, 1.5), r#"{"sessions_layout":"grid","sessions_close_when_done":false}"#),
            (r#"{"zoom":1.5,"sessions_beside":false,"sessions_layout":"rows","sessions_close_when_done":0}"#, (false, MainLeft, true, 1.5), r#"{"sessions_beside":false}"#),
        ] {
            let person = parse_person(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(read(&person), want, "{text}");
            let mut saved = serde_json::to_value(&person).unwrap();
            saved.as_object_mut().unwrap().retain(|k, _| k.starts_with("sessions_"));
            assert_eq!(saved, serde_json::from_str::<serde_json::Value>(kept).unwrap(), "{text}");
        }
        for bad in ["null", "\"\"", "\"Grid\"", "\"main_left\"", "1", "true", "[]", "[\"grid\"]", "{}"] {
            let person = parse_person(&format!("{{\"sessions_layout\":{bad},\"zoom\":1.5}}")).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert_eq!(read(&person), (true, MainLeft, true, 1.5), "{bad}");
        }
    }

    #[test]
    fn consent_round_trips_and_only_the_current_version_counts() {
        let none: Person = serde_json::from_str("{}").unwrap();
        assert!(none.consent.is_none() && !none.consent_current());
        assert!(serde_json::to_value(&none).unwrap().get("consent").is_none());
        let mut person = Person::default();
        assert!(person.accept_terms(1_700_000_000), "the first agreement is news");
        assert!(!person.accept_terms(1_800_000_000), "a second one is not");
        assert_eq!(person.consent, Some(Consent { version: TERMS_VERSION.into(), at: 1_700_000_000 }), "the first time stays");
        let v = serde_json::to_value(&person).unwrap();
        assert_eq!(v["consent"], serde_json::json!({"version": TERMS_VERSION, "at": 1_700_000_000u64}));
        let back: Person = serde_json::from_value(v).unwrap();
        assert!(back.consent_current() && back == person);
    }

    #[test]
    fn an_older_or_broken_consent_asks_again_and_a_new_agreement_replaces_it() {
        let old: Person = serde_json::from_str(r#"{"consent":{"version":"alpha-0","at":5},"zoom":1.5}"#).unwrap();
        assert!(!old.consent_current() && old.zoom == 1.5);
        let mut renewed = old.clone();
        assert!(renewed.accept_terms(9));
        assert_eq!(renewed.consent, Some(Consent { version: TERMS_VERSION.into(), at: 9 }));
        for bad in [r#"{"consent":null}"#, r#"{"consent":"beta-1"}"#, r#"{"consent":{}}"#, r#"{"consent":{"version":"beta-1"}}"#, r#"{"consent":{"version":1,"at":2}}"#, r#"{"consent":{"version":"beta-1","at":-1}}"#, r#"{"consent":[]}"#] {
            let p: Person = serde_json::from_str(&format!(r#"{{"zoom":1.25,{}"#, &bad[1..])).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert!(p.consent.is_none() && !p.consent_current() && p.zoom == 1.25, "{bad}");
        }
    }

    #[test]
    fn a_consent_time_at_either_end_of_the_range_round_trips_and_one_past_it_asks_again() {
        // A clock far in the future, the epoch itself, and the largest time there is: all kept as given.
        for at in [0, 1, 4_102_444_800, u64::MAX] {
            let mut person = Person::default();
            assert!(person.accept_terms(at), "{at}");
            let back = parse_person(&serde_json::to_string(&person).unwrap()).unwrap();
            assert_eq!(back.consent, Some(Consent { version: TERMS_VERSION.into(), at }), "{at}");
            assert!(back.consent_current(), "{at}");
        }
        // Not a whole unix second (beyond u64, a fraction, an exponent, a negative) is broken: asked again, rest kept.
        for at in ["18446744073709551616", "1.5", "1e10", "-9223372036854775808", "\"1700000000\"", "true"] {
            let text = format!(r#"{{"zoom":1.25,"consent":{{"version":"{TERMS_VERSION}","at":{at}}}}}"#);
            let p = parse_person(&text).unwrap_or_else(|e| panic!("{at}: {e}"));
            assert!(p.consent.is_none() && !p.consent_current() && p.zoom == 1.25, "{at}");
        }
        // A key a later version adds to the consent is not damage.
        let later = parse_person(r#"{"consent":{"version":"beta-1","at":7,"via":"mobile"}}"#).unwrap();
        assert_eq!(later.consent, Some(Consent { version: TERMS_VERSION.into(), at: 7 }));
        assert!(later.consent_current());
    }

    #[test]
    fn only_the_exact_terms_version_counts_and_accepting_twice_keeps_the_first_time() {
        assert_eq!(TERMS_VERSION, "beta-1");
        for near in ["beta-1 ", " beta-1", "beta-1\n", "BETA-1", "Beta-1", "beta-2", "beta-", "beta_1", "", "beta-1\u{0}"] {
            let mut p: Person = serde_json::from_value(serde_json::json!({ "consent": { "version": near, "at": 3 } })).unwrap();
            assert_eq!(p.consent.as_ref().map(|c| c.version.as_str()), Some(near), "{near:?} is stored as it was written");
            assert!(!p.consent_current(), "{near:?} is not the current terms");
            assert!(p.accept_terms(10), "{near:?}: agreeing now is news");
            assert!(!p.accept_terms(11) && !p.accept_terms(0), "{near:?}: later agreements are not");
            assert_eq!(p.consent, Some(Consent { version: TERMS_VERSION.into(), at: 10 }), "{near:?}");
        }
    }

    /// The guide's stated defaults are what an empty settings.json gives, and
    /// every key it documents is one settings.json keeps.
    #[test]
    fn share_analytics_defaults_on_and_round_trips() {
        let old: Person = serde_json::from_str(r#"{"telemetry":false}"#).unwrap();
        assert!(old.share_analytics && old.found_via.is_none());
        assert!(serde_json::to_value(&old).unwrap().get("share_analytics").is_none());
        let off: Person = serde_json::from_str(r#"{"share_analytics":false,"found_via":"skip"}"#).unwrap();
        assert!(!Settings::compose(&off, &crate::layout::Look::default(), true).share_analytics);
        let v = serde_json::to_value(&off).unwrap();
        assert_eq!((&v["share_analytics"], &v["found_via"]), (&serde_json::json!(false), &serde_json::json!("skip")));
        // A wrong type is the default, not a reason to reject the whole file.
        let bad: Person = serde_json::from_str(r#"{"share_analytics":"no","zoom":1.5}"#).unwrap();
        assert!(bad.share_analytics && bad.zoom == 1.5);
    }

    #[test]
    fn install_id_is_made_once_and_remade_only_when_invalid() {
        let dir = std::env::temp_dir().join(format!("h0x-install-id-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let id = install_id(&dir);
        assert!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()), "{id}");
        assert_eq!(install_id(&dir), id);
        assert_eq!(std::fs::read_to_string(dir.join("install-id")).unwrap(), id);
        std::fs::write(dir.join("install-id"), "not an id").unwrap();
        let again = install_id(&dir);
        assert!(again != id && again.len() == 32);
        assert_eq!(install_id(&dir), again);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn found_via_keeps_any_answer_and_null_or_missing_means_not_yet_asked() {
        for text in ["{}", r#"{"found_via":null}"#] {
            let person: Person = serde_json::from_str(text).unwrap();
            assert!(person.found_via.is_none() && person.share_analytics, "{text}");
            assert!(serde_json::to_value(&person).unwrap().get("found_via").is_none(), "{text}");
        }
        // The app doesn't check the answer: one it doesn't know (or an empty one) is kept as written.
        for answer in ["friend", "x", "github", "search", "other", "skip", "carrier-pigeon", ""] {
            let person: Person = serde_json::from_value(serde_json::json!({"found_via": answer})).unwrap();
            assert_eq!(person.found_via.as_deref(), Some(answer));
            assert_eq!(serde_json::to_value(&person).unwrap()["found_via"], serde_json::json!(answer));
        }
        for wrong in [r#"{"found_via":1}"#, r#"{"found_via":true}"#, r#"{"found_via":["x"]}"#] {
            let person: Person = serde_json::from_str(wrong).unwrap();
            assert!(person.found_via.is_none(), "{wrong}: a wrong type means not yet asked");
        }
        // share_analytics: true is the default, so it isn't written back; null is the default too.
        let on: Person = serde_json::from_str(r#"{"share_analytics":true}"#).unwrap();
        assert!(on.share_analytics && serde_json::to_value(&on).unwrap().get("share_analytics").is_none());
        assert!(serde_json::from_str::<Person>(r#"{"share_analytics":null}"#).unwrap().share_analytics);
        assert!(Person::default().share_analytics && Settings::default().share_analytics);
        for dark in [false, true] {
            assert!(Settings::compose(&Person::default(), &crate::layout::Look::default(), dark).share_analytics);
        }
    }

    #[test]
    fn install_id_keeps_a_valid_id_read_past_whitespace_and_remakes_any_other_file() {
        let dir = std::env::temp_dir().join(format!("h0x-install-id-edges-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("install-id");
        let lower_hex = |id: &str| id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let kept = "0123456789abcdef0123456789abcdef";
        // Kept: whitespace around it (an editor's newline, CRLF) and upper case, read back in lower case.
        // The file is left as it is, except that an upper-case id is rewritten in lower case.
        for text in [
            "0123456789abcdef0123456789abcdef\n",
            "  0123456789abcdef0123456789abcdef \r\n",
            "\t0123456789ABCDEF0123456789abcdef",
            "0123456789ABCDEF0123456789ABCDEF",
        ] {
            std::fs::write(&file, text).unwrap();
            assert_eq!(install_id(&dir), kept, "{text:?}");
            let want = if text.bytes().any(|b| b.is_ascii_uppercase()) { kept } else { text };
            assert_eq!(std::fs::read_to_string(&file).unwrap(), want, "{text:?}");
        }
        // Made again, saved and then reused: empty, one digit short or over, a non-hex digit, a 0x
        // prefix, a space inside, a non-ASCII digit of the same byte length, a BOM, twice the length.
        for text in [
            "",
            "\n",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdef0",
            "0123456789abcdef0123456789abcdeg",
            "0x23456789abcdef0123456789abcdef",
            "01234567 9abcdef0123456789abcdef",
            "0123456789abcdef0123456789abcd\u{e9}",
            "\u{feff}0123456789abcdef0123456789abcdef",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        ] {
            std::fs::write(&file, text).unwrap();
            let id = install_id(&dir);
            assert!(lower_hex(&id) && id != kept, "{text:?}: {id}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), id, "{text:?}: the new id is saved");
            assert_eq!(install_id(&dir), id, "{text:?}: and reused");
        }
        // Not UTF-8 at all.
        std::fs::write(&file, [0xff, 0xfe, 0x00, 0x41]).unwrap();
        let id = install_id(&dir);
        assert!(lower_hex(&id), "{id}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_id_without_a_writable_app_home_still_returns_an_id_the_same_one_within_the_process() {
        let root = std::env::temp_dir().join(format!("h0x-install-id-unwritable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let lower_hex = |id: &str| id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        // The app home would be inside a file, so it can't be made.
        let blocker = root.join("a-file");
        std::fs::write(&blocker, "not a folder").unwrap();
        let home = blocker.join("h0x-ade");
        let (first, second) = (install_id(&home), install_id(&home));
        assert!(lower_hex(&first) && lower_hex(&second), "{first} {second}");
        assert_eq!(first, second, "nothing was saved, so the process keeps one id");
        assert!(!home.exists());
        // install-id is a folder: it can't be read as text or written over.
        let home = root.join("home");
        std::fs::create_dir_all(home.join("install-id")).unwrap();
        assert!(lower_hex(&install_id(&home)));
        assert!(home.join("install-id").is_dir(), "the folder is left alone");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn install_id_makes_missing_parents_in_an_app_home_with_spaces_and_non_ascii_names() {
        let root = std::env::temp_dir().join(format!("h0x-install-id-spaced-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // Like C:\Users\Zoë Q\AppData\Roaming\h0x-ade: parents that don't exist yet.
        let home = root.join("Zo\u{eb} Q").join("App Data").join("h0x-ade");
        let id = install_id(&home);
        assert_eq!(std::fs::read_to_string(home.join("install-id")).unwrap(), id);
        assert_eq!(install_id(&home), id);
        // The same folder spelled another way (on Windows a \\?\ verbatim path) is the same install.
        assert_eq!(install_id(&std::fs::canonicalize(&home).unwrap()), id);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_guide_states_the_real_clipboard_write_and_check_updates_defaults() {
        let guide = include_str!("../defaults/AGENTS.md");
        let entry = |key: &str| {
            let start = guide.find(&format!("- `{key}`:")).unwrap_or_else(|| panic!("`{key}` is not documented"));
            let rest = &guide[start + 3..];
            rest[..rest.find("\n- ").unwrap_or(rest.len())].to_owned()
        };
        let clipboard = serde_json::from_str::<Person>("{}").unwrap().clipboard_write;
        assert!(entry("clipboard_write").contains(&format!("(default `{clipboard}`")), "guide: {:?}, code default: {clipboard}", entry("clipboard_write"));
        assert!(entry("check_updates").contains("(default `true`)"), "{:?}", entry("check_updates"));
        let off = serde_json::to_value(serde_json::from_str::<Person>(r#"{"check_updates":false}"#).unwrap()).unwrap();
        assert_eq!(off.get("check_updates"), Some(&serde_json::json!(false)), "settings.json drops the documented check_updates key: {off}");
    }

    // The six colour themes (TH-1): (id, light, primary, background), the hex values converted
    // here from .cache/reports/THEMES-SOURCE.md's oklch (primary and background tokens).
    const NEW_THEMES: [(&str, bool, u32, u32); 6] = [
        ("amber-minimal", false, 0xf59e0b, 0x171717),
        ("candyland", false, 0xff99cc, 0x1a1d23),
        ("claymorphism", false, 0x818cf8, 0x1e1b18),
        ("darkmatter", false, 0xe78a53, 0x121113),
        ("soft-pop", true, 0x4f46e5, 0xf7f9f3),
        ("neo-brutalism", true, 0xff3333, 0xffffff),
    ];

    // A shipped theme as the app shows it: parsed, then resolved with its `colors`.
    fn shipped(name: &str) -> (Palette, Theme) {
        let text = THEMES.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("{name} is not shipped")).1;
        let (p, o) = parse_theme_file(name, text).unwrap_or_else(|e| panic!("{e}"));
        let t = resolve(&p, &o);
        (p, t)
    }

    #[test]
    fn the_six_colour_themes_ship_beside_the_existing_presets_and_themes() {
        for (name, text) in THEMES {
            parse_theme_file(name, text).unwrap_or_else(|e| panic!("{e}"));
        }
        let names: Vec<&str> = THEMES.iter().map(|(n, _)| *n).collect();
        for want in ["atom-one-dark", "win98", "amber-minimal", "candyland", "claymorphism", "darkmatter", "soft-pop", "neo-brutalism", "sodium", "voltage", "phosphor"] {
            assert!(names.contains(&want), "{want} is not shipped: {names:?}");
        }
        assert_eq!(names.len(), 11, "{names:?}");
        assert_eq!(PRESETS, ["graphite", "ink", "moss", "paper"]);
        for name in PRESETS {
            assert!(preset(name).is_some(), "{name}");
            assert!(!names.contains(name), "a theme file never shadows the preset {name}");
        }
        // Ids are lowercase-dashed: the Look picker shows "amber minimal" for amber-minimal.
        for (name, ..) in NEW_THEMES {
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !name.starts_with('-') && !name.ends_with('-'), "{name}");
        }
    }

    #[test]
    fn the_new_themes_are_dark_or_light_as_designed_and_presets_keep_their_side() {
        // theme_is_light and the Look picker's Light/Dark sections go by is_light(background).
        for (name, light, ..) in NEW_THEMES {
            let (p, _) = shipped(name);
            assert_eq!(is_light(p.background), light, "{name}: background {}", hex(p.background));
        }
        for (name, light) in [("graphite", false), ("ink", false), ("moss", false), ("paper", true)] {
            assert_eq!(is_light(preset(name).unwrap().background), light, "{name}");
        }
        assert!(!theme_is_light("graphite"));
        assert!(theme_is_light("paper"));
        // An unknown name is never light (and never panics).
        assert!(!theme_is_light("no-such-theme-th-t") && !theme_exists("no-such-theme-th-t"));
        assert!(!theme_is_light(""));
    }

    #[test]
    fn the_new_themes_keep_terminal_and_panel_text_readable() {
        fn channel(c: u32, shift: u32) -> f64 {
            let v = ((c >> shift) & 255) as f64 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        }
        fn luminance(c: u32) -> f64 {
            0.2126 * channel(c, 16) + 0.7152 * channel(c, 8) + 0.0722 * channel(c, 0)
        }
        fn contrast(a: u32, b: u32) -> f64 {
            let (x, y) = (luminance(a), luminance(b));
            (x.max(y) + 0.05) / (x.min(y) + 0.05)
        }
        let rgb = |t: &Theme, k: &str| {
            let v = t.get(k).unwrap_or_else(|| panic!("no {k}"));
            assert!(v.len() == 7 && v.starts_with('#'), "{k} {v} is not #rrggbb");
            u32::from_str_radix(&v[1..], 16).unwrap()
        };
        // The formula itself: black on white is 21:1, a color on itself 1:1.
        assert!((contrast(0x000000, 0xffffff) - 21.0).abs() < 1e-9);
        assert!((contrast(0x777777, 0x777777) - 1.0).abs() < 1e-9);
        for (name, ..) in NEW_THEMES {
            let (_, t) = shipped(name);
            let bg = rgb(&t, "background");
            for key in ["foreground", "terminal_foreground"] {
                let ratio = contrast(rgb(&t, key), bg);
                assert!(ratio >= 7.0, "{name}: {key} on background is {ratio:.2}:1, under 7:1");
            }
            for i in (1..=7).chain(9..=15) {
                let ratio = contrast(rgb(&t, &format!("ansi{i}")), bg);
                assert!(ratio >= 3.0, "{name}: ansi{i} {} on {} is {ratio:.2}:1, under 3:1", t[&format!("ansi{i}")], t["background"]);
            }
        }
    }

    // A deliberate change of the default (0.1.31): the dark theme nobody chose is darkmatter, not graphite.
    #[test]
    fn a_fresh_settings_file_shows_darkmatter_in_dark_mode_and_paper_in_light() {
        let look = crate::layout::Look::default();
        for (appearance, system_dark) in [(Appearance::System, true), (Appearance::Dark, false), (Appearance::Dark, true)] {
            let person = Person { appearance, ..Person::default() };
            let s = Settings::compose(&person, &look, system_dark);
            assert_eq!((s.dark, s.theme.as_str(), s.theme_dark.as_str()), (true, "darkmatter", "darkmatter"), "{appearance:?}");
        }
        let light = Settings::compose(&Person::default(), &look, false);
        assert_eq!((light.dark, light.theme.as_str(), light.theme_light.as_str()), (false, "paper", "paper"));
        assert_eq!(Settings::default().theme_dark, "darkmatter");
        // A theme the person chose is kept.
        let chosen: Person = serde_json::from_str(r#"{"theme":"ink"}"#).unwrap();
        assert_eq!(Settings::compose(&chosen, &look, true).theme, "ink");
        // darkmatter ships, so the default is never a missing file.
        assert!(THEMES.iter().any(|(n, _)| *n == DEFAULT_DARK));
    }

    #[test]
    fn sodium_voltage_and_phosphor_are_dark_with_their_palette_and_readable_text() {
        fn lum(c: u32) -> f64 {
            let ch = |s: u32| {
                let v = ((c >> s) & 255) as f64 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
        }
        let contrast = |a: u32, b: u32| (lum(a).max(lum(b)) + 0.05) / (lum(a).min(lum(b)) + 0.05);
        let rgb = |t: &Theme, k: &str| u32::from_str_radix(t[k].trim_start_matches('#'), 16).unwrap_or_else(|_| panic!("{k} {}", t[k]));
        for (name, background, cursor, accent) in [("sodium", "#000000", "#ffd60a", "#ffd60a"), ("voltage", "#0d0b14", "#ff2e63", "#00e5ff"), ("phosphor", "#030a05", "#39ff14", "#39d353")] {
            let (p, t) = shipped(name);
            assert!(!is_light(p.background), "{name} is dark");
            assert_eq!((t["background"].as_str(), t["cursor"].as_str(), t["accent"].as_str()), (background, cursor, accent), "{name}");
            let bg = rgb(&t, "background");
            assert!(contrast(rgb(&t, "foreground"), bg) >= 7.0, "{name}: foreground");
            for i in (1..=7).chain(9..=15) {
                assert!(contrast(rgb(&t, &format!("ansi{i}")), bg) >= 3.0, "{name}: ansi{i}");
            }
        }
    }

    #[test]
    fn the_new_themes_keep_their_source_primary_and_background() {
        let near = |got: &str, want: u32| {
            let got = u32::from_str_radix(got.trim_start_matches('#').get(..6).unwrap_or(""), 16).unwrap_or_else(|_| panic!("{got} is not hex"));
            [16, 8, 0].iter().all(|s| (((got >> s) & 255) as i32 - ((want >> s) & 255) as i32).abs() <= 2)
        };
        for (name, _, primary, background) in NEW_THEMES {
            let (p, t) = shipped(name);
            for key in ["accent", "cursor"] {
                assert!(near(&t[key], primary), "{name}: {key} {} is not the source primary #{primary:06x} (±2)", t[key]);
            }
            assert!(near(&t["background"], background), "{name}: background {} is not #{background:06x}", t["background"]);
            assert!(near(&hex(p.background), background), "{name}: the terminal background {} is not #{background:06x}", hex(p.background));
        }
        // ±2 is a real bound: 3 off in one channel is not the source.
        assert!(!near("#f5a10b", 0xf59e0b) && near("#f7a00d", 0xf59e0b));
    }

    #[test]
    fn a_broken_copy_of_a_new_theme_is_refused_with_the_bad_key_named() {
        let text = THEMES.iter().find(|(n, _)| *n == "neo-brutalism").unwrap().1;
        let file: serde_json::Value = serde_json::from_str(text).unwrap();
        let broken = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut f = file.clone();
            change(&mut f);
            parse_theme_file("neo-brutalism", &f.to_string()).err().unwrap_or_else(|| panic!("accepted {f}"))
        };
        assert!(broken(&|f| f["cursor"] = "#ff333".into()).contains("cursor"));
        assert!(broken(&|f| f["background"] = "".into()).contains("background"));
        assert!(broken(&|f| { f["ansi"].as_array_mut().unwrap().pop(); }).contains("neo-brutalism"));
        assert!(broken(&|f| f["colors"]["accent"] = "red".into()).contains("colors.accent"));
        assert!(broken(&|f| f["radius"] = 0.into()).contains("radius"), "unknown keys are refused, not ignored");
        assert!(parse_theme_file("neo-brutalism", "").is_err());
        assert!(parse_theme_file("neo-brutalism", "null").is_err());
    }

    // ---- 0.1.31 edge tests (A31.5) ----

    fn hex_rgb(v: &str) -> u32 {
        let h = v.trim_start_matches('#');
        u32::from_str_radix(&h[..6], 16).unwrap_or_else(|_| panic!("{v}"))
    }

    fn contrast_ratio(a: u32, b: u32) -> f64 {
        fn lum(c: u32) -> f64 {
            let ch = |s: u32| {
                let v = ((c >> s) & 255) as f64 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
        }
        (lum(a).max(lum(b)) + 0.05) / (lum(a).min(lum(b)) + 0.05)
    }

    #[test]
    fn sodium_voltage_and_phosphor_set_every_colour_darkmatter_sets_each_as_valid_hex() {
        let keys = |name: &str| -> Vec<String> {
            let v: serde_json::Value = serde_json::from_str(THEMES.iter().find(|(n, _)| *n == name).unwrap().1).unwrap();
            v["colors"].as_object().unwrap().keys().cloned().collect()
        };
        let want = keys("darkmatter");
        for name in ["sodium", "voltage", "phosphor"] {
            assert_eq!(keys(name), want, "{name}: the same colours as darkmatter");
            let v: serde_json::Value = serde_json::from_str(THEMES.iter().find(|(n, _)| *n == name).unwrap().1).unwrap();
            assert!(v["cursor"].is_string(), "{name}: a cursor colour");
            let hex6 = |s: &str| s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit());
            for k in ["background", "foreground", "selection", "cursor"] {
                assert!(hex6(v[k].as_str().unwrap()), "{name}.{k}");
            }
            let ansi = v["ansi"].as_array().unwrap();
            assert_eq!(ansi.len(), 16, "{name}");
            assert!(ansi.iter().all(|c| hex6(c.as_str().unwrap())), "{name}: ansi");
            for (k, c) in v["colors"].as_object().unwrap() {
                let s = c.as_str().unwrap();
                assert!(hex6(s) || (s.len() == 9 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())), "{name}.colors.{k} = {s}");
                assert!(parse_hex(s).is_some(), "{name}.colors.{k}");
            }
            // A theme name never shadows a preset, and is not taken twice.
            assert!(preset(name).is_none(), "{name}");
            assert_eq!(THEMES.iter().filter(|(n, _)| *n == name).count(), 1, "{name}");
        }
    }

    #[test]
    fn the_new_themes_keep_muted_and_dim_text_readable_on_every_panel_and_buttons_readable() {
        for name in ["sodium", "voltage", "phosphor"] {
            let (_, t) = shipped(name);
            let c = |k: &str| hex_rgb(t.get(k).unwrap_or_else(|| panic!("{name}: no {k}")));
            for panel in ["background", "raised", "popover", "chrome", "input"] {
                assert!(contrast_ratio(c("foreground"), c(panel)) >= 7.0, "{name}: foreground on {panel}");
                assert!(contrast_ratio(c("muted"), c(panel)) >= 4.5, "{name}: muted on {panel}");
                assert!(contrast_ratio(c("dim"), c(panel)) >= 4.5, "{name}: dim on {panel}");
            }
            // A hovered row still reads.
            assert!(contrast_ratio(c("muted"), c("hover")) >= 4.5, "{name}: muted on hover");
            assert!(contrast_ratio(c("dim"), c("hover")) >= 3.0, "{name}: dim on hover");
            assert!(contrast_ratio(c("accent_foreground"), c("accent")) >= 4.5, "{name}: accent button text");
            assert!(contrast_ratio(c("solid_foreground"), c("solid")) >= 4.5, "{name}: solid button text");
            assert!(contrast_ratio(c("blocked"), c("background")) >= 3.0, "{name}: blocked");
            // The cursor shows on the background; selected text still reads.
            let (p, _) = shipped(name);
            assert!(contrast_ratio(p.cursor.unwrap(), p.background) >= 3.0, "{name}: cursor");
            assert!(contrast_ratio(p.foreground, p.selection) >= 4.5, "{name}: text on the selection");
            assert_ne!(p.selection, p.background, "{name}: a selection shows");
        }
    }

    /// Runs the unit test `name` again in a child process with its own app home (`H0X_ADE_HOME`):
    /// `palette()` reads `<home>/themes`. True in the child; false in the parent once the child passed.
    fn in_own_theme_home(name: &str) -> bool {
        const CHILD: &str = "H0X_TEST_SETTINGS_OWN_HOME";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let home = std::env::temp_dir().join(format!("h0x-ade-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let test = format!("settings::tests::{name}");
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.as_str(), "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .env("H0X_ADE_HOME", &home)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&home);
        let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success() && log.contains("1 passed"), "{log}");
        false
    }

    // A shipped theme whose file is missing shows the built-in copy. A file that is there is the person's: if it is
    // damaged the problem is reported (Settings::problems) instead of quietly showing the built-in copy, which would
    // hide their edit and look as if it had worked.
    #[test]
    fn a_missing_shipped_theme_file_falls_back_but_a_damaged_one_is_reported() {
        if !in_own_theme_home("a_missing_shipped_theme_file_falls_back_but_a_damaged_one_is_reported") {
            return;
        }
        let home = crate::mods::app_dir();
        let themes = home.join("themes");
        let _ = std::fs::remove_dir_all(&themes);
        // Missing (no themes folder at all): every shipped theme still resolves to its built-in palette.
        for (name, text) in THEMES {
            let (p, o) = palette(name).unwrap_or_else(|e| panic!("{name}: {e}"));
            let (want_p, want_o) = parse_theme_file(name, text).unwrap();
            assert_eq!(resolve(&p, &o), resolve(&want_p, &want_o), "{name}");
        }
        assert!(palette("no-such-theme").is_err());
        assert!(palette("").is_err());
        assert!(palette("../sodium").is_err(), "a path is not a theme name");
        // Damaged files of shipped themes: reported, not replaced by the built-in copy.
        std::fs::create_dir_all(&themes).unwrap();
        for (name, text) in [("sodium", "{not json"), ("voltage", ""), ("phosphor", r##"{"background":"#zzzzzz","foreground":"#ffffff","selection":"#000000","ansi":[]}"##)] {
            std::fs::write(themes.join(format!("{name}.json")), text).unwrap();
            let err = palette(name).err().unwrap_or_else(|| panic!("{name}: a damaged file is reported"));
            assert!(err.contains(name), "{name}: {err}");
        }
        // A file that can't be read as text is just as damaged as one that doesn't parse.
        std::fs::write(themes.join("darkmatter.json"), [0xff_u8, 0xfe, 0x7b, 0x00]).unwrap();
        assert!(palette("darkmatter").is_err(), "an unreadable darkmatter.json is reported, not silently replaced");
        // A person's valid edit wins over the built-in copy.
        let mine = THEMES.iter().find(|(n, _)| *n == "sodium").unwrap().1.replacen("\"#000000\"", "\"#010203\"", 1);
        std::fs::write(themes.join("sodium.json"), &mine).unwrap();
        assert_eq!(palette("sodium").unwrap().0.background, 0x010203);
        // The problem reaches the settings' problem list when the theme is chosen.
        let person: Person = serde_json::from_str(r#"{"theme":"voltage"}"#).unwrap();
        let s = Settings::compose(&person, &crate::layout::Look::default(), true);
        assert!(s.problems().iter().any(|p| p.contains("voltage")), "{:?}", s.problems());
    }

    #[test]
    fn a_theme_name_with_a_path_in_it_is_an_unknown_theme() {
        if !in_own_theme_home("a_theme_name_with_a_path_in_it_is_an_unknown_theme") {
            return;
        }
        let home = crate::mods::app_dir();
        let themes = home.join("themes");
        std::fs::create_dir_all(themes.join("sub")).unwrap();
        let text = THEMES.iter().find(|(n, _)| *n == "sodium").unwrap().1.replacen("\"#000000\"", "\"#010203\"", 1);
        // Good theme files everywhere the names below could lead to.
        for file in ["mine", "my theme.v2", "th\u{e9}me-\u{65e5}", ".dot", "a..b", "..", "sub/x", "../outside"] {
            std::fs::write(themes.join(format!("{file}.json")), &text).unwrap();
        }
        for name in ["mine", "my theme.v2", "th\u{e9}me-\u{65e5}", ".dot"] {
            assert_eq!(palette(name).unwrap_or_else(|e| panic!("{e}")).0.background, 0x010203, "{name}");
        }
        assert!(palette("sodium").is_ok() && palette(PRESETS[0]).is_ok());
        let absolute = home.join("outside").to_str().unwrap().to_owned();
        for name in [
            absolute.as_str(), "../outside", r"..\outside", "sub/x", r"sub\x", "./mine", r".\mine", "mine/", "/mine", r"\mine", "sub/../mine", "a..b", "..",
            "C:mine", r"C:\mine", r"\\server\share\mine", "mine:stream", ":", "/", r"\",
        ] {
            let err = palette(name).err().unwrap_or_else(|| panic!("{name}: loaded"));
            assert!(err.starts_with(&format!("theme {name:?} is not one of ")), "{name}: {err}");
        }
        // The list of themes holds the names that load.
        let listed: Vec<String> = self::themes().into_iter().map(|(n, _)| n).collect();
        assert!(listed.iter().any(|n| n == "mine") && !listed.iter().any(|n| n.contains("..")), "{listed:?}");
    }

    #[test]
    fn a_theme_loads_whatever_its_wave_is_and_only_five_colours_are_used_in_their_order() {
        let text = THEMES.iter().find(|(n, _)| *n == "sodium").unwrap().1;
        let mut file: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(file.get("wave").is_none(), "sodium has none of its own");
        let mut with = |wave: Option<serde_json::Value>| {
            match wave {
                Some(wave) => { file["wave"] = wave; }
                None => { file.as_object_mut().unwrap().remove("wave"); }
            }
            let (p, o) = parse_theme_file("sodium", &file.to_string()).unwrap_or_else(|e| panic!("{e}"));
            resolve(&p, &o)
        };
        let plain = with(None);
        assert!(!plain.keys().any(|k| k.starts_with("wave")), "all bars in the accent colour");
        let five = ["#010203", "#ff0000", "#00FF00", "#0000ff", "#fefefe"];
        let mut bad = vec![
            serde_json::Value::Null, "".into(), "#010203".into(), 5.into(), true.into(), serde_json::json!({}), serde_json::json!({"wave1": "#010203"}),
            serde_json::json!([]), five[..1].into(), five[..4].into(), [five.as_slice(), &["#010203"]].concat().into(), serde_json::json!([five]),
        ];
        // One of the five is no colour, wherever it is.
        for at in 0..5 {
            for odd in [serde_json::Value::Null, 0x010203.into(), "".into(), "red".into(), "#12345".into(), "#1234567".into(), "#gggggg".into(), serde_json::json!(["#010203"])] {
                let mut wave = serde_json::json!(five);
                wave[at] = odd;
                bad.push(wave);
            }
        }
        for wave in bad {
            assert_eq!(with(Some(wave.clone())), plain, "{wave}");
        }
        let mut waved = with(Some(five.into()));
        for (n, colour) in five.iter().enumerate() {
            assert_eq!(waved.remove(&format!("wave{}", n + 1)).as_deref(), Some(*colour));
        }
        assert_eq!(waved, plain, "nothing else changes");
    }

    #[test]
    fn every_shipped_theme_has_a_wave_of_five_distinct_colours_or_of_its_accent() {
        for (name, text) in THEMES {
            let (_, theme) = shipped(name);
            let wave: Vec<_> = theme.iter().filter(|(k, _)| k.starts_with("wave")).map(|(k, v)| (k.as_str(), parse_hex(v).unwrap())).collect();
            // A `wave` that was left out for a mistake in it would go unseen.
            assert_eq!(wave.is_empty(), !text.contains("\"wave\""), "{name}");
            if wave.is_empty() {
                assert!(parse_hex(&theme["accent"]).is_some(), "{name}");
                continue;
            }
            assert_eq!(wave.iter().map(|(k, _)| *k).collect::<Vec<_>>(), ["wave1", "wave2", "wave3", "wave4", "wave5"], "{name}");
            for (n, (_, colour)) in wave.iter().enumerate() {
                assert!(wave[..n].iter().all(|(_, other)| other != colour), "{name}: wave{} is there twice", n + 1);
            }
        }
    }

    #[test]
    fn only_a_theme_file_that_is_the_shipped_one_without_its_wave_gets_the_wave() {
        let root = std::env::temp_dir().join(format!("h0x-ade-theme-wave-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Both line endings, whichever this checkout has: they are no edit.
        let endings: &[(&str, fn(&str) -> String)] = &[("LF", |text| text.replace("\r\n", "\n")), ("CRLF", |text| text.replace("\r\n", "\n").replace('\n', "\r\n"))];
        let (mut waved, mut previous) = (0, 0);
        for ((name, text), (built, embed), (there, ending)) in THEMES.iter().flat_map(move |theme| endings.iter().flat_map(move |e| endings.iter().map(move |f| (theme, e, f)))) {
            let case = |what: &str| format!("{name}: {what}; {built} in the app, {there} on disk");
            let path = root.join(format!("{name}.json"));
            // As it is in the app, and as on disk: the same one, and the one from before the wave.
            let (current, same) = (embed(text), ending(text));
            let before: String = same.split_inclusive('\n').filter(|line| !line.contains("\"wave\"")).collect();
            assert_eq!(current == same, built == there, "{}", case("the endings differ"));
            let install = |found: &[u8]| {
                std::fs::write(&path, found).unwrap();
                install_theme(&path, name, &current);
                std::fs::read(&path).unwrap()
            };
            let _ = std::fs::remove_file(&path);
            install_theme(&path, name, &current);
            assert_eq!(std::fs::read(&path).unwrap(), current.as_bytes(), "{}", case("there was none"));
            assert_eq!(install(same.as_bytes()), same.as_bytes(), "{}", case("the current one"));
            if before != same {
                waved += 1;
                assert_eq!(install(before.as_bytes()), current.as_bytes(), "{}", case("from before the wave"));
            }
            for (_, old) in PREVIOUS_THEMES.iter().filter(|(n, _)| n == name) {
                previous += 1;
                assert_eq!(install(ending(old).as_bytes()), current.as_bytes(), "{}", case("a previous one"));
            }

            let end = ending("\n");
            let other = ending(THEMES.iter().find(|(n, _)| n != name).unwrap().1);
            let mut not_text = before.clone().into_bytes();
            not_text.push(0xff);
            let mut theirs: Vec<(&str, Vec<u8>)> = vec![
                ("one colour edited", before.replacen("\"background\": \"#", "\"background\": \" #", 1).into()),
                ("a space at the end", format!("{before} ").into()),
                ("a line at the end", format!("{before}{end}").into()),
                ("no line end at the end", before.trim_end().into()),
                ("two spaces for one", before.replacen(": ", ":  ", 1).into()),
                ("a BOM", format!("\u{feff}{before}").into()),
                ("cut off", before[..before.len() / 2].into()),
                ("broken", "{not json".into()),
                ("empty", Vec::new()),
                ("not text", not_text),
                ("another theme under this name", other.into()),
            ];
            if before != same {
                theirs.push(("another wave", same.replacen("\"wave\": [\"#", "\"wave\": [\"#000000\", \"#", 1).into()));
                theirs.push(("an empty wave", before.replacen(&format!("{{{end}"), &format!("{{{end}  \"wave\": [],{end}"), 1).into()));
            }
            // It is no edit unless more than the line endings differs.
            let plain = |bytes: &[u8]| String::from_utf8_lossy(bytes).replace("\r\n", "\n");
            for (what, found) in theirs {
                assert_ne!(plain(&found), plain(before.as_bytes()), "{}", case(what));
                assert_ne!(plain(&found), plain(same.as_bytes()), "{}", case(what));
                assert_eq!(install(&found), found, "{}", case(what));
            }
        }
        // Each in the four ways.
        assert!(waved >= 4 && waved % 4 == 0, "some theme has a wave: {waved}");
        assert_eq!(previous, 4 * PREVIOUS_THEMES.len());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_change_writes_only_its_own_keys_and_keeps_everything_else_in_the_file() {
        if !in_own_theme_home("a_change_writes_only_its_own_keys_and_keeps_everything_else_in_the_file") {
            return;
        }
        let saved = || std::fs::read_to_string(path()).unwrap();
        std::fs::write(path(), r#"{"zoom":1.1,"sounds":{"enabled":true},"mods":{"a":{"hash":"1","allow":true}}}"#).unwrap();
        let from = load_person().unwrap();
        // Meanwhile someone edits the file: other settings, one that can't be used, and keys of a newer version.
        let edited = r#"{"zoom":1.1,"font_size":17.5,"scrollback_lines":"many","sounds":{"enabled":true,"done":"C:\\sounds\\ü ding.wav","volume":0.30},"voice":{"enabled":false,"shortcut":7,"later":[1,1.0]},"mods":{"a":{"hash":"1","allow":true},"b":{"hash":"2","allow":false,"by":"hand"}},"future":{"big":18446744073709551615,"whole":1.0,"deep":{"x":null}}}"#;
        std::fs::write(path(), format!("\u{feff}{edited}")).unwrap();
        let mut to = from.clone();
        to.sounds.enabled = false;
        to.voice.enabled = true;
        to.theme = Some(serde_json::from_str(r#""sodium""#).unwrap());
        to.mods.insert("c".into(), ModChoice { hash: "3".into(), allow: true });
        write_changes(&from, &to).unwrap();
        let mut want: serde_json::Value = serde_json::from_str(edited).unwrap();
        want["sounds"]["enabled"] = false.into();
        want["voice"]["enabled"] = true.into();
        want["theme"] = "sodium".into();
        want["mods"]["c"] = serde_json::json!({"hash": "3", "allow": true});
        assert_eq!(serde_json::from_str::<serde_json::Value>(&saved()).unwrap(), want);
        for number in ["17.5", "18446744073709551615", "\"whole\": 1.0"] {
            assert!(saved().contains(number), "{number}: {}", saved());
        }
        assert!(saved().contains("\"zoom\": 1.1") && !saved().contains("1.10"), "{}", saved());
        // Back to what the file never says: the key goes, the hand-made ones stay.
        write_changes(&to, &from).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&saved()).unwrap(), serde_json::from_str::<serde_json::Value>(edited).unwrap());
        // Nothing changed here: nothing changes there.
        write_changes(&to, &to).unwrap();
        assert_eq!(serde_json::from_str::<serde_json::Value>(&saved()).unwrap(), serde_json::from_str::<serde_json::Value>(edited).unwrap());
        // The one that can't be used gives way only to its own change.
        let mut lines = from.clone();
        lines.scrollback_lines = SCROLLBACK_MAX;
        write_changes(&from, &lines).unwrap();
        assert_eq!(load_person().unwrap().scrollback_lines, SCROLLBACK_MAX);
    }

    #[test]
    fn a_settings_file_with_a_mistake_or_that_cannot_be_read_is_never_written_over() {
        if !in_own_theme_home("a_settings_file_with_a_mistake_or_that_cannot_be_read_is_never_written_over") {
            return;
        }
        let (from, to) = (Person::default(), Person { zoom: 1.5, ..Default::default() });
        for bad in [&b"{\"zoom\":1.2,"[..], b"{\"zoom\":1.2} x", b"{\"zoom\":1.2,\"zoom\":1.3}", b"[]", b"null", b"7", b"{\"font\":\"\xff\"}", &[0; 40]] {
            std::fs::write(path(), bad).unwrap();
            let why = write_changes(&from, &to).unwrap_err().to_string();
            assert!(why.contains("settings.json"), "{why}");
            assert!(write_person(&to).is_err());
            assert_eq!(std::fs::read(path()).unwrap(), bad);
        }
        std::fs::write(path(), r#"{"zoom":1.2}"#).unwrap();
        {
            let _held = crate::persist::Held::unreadable(&path());
            assert!(load_person().is_err());
            assert!(write_changes(&from, &to).is_err() && write_person(&to).is_err());
        }
        assert_eq!(std::fs::read_to_string(path()).unwrap(), r#"{"zoom":1.2}"#);
        std::fs::remove_file(path()).unwrap();
        std::fs::create_dir_all(path().join("inside")).unwrap();
        assert!(load_person().is_err() && write_changes(&from, &to).is_err());
        assert!(path().join("inside").is_dir());
    }

    #[test]
    fn a_blank_or_missing_settings_file_gets_all_the_settings() {
        if !in_own_theme_home("a_blank_or_missing_settings_file_gets_all_the_settings") {
            return;
        }
        // What was last known is not in the file any more, so all of it is written, not only the change.
        let from = Person { zoom: 1.25, font_size: Some(15.0), ..Default::default() };
        let to = Person { font: Some("Mono".into()), ..from.clone() };
        for blank in ["", " \r\n\t\r\n"] {
            std::fs::write(path(), blank).unwrap();
            write_changes(&from, &to).unwrap();
            assert_eq!(load_person().unwrap(), to, "{blank:?}");
        }
        std::fs::remove_file(path()).unwrap();
        write_changes(&from, &to).unwrap();
        assert_eq!(load_person().unwrap(), to);
    }

    #[test]
    fn a_change_by_hand_and_one_in_the_app_both_count_and_the_app_s_wins_on_the_same_key() {
        let person = |text: &str| parse_person(text).unwrap();
        let from = person(r#"{"zoom":1.0,"font_size":14,"sounds":{"enabled":true,"done":"a.wav"}}"#);
        let theirs = person(r#"{"zoom":1.4,"font_size":18,"sounds":{"enabled":true,"done":"b.wav"},"theme":"sodium"}"#);
        let to = person(r#"{"zoom":1.2,"font_size":14,"sounds":{"enabled":false,"done":"a.wav"}}"#);
        let both = person(r#"{"zoom":1.2,"font_size":18,"sounds":{"enabled":false,"done":"b.wav"},"theme":"sodium"}"#);
        assert_eq!(with_changes(&theirs, &from, &to), both);
        assert_eq!(with_changes(&theirs, &from, &from), theirs, "no change in the app");
        assert_eq!(with_changes(&from, &from, &to), to, "no change by hand");
        // Taken away here, changed there on another key.
        let without = Person { font_size: None, ..from.clone() };
        assert_eq!(with_changes(&theirs, &from, &without), Person { font_size: None, ..theirs.clone() });
    }

    #[test]
    fn an_edited_copy_of_each_earlier_theme_text_stays() {
        let root = std::env::temp_dir().join(format!("h0x-ade-theme-edited-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(PREVIOUS_THEMES.iter().filter(|(n, _)| *n == "win98").count(), 2);
        for (name, previous) in PREVIOUS_THEMES {
            let current = THEMES.iter().find(|(n, _)| n == name).unwrap().1;
            let path = root.join(format!("{name}.json"));
            let colour = previous.find("\"#").unwrap() + 2;
            for edited in [
                format!("{}123456{}", &previous[..colour], &previous[colour + 6..]),
                previous.replacen("\"background\"", "\"background\" ", 1),
                format!("{previous}\n"),
                previous[..previous.len() - 3].to_owned(),
            ] {
                assert_ne!(&edited, previous);
                std::fs::write(&path, &edited).unwrap();
                install_theme(&path, name, current);
                assert_eq!(std::fs::read_to_string(&path).unwrap(), edited, "{name}");
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_terminal_background_is_the_themes_own_or_the_panels() {
        let file = |colour: serde_json::Value| {
            let mut file: serde_json::Value = serde_json::from_str(THEMES.iter().find(|(n, _)| *n == "win98").unwrap().1).unwrap();
            match colour {
                serde_json::Value::Null => file["colors"].as_object_mut().unwrap().remove("terminal_background"),
                colour => file["colors"].as_object_mut().unwrap().insert("terminal_background".into(), colour),
            };
            parse_theme_file("win98", &file.to_string()).map(|(p, o)| resolve(&p, &o))
        };
        let own = file("#102030".into()).unwrap();
        assert_eq!((own["terminal_background"].as_str(), own["background"].as_str()), ("#102030", "#ffffff"), "the panels keep theirs");
        let none = file(serde_json::Value::Null).unwrap();
        assert_eq!(none["terminal_background"], none["background"]);
        for bad in ["", "black", "#fff", "#12345g", "#1234567"] {
            let error = file(bad.into()).unwrap_err();
            assert!(error.contains("colors.terminal_background"), "{bad:?}: {error}");
        }
        assert!(file(5.into()).is_err());
        for (name, theme) in PRESETS.iter().map(|n| (*n, resolve(preset(n).unwrap(), &BTreeMap::new()))) {
            assert_eq!(theme["terminal_background"], theme["background"], "{name}");
        }
        // What the terminals are painted with, and that their text can be read on it.
        let (_, win98) = shipped("win98");
        assert_eq!(win98["terminal_background"], "#000000");
        assert!(contrast_ratio(hex_rgb(&win98["terminal_foreground"]), 0) >= 7.0);
        assert!(contrast_ratio(hex_rgb(&win98["foreground"]), hex_rgb(&win98["background"])) >= 7.0);
    }
}
