//! HyperOx's view of a core terminal: libghostty-vt fed with the relayed bytes,
//! read back as frames to draw, and asked to encode keys and mouse input.

use ghostty_sys::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl From<GhosttyColorRgb> for Rgb {
    fn from(c: GhosttyColorRgb) -> Self {
        Rgb(c.r, c.g, c.b)
    }
}

impl Rgb {
    /// WCAG relative luminance.
    fn luminance(self) -> f32 {
        let ch = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(self.0) + 0.7152 * ch(self.1) + 0.0722 * ch(self.2)
    }
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (x, y) = (a.luminance(), b.luminance());
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// Ghostty's graphics ranges retain intentional low contrast, as do our sprites.
fn preserves_graphics_color(text: &str) -> bool {
    crate::sprites::is_sprite(text)
        || text.chars().next().is_some_and(|c| matches!(c as u32,
            0x2500..=0x259f | 0xe0b0..=0xe0d7 | 0x1fb00..=0x1fbff | 0x1cc00..=0x1cebf))
}

/// `fg`, or near-white / near-black when it would vanish into `bg`.
fn readable(fg: Rgb, bg: Rgb, minimum: f32) -> Rgb {
    if minimum <= 1.0 || contrast(fg, bg) >= minimum {
        return fg;
    }
    let (light, dark) = (Rgb(0xf2, 0xf2, 0xf4), Rgb(0x1b, 0x1b, 0x1e));
    if contrast(light, bg) >= contrast(dark, bg) { light } else { dark }
}

#[derive(Clone, PartialEq)]
pub struct Theme {
    pub fg: Rgb,
    pub bg: Rgb,
    pub cursor: Rgb,
    pub selection_bg: Rgb,
    pub palette16: [Rgb; 16],
    pub minimum_contrast: f32,
}

/// The terminal colors from settings.json's theme.
pub fn theme() -> Theme {
    use crate::settings::rgb;
    let t = crate::settings::theme();
    let get = |k: &str| rgb(t.get(k).map(String::as_str).unwrap_or("#ff00ff"));
    let mut palette16 = [Rgb::default(); 16];
    for (i, c) in palette16.iter_mut().enumerate() {
        *c = get(&format!("ansi{i}"));
    }
    Theme { fg: get("terminal_foreground"), bg: get("terminal_background"), cursor: get("cursor"), selection_bg: get("selection"), palette16, minimum_contrast: crate::settings::get().minimum_contrast }
}

/// Whether output wipes or swaps the screen: erase display (`ESC[2J`, `ESC[3J`: `cls`, `clear`),
/// a full reset (`ESC c`), or the alternate screen on or off (`ESC[?1049h`, `?1047`, `?47`).
pub fn erases_screen(bytes: &[u8]) -> bool {
    let mut from = 0;
    while let Some(at) = bytes[from..].iter().position(|b| *b == 0x1b).map(|p| from + p) {
        match bytes.get(at + 1) {
            Some(b'c') => return true,
            Some(b'[') => {
                let body = &bytes[at + 2..];
                if let Some(end) = body.iter().position(|b| (0x40..=0x7e).contains(b)) {
                    match (&body[..end], body[end]) {
                        (b"2" | b"3", b'J') | (b"?1049" | b"?1047" | b"?47", b'h' | b'l') => return true,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        from = at + 1;
    }
    false
}

#[derive(Clone, Default, PartialEq)]
pub struct Cell {
    /// Empty for blank cells and for the tail half of a wide character.
    pub text: String,
    pub fg: Rgb,
    pub bg: Option<Rgb>,
    pub bold: bool,
    pub italic: bool,
    pub faint: bool,
    pub underline: Option<Underline>,
    /// The underline's own color (SGR 58); `None` draws it in the text's color.
    pub underline_color: Option<Rgb>,
    pub strike: bool,
    pub wide: bool,
}

/// How a cell is underlined (SGR 4, 4:1 to 4:5, 21).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Underline {
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
    Hollow,
}

#[derive(Clone, Copy)]
pub struct Cursor {
    pub x: u16,
    pub y: u16,
    pub shape: CursorShape,
    pub color: Rgb,
}

pub struct Frame {
    /// A row that didn't change since the last frame is the same `Rc`.
    pub rows: Vec<Rc<Vec<Cell>>>,
    /// Every row changed (output scrolled, a resize, new colors): none is kept.
    pub all: bool,
    pub cursor: Option<Cursor>,
    /// The cursor's cell even when the program hides it (agents draw their
    /// own): where input methods put their candidate window.
    pub cursor_cell: Option<(u16, u16)>,
    pub bg: Rgb,
    /// Search highlights on the current viewport, already converted from
    /// Ghostty's short-lived grid references into cell coordinates.
    pub search_spans: Vec<SearchSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchSpan {
    pub row: u16,
    pub start: u16,
    pub end: u16,
    pub selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchProgress {
    pub total: usize,
    /// Zero-based index in Ghostty's newest-to-oldest ordering.
    pub selected: Option<usize>,
    pub complete: bool,
}

impl Default for SearchProgress {
    fn default() -> Self {
        Self { total: 0, selected: None, complete: true }
    }
}

/// Holds what the terminal's callbacks write into; boxed so its address is stable.
struct Shared {
    state: GhosttyRenderState,
    size: GhosttySizeReportSize,
    held_since: Option<Instant>,
    title_changed: bool,
    /// Replies the terminal writes back to the program (e.g. kitty graphics acks).
    replies: Vec<u8>,
    clipboard_write: bool,
    clipboard: [Option<String>; 2],
}

/// One kitty graphics image on screen, in cells of the viewport.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub image: u32,
    /// Changes whenever the image's pixels do (cache key).
    pub generation: u64,
    pub col: i32,
    pub row: i32,
    pub width: u32,
    pub height: u32,
    pub source: [u32; 4],
    pub offset: [u32; 2],
    /// Placeholder geometry uses integer cells; the view may use fractional cells.
    pub cell_pixels: Option<[u32; 2]>,
    pub z: i32,
}

impl Placement {
    pub fn pixel_geometry(&self, cell_width: f32, cell_height: f32) -> [f32; 4] {
        let [sx, sy] = self.cell_pixels.map_or([1.0, 1.0], |[w, h]| [cell_width / w as f32, cell_height / h as f32]);
        [
            self.col as f32 * cell_width + self.offset[0] as f32 * sx,
            self.row as f32 * cell_height + self.offset[1] as f32 * sy,
            self.width as f32 * sx,
            self.height as f32 * sy,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KittyVirtualPlacementSpec {
    image_id: u32,
    placement_id: u32,
    columns: u32,
    rows: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KittyVirtualCell {
    x: u16,
    y: u16,
    image_id_low: u32,
    image_id_high: Option<u32>,
    placement_id: u32,
    row: Option<u32>,
    col: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KittyVirtualRun {
    x: u16,
    y: u16,
    image_id_low: u32,
    image_id_high: Option<u32>,
    placement_id: u32,
    row: u32,
    col: u32,
    width: u32,
}

static KITTY_PLACEHOLDER_DIACRITICS: OnceLock<HashMap<u32, u32>> = OnceLock::new();

fn kitty_virtual_cell(x: u16, y: u16, grid_ref: &GhosttyGridRef) -> Option<KittyVirtualCell> {
    let mut graphemes = vec![0u32; 4];
    let mut len = 0;
    let mut style = GhosttyStyle { size: std::mem::size_of::<GhosttyStyle>(), ..Default::default() };
    unsafe {
        let result = ghostty_grid_ref_graphemes(grid_ref, graphemes.as_mut_ptr(), graphemes.len(), &mut len);
        if result == GHOSTTY_OUT_OF_SPACE {
            graphemes.resize(len, 0);
            if ghostty_grid_ref_graphemes(grid_ref, graphemes.as_mut_ptr(), graphemes.len(), &mut len) != GHOSTTY_SUCCESS {
                return None;
            }
        } else if result != GHOSTTY_SUCCESS {
            return None;
        }
        if len == 0 || graphemes[0] != 0x10eeee {
            return None;
        }
        if ghostty_grid_ref_style(grid_ref, &mut style) != GHOSTTY_SUCCESS {
            return None;
        }
    }
    graphemes.truncate(len);
    Some(KittyVirtualCell {
        x,
        y,
        image_id_low: kitty_placeholder_color_to_id(style.fg_color),
        image_id_high: graphemes.get(3).and_then(|c| kitty_placeholder_diacritic_index(*c)).filter(|high| *high <= 255),
        placement_id: kitty_placeholder_color_to_id(style.underline_color),
        row: graphemes.get(1).and_then(|c| kitty_placeholder_diacritic_index(*c)),
        col: graphemes.get(2).and_then(|c| kitty_placeholder_diacritic_index(*c)),
    })
}

fn kitty_placeholder_color_to_id(color: GhosttyStyleColor) -> u32 {
    unsafe {
        match color.tag {
            GHOSTTY_STYLE_COLOR_PALETTE => u32::from(color.value.palette),
            GHOSTTY_STYLE_COLOR_RGB => {
                let rgb = color.value.rgb;
                (u32::from(rgb.r) << 16) | (u32::from(rgb.g) << 8) | u32::from(rgb.b)
            }
            _ => 0,
        }
    }
}

fn kitty_virtual_placement_geometry(
    run: KittyVirtualRun,
    spec: KittyVirtualPlacementSpec,
    image_width: u32,
    image_height: u32,
    cell_width: u32,
    cell_height: u32,
    generation: u64,
) -> Option<Placement> {
    if image_width == 0 || image_height == 0 {
        return None;
    }
    let cols = if spec.columns == 0 { image_width.div_ceil(cell_width) } else { spec.columns };
    let rows = if spec.rows == 0 { image_height.div_ceil(cell_height) } else { spec.rows };
    if run.col >= cols || run.row >= rows {
        return None;
    }
    let (grid_width, grid_height) = (f64::from(cols) * f64::from(cell_width), f64::from(rows) * f64::from(cell_height));
    let scale = (grid_width / f64::from(image_width)).min(grid_height / f64::from(image_height));
    let (image_left, image_top) = ((grid_width - f64::from(image_width) * scale) / 2.0, (grid_height - f64::from(image_height) * scale) / 2.0);
    let (left, top) = (f64::from(run.col) * f64::from(cell_width), f64::from(run.row) * f64::from(cell_height));
    let (right, bottom) = (f64::from((run.col + run.width).min(cols)) * f64::from(cell_width), top + f64::from(cell_height));
    let (x0, y0) = (left.max(image_left), top.max(image_top));
    let (x1, y1) = (right.min(image_left + f64::from(image_width) * scale), bottom.min(image_top + f64::from(image_height) * scale));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let sx0 = (((x0 - image_left) / scale).round() as u32).min(image_width - 1);
    let sy0 = (((y0 - image_top) / scale).round() as u32).min(image_height - 1);
    let sx1 = (((x1 - image_left) / scale).round() as u32).clamp(sx0 + 1, image_width);
    let sy1 = (((y1 - image_top) / scale).round() as u32).clamp(sy0 + 1, image_height);
    // Round shared edges, not slice lengths, so neighboring runs meet exactly.
    let width = (x1.round() - x0.round()) as u32;
    let height = (y1.round() - y0.round()) as u32;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Placement {
        image: spec.image_id,
        generation,
        col: i32::from(run.x),
        row: i32::from(run.y),
        width,
        height,
        source: [sx0, sy0, sx1 - sx0, sy1 - sy0],
        offset: [(x0.round() - left) as u32, (y0.round() - top) as u32],
        cell_pixels: Some([cell_width, cell_height]),
        // Ghostty gives placeholder images a fixed layer, ignoring the virtual placement's z.
        z: -1,
    })
}

fn kitty_placeholder_diacritic_index(codepoint: u32) -> Option<u32> {
    let map = KITTY_PLACEHOLDER_DIACRITICS.get_or_init(|| {
        // Reuse Ghostty's vendored table so HyperOx decodes the same placeholder
        // row/column diacritics that libghostty accepts.
        let source =
            include_str!("../vendor/ghostty/src/terminal/kitty/graphics_unicode.zig");
        let mut map = HashMap::new();
        let mut in_table = false;
        for line in source.lines() {
            let line = line.trim();
            if line.starts_with("const diacritics:") {
                in_table = true;
                continue;
            }
            if !in_table {
                continue;
            }
            if line == "};" {
                break;
            }
            let Some(hex) = line
                .strip_prefix("0x")
                .and_then(|value| value.strip_suffix(','))
            else {
                continue;
            };
            if let Ok(value) = u32::from_str_radix(hex, 16) {
                map.insert(value, map.len() as u32);
            }
        }
        map
    });
    map.get(&codepoint).copied()
}


impl KittyVirtualRun {
    fn from_cell(cell: KittyVirtualCell) -> Self {
        Self {
            x: cell.x,
            y: cell.y,
            image_id_low: cell.image_id_low,
            image_id_high: cell.image_id_high,
            placement_id: cell.placement_id,
            row: cell.row.unwrap_or(0),
            col: cell.col.unwrap_or(0),
            width: 1,
        }
    }

    fn append(&mut self, cell: KittyVirtualCell) -> bool {
        if self.image_id_low != cell.image_id_low
            || self.placement_id != cell.placement_id
            || cell.row.is_some_and(|row| row != self.row)
            || cell.col.is_some_and(|col| col != self.col + self.width)
            || cell
                .image_id_high
                .is_some_and(|high| Some(high) != self.image_id_high)
        {
            return false;
        }
        self.width += 1;
        true
    }

    fn image_id(self) -> u32 {
        self.image_id_low | (self.image_id_high.unwrap_or(0) << 24)
    }

}

unsafe extern "C" fn on_write_pty(_t: GhosttyTerminal, userdata: *mut c_void, data: *const u8, len: usize) {
    let shared = unsafe { &mut *(userdata as *mut Shared) };
    if !data.is_null() && len > 0 {
        shared.replies.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
    }
}

const MAX_CLIPBOARD_BYTES: usize = 1 << 20;

unsafe extern "C" fn on_clipboard_write(_t: GhosttyTerminal, userdata: *mut c_void, request: *const GhosttyClipboardWrite) {
    let shared = unsafe { &mut *(userdata as *mut Shared) };
    let request = unsafe { &*request };
    if !shared.clipboard_write || request.size < std::mem::size_of::<GhosttyClipboardWrite>() {
        return;
    }
    let slot = match request.location {
        GHOSTTY_CLIPBOARD_LOCATION_STANDARD => 0,
        GHOSTTY_CLIPBOARD_LOCATION_PRIMARY if cfg!(target_os = "linux") => 1,
        _ => return,
    };
    let text = if request.contents_len == 0 {
        ""
    } else {
        if request.contents_len != 1 || request.contents.is_null() {
            return;
        }
        let content = unsafe { &*request.contents };
        if content.mime.ptr.is_null() || content.data.len > MAX_CLIPBOARD_BYTES {
            return;
        }
        let mime = unsafe { std::slice::from_raw_parts(content.mime.ptr, content.mime.len) };
        if mime != b"text/plain" {
            return;
        }
        let bytes = if content.data.len == 0 {
            &[][..]
        } else if content.data.ptr.is_null() {
            return;
        } else {
            unsafe { std::slice::from_raw_parts(content.data.ptr, content.data.len) }
        };
        let Ok(text) = std::str::from_utf8(bytes) else { return };
        text
    };
    // Keep only the last write per destination, bounding a whole output batch.
    shared.clipboard[slot] = Some(text.to_owned());
    if let Some(reply) = request.reply {
        let result = GhosttyClipboardWriteReply {
            size: std::mem::size_of::<GhosttyClipboardWriteReply>(),
            result: GHOSTTY_CLIPBOARD_WRITE_RESULT_SUCCESS,
            remember: false,
        };
        unsafe { reply(request, &result) };
    }
}

/// Kitty image storage per terminal, in bytes.
const IMAGE_STORAGE_LIMIT: u64 = 128 << 20;
const MAX_PNG_SIDE: u32 = 10_000;

/// PNG decoding for kitty graphics (libghostty-vt leaves it to the embedder).
unsafe extern "C" fn decode_png(_ud: *mut c_void, alloc: *const GhosttyAllocator, data: *const u8, len: usize, out: *mut GhosttySysImage) -> bool {
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    let mut decoder = png::Decoder::new(bytes);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA);
    let Ok(mut reader) = decoder.read_info() else { return false };
    let (width, height) = reader.info().size();
    let decoded = u64::from(width).checked_mul(u64::from(height)).and_then(|pixels| pixels.checked_mul(4));
    if width > MAX_PNG_SIDE || height > MAX_PNG_SIDE || decoded.is_none_or(|bytes| bytes > IMAGE_STORAGE_LIMIT) {
        return false;
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let Ok(info) = reader.next_frame(&mut buf) else { return false };
    let (w, h) = (info.width, info.height);
    let rgba: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => buf[..info.buffer_size()].to_vec(),
        png::ColorType::GrayscaleAlpha => buf[..info.buffer_size()].chunks(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Rgb => buf[..info.buffer_size()].chunks(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::Grayscale => buf[..info.buffer_size()].iter().flat_map(|g| [*g, *g, *g, 255]).collect(),
        _ => return false,
    };
    let ptr = unsafe { ghostty_alloc(alloc, rgba.len()) };
    if ptr.is_null() {
        return false;
    }
    unsafe {
        std::ptr::copy_nonoverlapping(rgba.as_ptr(), ptr, rgba.len());
        *out = GhosttySysImage { width: w, height: h, data: ptr, data_len: rgba.len() };
    }
    true
}

fn install_png_decoder() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let f: GhosttySysDecodePngFn = Some(decode_png);
        ghostty_sys_set(GHOSTTY_SYS_OPT_DECODE_PNG, std::mem::transmute::<GhosttySysDecodePngFn, *const c_void>(f));
    });
}

/// A selection made with the keys: from where the program's cursor stood to where it stands
/// now, on that one row.
struct KeySelection {
    col: u16,
    /// Counted from the top of the scrollback.
    row: u32,
    /// The row's text then: once it differs, nothing says the cells are still what was typed.
    line: String,
    /// Arrows sent, left negative: what taking the text out will need.
    presses: i32,
    /// What is highlighted, its spaces kept.
    text: Option<String>,
    /// Characters highlighted, left negative. None while the cursor or the row is not where the
    /// selection began: a redraw read in two parts, or the end of it.
    shown: Option<i32>,
    /// The highlight takes in blank cells, which say nothing of how many presses they are.
    blank: bool,
}

pub struct Vt {
    term: GhosttyTerminal,
    /// Created lazily when a find bar opens; each terminal owns its own search.
    search: Option<GhosttySearch>,
    search_active: bool,
    search_progress: SearchProgress,
    search_spans: Vec<SearchSpan>,
    shared: Box<Shared>,
    rows_it: GhosttyRenderStateRowIterator,
    cells: GhosttyRenderStateRowCells,
    keys: GhosttyKeyEncoder,
    key_event: GhosttyKeyEvent,
    mouse: GhosttyMouseEncoder,
    mouse_event: GhosttyMouseEvent,
    last_mouse_report: Vec<u8>,
    keyed: Option<KeySelection>,
    pub cols: u16,
    pub rows: u16,
    theme: Theme,
    /// The built-in 256-color palette, which the theme's 16 colors override.
    base_palette: [GhosttyColorRgb; 256],
    /// Ghostty's own click/double-click/triple-click/drag selection logic.
    gesture: GhosttySelectionGesture,
    press: GhosttySelectionGestureEvent,
    drag: GhosttySelectionGestureEvent,
    release: GhosttySelectionGestureEvent,
    /// The cursor, the kitty images and the colors as last drawn: changes to
    /// them don't mark the render state dirty.
    drawn: (CursorKey, u64, u64),
    /// The rows read last frame by libghostty's row id, with their selection:
    /// one that isn't dirty is the same row and isn't read again.
    seen: HashMap<[u64; 2], (Rc<Vec<Cell>>, Option<(u16, u16)>)>,
    /// The width and colors they were read with: a change reads every row.
    seen_with: (u16, u64),
    placements_cache: RefCell<Option<Vec<Placement>>>,
    /// Whether the program wants win32 key events (Ghostty doesn't track it).
    pub win32: crate::win32_keys::Win32Input,
}

/// What of the cursor a frame shows: (on screen, x, y, visible, style).
type CursorKey = (bool, u16, u16, bool, i32);

/// Where a link shows: (viewport row, first column, last column) per row.
pub type Spans = Vec<(u16, u16, u16)>;

/// A character of link text and the cell it shows in.
#[derive(Clone)]
pub struct Spot {
    /// The screen row; the viewport row in `visible_lines`.
    pub y: u32,
    pub x: u16,
    pub width: u16,
    pub byte: usize,
    pub uri: Option<String>,
    /// Nothing was written to the cell: never printed on, or a tab went over it.
    pub blank: bool,
}

/// A line on screen, its wrapped rows joined. A NUL at an end of `text` says the word
/// there goes on out of view.
pub struct Line {
    pub text: String,
    pub spots: Vec<Spot>,
}

/// A screen row's text, where each character shows, and whether the
/// terminal wrapped it onto the next.
struct Row {
    text: String,
    spots: Vec<Spot>,
    wraps: bool,
}

/// The text of `rows` and where each character shows. Where a row doesn't
/// wrap, it loses its trailing blanks and the next row its leading ones, so
/// a path a program broke across them reads whole.
fn link_text(rows: &[Row]) -> (String, Vec<Spot>) {
    let mut text = String::new();
    let mut spots = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let blank = |s: &Spot| row.text[s.byte..].starts_with(' ');
        let start = if i > 0 && !rows[i - 1].wraps { row.spots.iter().position(|s| !blank(s)).unwrap_or(row.spots.len()) } else { 0 };
        let end = if i + 1 < rows.len() && !row.wraps { row.spots.iter().rposition(|s| !blank(s)).map_or(0, |e| e + 1) } else { row.spots.len() };
        if start >= end {
            continue;
        }
        let from = row.spots[start].byte;
        let to = row.spots.get(end).map_or(row.text.len(), |s| s.byte);
        let base = text.len();
        text.push_str(&row.text[from..to]);
        spots.extend(row.spots[start..end].iter().map(|s| Spot { byte: base + s.byte - from, ..s.clone() }));
    }
    (text, spots)
}

impl Row {
    /// Whether the row runs on into the next: the terminal wrapped it, or it
    /// reaches the right edge, where a program breaks a line too long to fit.
    fn full(&self, cols: u16) -> bool {
        // Cells a program may leave blank at the edge of its own width.
        const EDGE: u16 = 4;
        self.wraps || self.spots.iter().rev().find(|s| !self.text[s.byte..].starts_with(' ')).is_some_and(|s| s.x + s.width + EDGE >= cols)
    }
}

/// The run of text without whitespace at byte `at`; empty on whitespace.
fn word_range(text: &str, at: usize) -> std::ops::Range<usize> {
    if text[at..].starts_with(char::is_whitespace) {
        return at..at;
    }
    let start = text[..at].rfind(char::is_whitespace).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let end = text[at..].find(char::is_whitespace).map_or(text.len(), |i| at + i);
    start..end
}

/// A link found in the terminal: what it says, and where it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkHit {
    pub target: String,
    pub spans: Spans,
}

fn hyperlink_uri(r: &GhosttyGridRef) -> Option<String> {
    let mut len = 0usize;
    let mut buf = vec![0u8; 512];
    let mut res = unsafe { ghostty_grid_ref_hyperlink_uri(r, buf.as_mut_ptr(), buf.len(), &mut len) };
    if res == GHOSTTY_OUT_OF_SPACE {
        buf.resize(len, 0);
        res = unsafe { ghostty_grid_ref_hyperlink_uri(r, buf.as_mut_ptr(), buf.len(), &mut len) };
    }
    (res == GHOSTTY_SUCCESS && len > 0).then(|| String::from_utf8_lossy(&buf[..len]).into_owned())
}

fn is_wide(r: &GhosttyGridRef) -> bool {
    let mut cell: GhosttyCell = Default::default();
    let mut wide: GhosttyCellWide = GHOSTTY_CELL_WIDE_NARROW;
    let read = unsafe {
        ghostty_grid_ref_cell(r, &mut cell) == GHOSTTY_SUCCESS
            && ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &mut wide as *mut _ as *mut c_void) == GHOSTTY_SUCCESS
    };
    read && wide == GHOSTTY_CELL_WIDE_WIDE
}

#[derive(Clone, Copy)]
pub enum Select {
    Press,
    Drag,
    Release,
}

fn ok(r: GhosttyResult, what: &str) {
    assert!(r == GHOSTTY_SUCCESS, "{what} failed: {r}");
}

unsafe extern "C" fn on_render_hold(_t: GhosttyTerminal, userdata: *mut c_void, held: bool) {
    let shared = unsafe { &mut *(userdata as *mut Shared) };
    if held {
        // Capture the finished frame the program wants on screen before it redraws.
        unsafe { ghostty_render_state_update(shared.state, _t) };
        shared.held_since = Some(Instant::now());
    } else {
        shared.held_since = None;
    }
}

unsafe extern "C" fn on_size(_t: GhosttyTerminal, userdata: *mut c_void, out: *mut GhosttySizeReportSize) -> bool {
    let shared = unsafe { &*(userdata as *const Shared) };
    if shared.size.cell_width == 0 || shared.size.cell_height == 0 {
        return false;
    }
    unsafe { *out = shared.size };
    true
}

unsafe extern "C" fn on_title(_t: GhosttyTerminal, userdata: *mut c_void) {
    let shared = unsafe { &mut *(userdata as *mut Shared) };
    shared.title_changed = true;
}

const SYNC_OUTPUT: GhosttyMode = 2026;
/// On from the start, as in Ghostty: VS16 makes ✍️ two cells wide and in color.
const GRAPHEME_CLUSTER: GhosttyMode = 2027;
const BRACKETED_PASTE: GhosttyMode = 2004;
const MAX_HOLD: Duration = Duration::from_millis(1000);
// Bound memory per terminal at 1000 bytes per scrollback line (10,000 lines = 10 MB);
// wide or heavily styled rows may hit this first.
const SCROLLBACK_BYTES_PER_LINE: usize = 1000;
/// Units per pixel for selection gestures (see `select`).
const SUBPIXEL: f32 = 64.0;

impl Vt {
    pub fn new(cols: u16, rows: u16) -> Vt {
        unsafe {
            let mut term = std::ptr::null_mut();
            ok(ghostty_terminal_new(std::ptr::null(), &mut term, cols.max(1), rows.max(1)), "terminal_new");
            let cluster = GhosttyTerminalModeConfig { mode: GRAPHEME_CLUSTER, value: true };
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_MODE_DEFAULT, &cluster as *const _ as *const c_void);
            let mut state = std::ptr::null_mut();
            ok(ghostty_render_state_new(std::ptr::null(), &mut state), "render_state_new");
            let mut rows_it = std::ptr::null_mut();
            ok(ghostty_render_state_row_iterator_new(std::ptr::null(), &mut rows_it), "row_iterator_new");
            let mut cells = std::ptr::null_mut();
            ok(ghostty_render_state_row_cells_new(std::ptr::null(), &mut cells), "row_cells_new");
            let mut keys = std::ptr::null_mut();
            ok(ghostty_key_encoder_new(std::ptr::null(), &mut keys), "key_encoder_new");
            let mut key_event = std::ptr::null_mut();
            ok(ghostty_key_event_new(std::ptr::null(), &mut key_event), "key_event_new");
            let mut mouse = std::ptr::null_mut();
            ok(ghostty_mouse_encoder_new(std::ptr::null(), &mut mouse), "mouse_encoder_new");
            let mut mouse_event = std::ptr::null_mut();
            ok(ghostty_mouse_event_new(std::ptr::null(), &mut mouse_event), "mouse_event_new");

            install_png_decoder();
            let mut shared = Box::new(Shared { state, size: GhosttySizeReportSize { rows: rows.max(1), columns: cols.max(1), cell_width: 0, cell_height: 0 }, held_since: None, title_changed: false, replies: Vec::new(), clipboard_write: false, clipboard: [None, None] });
            let ud = &mut *shared as *mut Shared as *const c_void;
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_USERDATA, ud);
            let hold: GhosttyTerminalRenderHoldFn = Some(on_render_hold);
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_RENDER_HOLD, std::mem::transmute(hold));
            let title: GhosttyTerminalTitleChangedFn = Some(on_title);
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_TITLE_CHANGED, std::mem::transmute(title));
            let size: GhosttyTerminalSizeFn = Some(on_size);
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SIZE, std::mem::transmute(size));
            let write: GhosttyTerminalWritePtyFn = Some(on_write_pty);
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_WRITE_PTY, std::mem::transmute(write));
            let clipboard: GhosttyTerminalClipboardWriteFn = Some(on_clipboard_write);
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE, std::mem::transmute::<GhosttyTerminalClipboardWriteFn, *const c_void>(clipboard));
            let max_clipboard: usize = MAX_CLIPBOARD_BYTES;
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_CLIPBOARD_WRITE_MAX_BYTES, &max_clipboard as *const _ as *const c_void);
            // No read callback: programs can never read the local clipboard.
            ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_KITTY_IMAGE_STORAGE_LIMIT, &IMAGE_STORAGE_LIMIT as *const _ as *const c_void);

            ghostty_render_state_update(state, term);
            let mut colors = GhosttyRenderStateColors { size: std::mem::size_of::<GhosttyRenderStateColors>(), ..Default::default() };
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_COLORS, &mut colors as *mut _ as *mut c_void);

            let scrollback_lines = crate::settings::get().scrollback_lines as usize;
            let scrollback_bytes = scrollback_lines * SCROLLBACK_BYTES_PER_LINE;
            ok(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &scrollback_bytes as *const _ as *const c_void), "scrollback_max_bytes");
            ok(ghostty_terminal_set(term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_LINES, &scrollback_lines as *const _ as *const c_void), "scrollback_max_lines");

            let mut gesture = std::ptr::null_mut();
            ok(ghostty_selection_gesture_new(std::ptr::null(), &mut gesture), "selection_gesture_new");
            let ev = |t| {
                let mut e = std::ptr::null_mut();
                ok(ghostty_selection_gesture_event_new(std::ptr::null(), &mut e, t), "gesture_event_new");
                e
            };
            let (press, drag, release) = (
                ev(GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_PRESS),
                ev(GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_DRAG),
                ev(GHOSTTY_SELECTION_GESTURE_EVENT_TYPE_RELEASE),
            );
            let mut vt = Vt {
                term,
                search: None,
                search_active: false,
                search_progress: SearchProgress::default(),
                search_spans: Vec::new(),
                shared,
                rows_it,
                cells,
                keys,
                key_event,
                mouse,
                last_mouse_report: Vec::new(),
                keyed: None,
                mouse_event,
                cols,
                rows,
                theme: theme(),
                base_palette: colors.palette,
                gesture,
                press,
                drag,
                release,
                drawn: Default::default(),
                seen: HashMap::new(),
                seen_with: (0, 0),
                placements_cache: RefCell::new(None),
                win32: Default::default(),
            };
            vt.apply_theme();
            vt
        }
    }

    /// Switches colors live (settings.json changed).
    pub fn set_theme(&mut self, theme: Theme) {
        if self.theme != theme {
            self.theme = theme;
            self.apply_theme();
            // Rows carry the theme's own colors too (the selection's).
            self.seen.clear();
        }
    }

    fn apply_theme(&mut self) {
        let c = |rgb: Rgb| GhosttyColorRgb { r: rgb.0, g: rgb.1, b: rgb.2 };
        let t = &self.theme;
        let (fg, bg, cur) = (c(t.fg), c(t.bg), c(t.cursor));
        let mut palette = self.base_palette;
        for (i, rgb) in t.palette16.iter().enumerate() {
            palette[i] = c(*rgb);
        }
        unsafe {
            ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_COLOR_FOREGROUND, &fg as *const _ as *const c_void);
            ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_COLOR_BACKGROUND, &bg as *const _ as *const c_void);
            ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_COLOR_CURSOR, &cur as *const _ as *const c_void);
            ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_COLOR_PALETTE, &palette as *const _ as *const c_void);
        }
    }


    /// What the terminal wants to say back to the program since the last call.
    pub fn take_replies(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.shared.replies)
    }

    /// Visible kitty graphics placements, bottom layer first.
    pub fn placements(&self) -> Vec<Placement> {
        if let Some(placements) = self.placements_cache.borrow().as_ref() {
            return placements.clone();
        }
        let mut out = Vec::new();
        unsafe {
            let mut g: GhosttyKittyGraphics = std::ptr::null_mut();
            if ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &mut g as *mut _ as *mut c_void) != GHOSTTY_SUCCESS || g.is_null() {
                return out;
            }
            let mut it: GhosttyKittyGraphicsPlacementIterator = std::ptr::null_mut();
            if ghostty_kitty_graphics_placement_iterator_new(std::ptr::null(), &mut it) != GHOSTTY_SUCCESS {
                return out;
            }
            let mut specs = Vec::new();
            if ghostty_kitty_graphics_get(g, GHOSTTY_KITTY_GRAPHICS_DATA_PLACEMENT_ITERATOR, &mut it as *mut _ as *mut c_void) == GHOSTTY_SUCCESS {
                while ghostty_kitty_graphics_placement_next(it) {
                    let (mut id, mut z, mut virt) = (0u32, 0i32, false);
                    ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IMAGE_ID, &mut id as *mut _ as *mut c_void);
                    ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_Z, &mut z as *mut _ as *mut c_void);
                    ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_IS_VIRTUAL, &mut virt as *mut _ as *mut c_void);
                    let img = ghostty_kitty_graphics_image(g, id);
                    if virt {
                        let (mut placement_id, mut columns, mut rows) = (0u32, 0u32, 0u32);
                        ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_PLACEMENT_ID, &mut placement_id as *mut _ as *mut c_void);
                        ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_COLUMNS, &mut columns as *mut _ as *mut c_void);
                        ghostty_kitty_graphics_placement_get(it, GHOSTTY_KITTY_GRAPHICS_PLACEMENT_DATA_ROWS, &mut rows as *mut _ as *mut c_void);
                        specs.push(KittyVirtualPlacementSpec { image_id: id, placement_id, columns, rows });
                        continue;
                    }
                    if img.is_null() {
                        continue;
                    }
                    let mut info = GhosttyKittyGraphicsPlacementRenderInfo { size: std::mem::size_of::<GhosttyKittyGraphicsPlacementRenderInfo>(), ..Default::default() };
                    if ghostty_kitty_graphics_placement_render_info(it, img, self.term, &mut info) != GHOSTTY_SUCCESS || !info.viewport_visible {
                        continue;
                    }
                    let mut generation = 0u64;
                    ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_GENERATION, &mut generation as *mut _ as *mut c_void);
                    out.push(Placement {
                        image: id,
                        generation,
                        col: info.viewport_col,
                        row: info.viewport_row,
                        width: info.pixel_width,
                        height: info.pixel_height,
                        source: [info.source_x, info.source_y, info.source_width, info.source_height],
                        offset: [0, 0],
                        cell_pixels: None,
                        z,
                    });
                }
            }
            ghostty_kitty_graphics_placement_iterator_free(it);
            out.extend(self.kitty_virtual_image_placements(g, &specs));
        }
        out.sort_by_key(|p| p.z);
        *self.placements_cache.borrow_mut() = Some(out.clone());
        out
    }

    fn kitty_virtual_image_placements(&self, graphics: GhosttyKittyGraphics, specs: &[KittyVirtualPlacementSpec]) -> Vec<Placement> {
        if specs.is_empty() {
            return Vec::new();
        }
        let (mut width, mut height) = (0u32, 0u32);
        unsafe {
            ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_WIDTH_PX, &mut width as *mut _ as *mut c_void);
            ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_HEIGHT_PX, &mut height as *mut _ as *mut c_void);
        }
        let cell_width = (width / u32::from(self.cols.max(1))).max(1);
        let cell_height = (height / u32::from(self.rows.max(1))).max(1);
        let mut runs = Vec::new();
        for y in 0..self.rows {
            let Some(first) = self.grid_ref(GHOSTTY_POINT_TAG_VIEWPORT, 0, u32::from(y)) else { continue };
            let mut row = GhosttyRow::default();
            let mut placeholders = false;
            unsafe {
                ghostty_grid_ref_row(&first, &mut row);
                ghostty_row_get(row, GHOSTTY_ROW_DATA_KITTY_VIRTUAL_PLACEHOLDER, &mut placeholders as *mut _ as *mut c_void);
            }
            if !placeholders {
                continue;
            }
            let mut current: Option<KittyVirtualRun> = None;
            for x in 0..self.cols {
                let cell = self.grid_ref(GHOSTTY_POINT_TAG_VIEWPORT, x, u32::from(y))
                    .and_then(|grid_ref| kitty_virtual_cell(x, y, &grid_ref));
                match cell {
                    Some(cell) => {
                        if let Some(run) = current.as_mut() {
                            if run.append(cell) {
                                continue;
                            }
                            runs.push(*run);
                        }
                        current = Some(KittyVirtualRun::from_cell(cell));
                    }
                    None => {
                        if let Some(run) = current.take() {
                            runs.push(run);
                        }
                    }
                }
            }
            if let Some(run) = current {
                runs.push(run);
            }
        }
        let mut placements = Vec::new();
        for run in runs {
            let id = run.image_id();
            let Some(spec) = specs.iter().find(|spec| spec.image_id == id
                && (run.placement_id == 0 || spec.placement_id == run.placement_id)) else { continue };
            let image = unsafe { ghostty_kitty_graphics_image(graphics, id) };
            if image.is_null() {
                continue;
            }
            let (mut image_width, mut image_height, mut generation) = (0u32, 0u32, 0u64);
            unsafe {
                ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_WIDTH, &mut image_width as *mut _ as *mut c_void);
                ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_HEIGHT, &mut image_height as *mut _ as *mut c_void);
                ghostty_kitty_graphics_image_get(image, GHOSTTY_KITTY_IMAGE_DATA_GENERATION, &mut generation as *mut _ as *mut c_void);
            }
            let Some(placement) = kitty_virtual_placement_geometry(run, *spec, image_width, image_height, cell_width, cell_height, generation) else { continue };

            // Extend the slice ending right above with the same source columns: one
            // sprite per image, as sprites meeting at a row edge show seams.
            let bottom = |p: &Placement| i64::from(p.row) * i64::from(cell_height) + i64::from(p.offset[1]) + i64::from(p.height);
            let top = i64::from(placement.row) * i64::from(cell_height) + i64::from(placement.offset[1]);
            let above = placements.iter_mut().find(|p: &&mut Placement| (p.image, p.generation, p.col, p.width, p.offset[0], p.cell_pixels)
                    == (placement.image, placement.generation, placement.col, placement.width, placement.offset[0], placement.cell_pixels)
                && (p.source[0], p.source[2], p.source[1] + p.source[3]) == (placement.source[0], placement.source[2], placement.source[1])
                && bottom(p) == top);
            match above {
                Some(p) => {
                    p.height += placement.height;
                    p.source[3] += placement.source[3];
                }
                None => placements.push(placement),
            }
        }
        placements
    }

    /// An image's pixels as BGRA (what GPUI uploads), cropped to `source`.
    pub fn image_bgra(&self, id: u32, source: [u32; 4]) -> Option<(u32, u32, Vec<u8>)> {
        unsafe {
            let mut g: GhosttyKittyGraphics = std::ptr::null_mut();
            ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &mut g as *mut _ as *mut c_void);
            let img = (!g.is_null()).then(|| ghostty_kitty_graphics_image(g, id)).filter(|i| !i.is_null())?;
            let (mut w, mut h, mut fmt) = (0u32, 0u32, GHOSTTY_KITTY_IMAGE_FORMAT_RGBA);
            let (mut ptr, mut len): (*const u8, usize) = (std::ptr::null(), 0);
            ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_WIDTH, &mut w as *mut _ as *mut c_void);
            ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_HEIGHT, &mut h as *mut _ as *mut c_void);
            ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_FORMAT, &mut fmt as *mut _ as *mut c_void);
            if ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_DATA_PTR, &mut ptr as *mut _ as *mut c_void) != GHOSTTY_SUCCESS || ptr.is_null() {
                return None;
            }
            ghostty_kitty_graphics_image_get(img, GHOSTTY_KITTY_IMAGE_DATA_DATA_LEN, &mut len as *mut _ as *mut c_void);
            let px = std::slice::from_raw_parts(ptr, len);
            let bpp = match fmt {
                GHOSTTY_KITTY_IMAGE_FORMAT_RGB => 3,
                GHOSTTY_KITTY_IMAGE_FORMAT_GRAY_ALPHA => 2,
                GHOSTTY_KITTY_IMAGE_FORMAT_GRAY => 1,
                _ => 4,
            };
            let [sx, sy, sw, sh] = source;
            let (sw, sh) = (sw.min(w.saturating_sub(sx)), sh.min(h.saturating_sub(sy)));
            if sw == 0 || sh == 0 {
                return None;
            }
            let mut out = Vec::with_capacity((sw * sh * 4) as usize);
            for y in sy..sy + sh {
                for x in sx..sx + sw {
                    let i = ((y * w + x) as usize) * bpp;
                    let p = px.get(i..i + bpp)?;
                    let (r, g, b, a) = match bpp {
                        4 => (p[0], p[1], p[2], p[3]),
                        3 => (p[0], p[1], p[2], 255),
                        2 => (p[0], p[0], p[0], p[1]),
                        _ => (p[0], p[0], p[0], 255),
                    };
                    out.extend_from_slice(&[b, g, r, a]);
                }
            }
            Some((sw, sh, out))
        }
    }

    /// Feeds one mouse step of a selection gesture (cell + pixel position in the grid).
    /// Applies the resulting selection; a plain click clears it.
    pub fn select(&mut self, step: Select, col: u16, row: u16, x: f32, y: f32, cell_w: f32, height: f32) {
        self.keyed = None;
        unsafe {
            let mut r = GhosttyGridRef { size: std::mem::size_of::<GhosttyGridRef>(), ..Default::default() };
            let mut p = GhosttyPoint { tag: GHOSTTY_POINT_TAG_VIEWPORT, ..Default::default() };
            p.value.coordinate = GhosttyPointCoordinate { x: col.min(self.cols.saturating_sub(1)), y: row.min(self.rows.saturating_sub(1)) as u32 };
            if ghostty_terminal_grid_ref(self.term, p, &mut r) != GHOSTTY_SUCCESS {
                return;
            }
            // Ghostty takes the cell width as a whole number: at zoom a cell is
            // 9.75 px, and 9 put "the middle of a cell" in the wrong place, so
            // the highlight jumped between cells while dragging. Positions and
            // geometry go in 1/64 px, where the width stays exact.
            let pos = GhosttySurfacePosition { x: (x * SUBPIXEL) as f64, y: (y * SUBPIXEL) as f64 };
            let e = match step {
                Select::Press => self.press,
                Select::Drag => self.drag,
                Select::Release => self.release,
            };
            ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REF, &r as *const _ as *const c_void);
            ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_POSITION, &pos as *const _ as *const c_void);
            match step {
                Select::Press => {
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
                    ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_TIME_NS, &now as *const _ as *const c_void);
                    // GPUI doesn't expose the platform's double-click interval.
                    let interval = 500_000_000u64;
                    let distance = f64::from(4.0 * SUBPIXEL);
                    ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_INTERVAL_NS, &interval as *const _ as *const c_void);
                    ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_REPEAT_DISTANCE, &distance as *const _ as *const c_void);
                }
                Select::Drag => {
                    let g = GhosttySelectionGestureGeometry {
                        columns: self.cols as u32,
                        cell_width: (cell_w.max(1.0) * SUBPIXEL).round() as u32,
                        padding_left: 0,
                        screen_height: (height.max(1.0) * SUBPIXEL).round() as u32,
                    };
                    ghostty_selection_gesture_event_set(e, GHOSTTY_SELECTION_GESTURE_EVENT_OPT_GEOMETRY, &g as *const _ as *const c_void);
                }
                Select::Release => {}
            }
            let mut sel = GhosttySelection { size: std::mem::size_of::<GhosttySelection>(), ..Default::default() };
            match ghostty_selection_gesture_event(self.gesture, self.term, e, &mut sel) {
                GHOSTTY_SUCCESS => {
                    ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_SELECTION, &sel as *const _ as *const c_void);
                }
                _ if matches!(step, Select::Press) => {
                    ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_SELECTION, std::ptr::null());
                }
                _ => {}
            }
        }
    }

    /// The selected text, if anything is selected.
    pub fn selection_text(&self) -> Option<String> {
        // Not the formatter: it drops trailing spaces, which the keys selected on purpose.
        if let Some(keyed) = &self.keyed {
            return keyed.text.clone();
        }
        unsafe {
            let opts = GhosttyTerminalSelectionFormatOptions {
                size: std::mem::size_of::<GhosttyTerminalSelectionFormatOptions>(),
                emit: GHOSTTY_FORMATTER_FORMAT_PLAIN,
                unwrap: true,
                trim: true,
                ..Default::default()
            };
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len = 0usize;
            if ghostty_terminal_selection_format_alloc(self.term, std::ptr::null(), opts, &mut ptr, &mut len) != GHOSTTY_SUCCESS {
                return None;
            }
            if ptr.is_null() {
                return None;
            }
            let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned();
            ghostty_free(std::ptr::null(), ptr, len);
            (!text.is_empty()).then_some(text)
        }
    }

    fn grid_ref(&self, tag: GhosttyPointTag, x: u16, y: u32) -> Option<GhosttyGridRef> {
        let mut r = GhosttyGridRef { size: std::mem::size_of::<GhosttyGridRef>(), ..Default::default() };
        let mut p = GhosttyPoint { tag, ..Default::default() };
        p.value.coordinate = GhosttyPointCoordinate { x, y };
        (unsafe { ghostty_terminal_grid_ref(self.term, p, &mut r) } == GHOSTTY_SUCCESS).then_some(r)
    }

    /// The screen row the viewport starts at (rows count from the top of the scrollback).
    fn viewport_top(&self) -> Option<u32> {
        unsafe {
            let r = self.grid_ref(GHOSTTY_POINT_TAG_VIEWPORT, 0, 0)?;
            let mut p = GhosttyPointCoordinate::default();
            (ghostty_terminal_point_from_grid_ref(self.term, &r, GHOSTTY_POINT_TAG_SCREEN, &mut p) == GHOSTTY_SUCCESS).then_some(p.y)
        }
    }

    /// The text of a viewport row, a blank cell as a space and a wide character as one.
    pub fn row_text(&self, row: u16) -> Option<String> {
        if row >= self.rows {
            return None;
        }
        self.link_row(self.viewport_top()? + row as u32).map(|r| r.text)
    }

    /// Whether viewport row `row` is soft-wrapped onto the next one.
    pub fn row_wraps(&self, row: u16) -> bool {
        row < self.rows && self.viewport_top().is_some_and(|top| self.wraps(top + row as u32))
    }

    /// The whole line (rows the terminal wrapped, joined, the last one without trailing blanks)
    /// that viewport row `row` belongs to, and the viewport row it ends on. None for a line with
    /// concealed text (SGR 8): it would be copied without being seen.
    pub fn logical_line(&self, row: u16) -> Option<(String, u16)> {
        if row >= self.rows {
            return None;
        }
        let top = self.viewport_top()?;
        let y = top + row as u32;
        // A line longer than this many rows isn't one worth following.
        const REACH: u32 = 32;
        let mut first = y;
        while first > 0 && y - first < REACH && self.wraps(first - 1) {
            first -= 1;
        }
        let bottom = top + self.rows as u32 - 1;
        let mut last = y;
        while last < bottom && last - y < REACH && self.wraps(last) {
            last += 1;
        }
        let mut text = String::new();
        for r in first..=last {
            if self.concealed(r) {
                return None;
            }
            let part = self.link_row(r)?.text;
            text.push_str(if r < last { &part } else { part.trim_end() });
        }
        Some((text, (last - top) as u16))
    }

    /// The lines in view, only their visible rows. A line with concealed text is left out.
    pub fn visible_lines(&self) -> Vec<Line> {
        let Some(top) = self.viewport_top() else { return Vec::new() };
        let end = top + self.rows as u32;
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        let mut concealed = false;
        for y in top..end {
            let Some(row) = self.link_row(y) else { break };
            concealed |= self.concealed(y);
            let wraps = row.wraps;
            rows.push(row);
            if wraps && y + 1 < end {
                continue;
            }
            if !concealed {
                let (mut text, mut spots) = link_text(&rows);
                spots.iter_mut().for_each(|s| s.y -= top);
                let first = y + 1 - rows.len() as u32;
                let above = first > 0 && self.wraps(first - 1) && self.link_row(first - 1).is_some_and(|r| !r.text.ends_with(' '));
                if above && !text.starts_with(' ') {
                    text.insert(0, '\0');
                    spots.iter_mut().for_each(|s| s.byte += 1);
                }
                if wraps && !text.ends_with(' ') && self.link_row(y + 1).is_some_and(|r| !r.text.starts_with(' ')) {
                    text.push('\0');
                }
                lines.push(Line { text, spots });
            }
            rows.clear();
            concealed = false;
        }
        lines
    }

    fn concealed(&self, y: u32) -> bool {
        let Some(mut r) = self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, 0, y) else { return false };
        (0..self.cols).any(|x| {
            r.x = x;
            let mut style = GhosttyStyle { size: std::mem::size_of::<GhosttyStyle>(), ..Default::default() };
            unsafe { ghostty_grid_ref_style(&r, &mut style) == GHOSTTY_SUCCESS && style.invisible }
        })
    }

    /// The link at a viewport cell: a link the program marked (OSC 8), or a
    /// URL or path in the text. Follows lines the terminal wrapped, also into
    /// rows scrolled out of view. Then tries the lines around joined, their
    /// indentation dropped: programs like Claude Code break long paths onto
    /// new lines themselves. `find` is told when its text holds lines joined; a
    /// link found there wins when it's longer.
    pub fn link_at(&self, col: u16, row: u16, mut find: impl FnMut(&str, usize, bool) -> Option<std::ops::Range<usize>>) -> Option<LinkHit> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        // Screen rows count from the top of the scrollback; the viewport starts at `top`.
        let top = self.viewport_top()?;
        let hovered = top + row as u32;
        // A URL longer than this many rows isn't one worth finding.
        const REACH: u32 = 32;
        let mut first = hovered;
        while first > 0 && hovered - first < REACH && self.wraps(first - 1) {
            first -= 1;
        }
        let mut last = hovered;
        while last - hovered < REACH && self.wraps(last) && self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, 0, last + 1).is_some() {
            last += 1;
        }
        let mut rows: Vec<Row> = (first..=last).map_while(|y| self.link_row(y)).collect();
        let (text, spots) = link_text(&rows);
        let at = spots.iter().position(|s| s.y == hovered && s.x <= col && col < s.x + s.width)?;
        let hit = self.link_in(&text, &spots, top, at, &mut find, false);
        if spots[at].uri.is_some() {
            return hit;
        }

        // Lines a program broke itself, joined: only across rows that reach
        // the right edge, and only where the hovered word runs into one.
        const BROKEN: u32 = 4;
        let word = word_range(&text, spots[at].byte);
        let mut above = Vec::new();
        if text[..word.start].trim().is_empty() {
            for y in (first.saturating_sub(BROKEN)..first).rev() {
                match self.link_row(y) {
                    Some(row) if row.full(self.cols) => above.push(row),
                    _ => break,
                }
            }
        }
        let mut below = Vec::new();
        if text[word.end..].trim().is_empty() && rows.last().is_some_and(|row| row.full(self.cols)) {
            for y in last + 1..=last + BROKEN {
                let Some(row) = self.link_row(y) else { break };
                let full = row.full(self.cols);
                below.push(row);
                if !full {
                    break;
                }
            }
        }
        let (group, up_most, down_most) = (rows.len(), above.len(), below.len());
        rows.splice(0..0, above.into_iter().rev());
        rows.extend(below);
        // Fewest rows first; the longest link wins, so a break next to a
        // slash doesn't stop at the folder before it. A join that leaves the
        // hovered word as it was can't find anything new.
        let mut tried = vec![text[word].to_owned()];
        let mut best: Option<(LinkHit, String, Vec<Spot>, usize)> = None;
        // Whether `find` last saw the link we'd return: it may keep what it saw.
        let mut fresh = true;
        for joined in 1..=up_most + down_most {
            for up in joined.saturating_sub(down_most)..=joined.min(up_most) {
                let start = up_most - up;
                let (text, spots) = link_text(&rows[start..start + group + joined]);
                let Some(at) = spots.iter().position(|s| s.y == hovered && s.x <= col && col < s.x + s.width) else { continue };
                let word = &text[word_range(&text, spots[at].byte)];
                if tried.iter().any(|t| t == word) {
                    continue;
                }
                tried.push(word.to_owned());
                let Some(found) = self.link_in(&text, &spots, top, at, &mut find, true) else { continue };
                let longest = best.as_ref().map(|b| &b.0).or(hit.as_ref()).map_or(0, |h| h.target.len());
                fresh = found.target.len() > longest;
                if fresh {
                    best = Some((found, text, spots, at));
                }
            }
        }
        match best {
            Some((found, ..)) if fresh => Some(found),
            Some((_, text, spots, at)) => self.link_in(&text, &spots, top, at, &mut find, true),
            None if fresh => hit,
            None => self.link_in(&text, &spots, top, at, &mut find, false),
        }
    }

    /// Whether the terminal wrapped screen row `y` onto the next.
    fn wraps(&self, y: u32) -> bool {
        unsafe {
            let Some(r) = self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, 0, y) else { return false };
            let mut line: GhosttyRow = Default::default();
            let mut wrap = false;
            ghostty_grid_ref_row(&r, &mut line) == GHOSTTY_SUCCESS
                && ghostty_row_get(line, GHOSTTY_ROW_DATA_WRAP, &mut wrap as *mut _ as *mut c_void) == GHOSTTY_SUCCESS
                && wrap
        }
    }

    /// The text of screen row `y` and where each character shows.
    fn link_row(&self, y: u32) -> Option<Row> {
        let mut r = self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, 0, y)?;
        let mut text = String::new();
        let mut spots: Vec<Spot> = Vec::new();
        for x in 0..self.cols {
            r.x = x;
            let (wide, linked) = unsafe {
                let mut cell: GhosttyCell = Default::default();
                ghostty_grid_ref_cell(&r, &mut cell);
                let mut wide: GhosttyCellWide = GHOSTTY_CELL_WIDE_NARROW;
                ghostty_cell_get(cell, GHOSTTY_CELL_DATA_WIDE, &mut wide as *mut _ as *mut c_void);
                let mut linked = false;
                ghostty_cell_get(cell, GHOSTTY_CELL_DATA_HAS_HYPERLINK, &mut linked as *mut _ as *mut c_void);
                (wide, linked)
            };
            if wide == GHOSTTY_CELL_WIDE_SPACER_TAIL || wide == GHOSTTY_CELL_WIDE_SPACER_HEAD {
                continue;
            }
            let byte = text.len();
            let mut cps = [0u32; 16];
            let mut len = 0usize;
            unsafe { ghostty_grid_ref_graphemes(&r, cps.as_mut_ptr(), cps.len(), &mut len) };
            text.extend(cps[..len.min(cps.len())].iter().filter_map(|c| char::from_u32(*c)));
            let blank = text.len() == byte;
            if blank {
                text.push(' ');
            }
            let uri = linked.then(|| hyperlink_uri(&r)).flatten();
            let width = if wide == GHOSTTY_CELL_WIDE_WIDE { 2 } else { 1 };
            spots.push(Spot { y, x, width, byte, uri, blank });
        }
        Some(Row { text, spots, wraps: self.wraps(y) })
    }

    /// The link `find` sees in `text` at spot `at`.
    fn link_in(&self, text: &str, spots: &[Spot], top: u32, at: usize, find: &mut impl FnMut(&str, usize, bool) -> Option<std::ops::Range<usize>>, joined: bool) -> Option<LinkHit> {
        let (target, chosen): (String, Vec<&Spot>) = match spots[at].uri.clone() {
            Some(uri) => {
                let same = |s: &&Spot| s.uri.as_deref() == Some(uri.as_str());
                let start = spots[..at].iter().rposition(|s| !same(&s)).map_or(0, |i| i + 1);
                let end = spots[at..].iter().position(|s| !same(&s)).map_or(spots.len(), |i| at + i);
                (uri, spots[start..end].iter().collect())
            }
            None => {
                let range = find(text, spots[at].byte, joined)?;
                (text[range.clone()].to_owned(), spots.iter().filter(|s| range.contains(&s.byte)).collect())
            }
        };
        let mut spans = Spans::new();
        for s in chosen {
            let Some(vy) = s.y.checked_sub(top).filter(|vy| *vy < self.rows as u32) else { continue };
            let end = s.x + s.width - 1;
            match spans.last_mut() {
                Some(last) if last.0 == vy as u16 => last.2 = end,
                _ => spans.push((vy as u16, s.x, end)),
            }
        }
        Some(LinkHit { target, spans })
    }

    /// One select key, before its arrow goes to the program: `step` is -1 (left) or 1. False when
    /// the view is scrolled back from the cursor.
    pub fn key_select(&mut self, step: i32) -> bool {
        // Half a redraw shows neither the cursor nor the row as they are: the anchor stays.
        let held = self.shared.held_since.is_some();
        if let Some(keyed) = &mut self.keyed
            && (held || keyed.shown.is_none())
        {
            keyed.presses += step;
            return true;
        }
        let Some((col, row, line)) = self.cursor_line() else { return false };
        match &mut self.keyed {
            Some(keyed) if keyed.row == row && keyed.line == line.text => keyed.presses += step,
            _ => {
                self.clear_selection();
                self.keyed = Some(KeySelection { col, row, line: line.text, presses: step, text: None, shown: Some(0), blank: false });
            }
        }
        true
    }

    /// Highlights from where the key selection began to the program's cursor; nothing while the
    /// cursor is off that row or the row's text differs.
    pub fn follow_key_selection(&mut self) {
        // Held output is half a redraw.
        if self.keyed.is_none() || self.shared.held_since.is_some() {
            return;
        }
        let now = self.cursor_line();
        let Some(keyed) = &self.keyed else { return };
        let (mut shown, mut text, mut blank) = (None, None, false);
        let mut sel = GhosttySelection { size: std::mem::size_of::<GhosttySelection>(), ..Default::default() };
        let mut drawn = std::ptr::null();
        if let Some((col, row, line)) = now.filter(|(_, row, line)| *row == keyed.row && line.text == keyed.line) {
            let (from, to) = (keyed.col.min(col), keyed.col.max(col));
            let byte = |x: u16| line.spots.iter().find(|spot| spot.x >= x).map_or(line.text.len(), |spot| spot.byte);
            let inside = || line.spots.iter().filter(|spot| (from..to).contains(&spot.x));
            blank = inside().any(|spot| spot.blank);
            // A joined emoji drawn over several cells is still one press.
            let count = inside().filter(|spot| !line.text[..spot.byte].ends_with('\u{200d}')).count() as i32;
            shown = Some(if col < keyed.col { -count } else { count });
            if from < to
                && let (Some(start), Some(end)) = (self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, from, row), self.grid_ref(GHOSTTY_POINT_TAG_SCREEN, to - 1, row))
            {
                (sel.start, sel.end) = (start, end);
                drawn = &sel as *const _ as *const c_void;
                text = Some(line.text[byte(from)..byte(to)].to_owned());
            }
        }
        unsafe { ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_SELECTION, drawn) };
        if let Some(keyed) = &mut self.keyed {
            (keyed.shown, keyed.text, keyed.blank) = (shown, text, blank);
        }
    }

    pub fn key_selecting(&self) -> bool {
        self.keyed.is_some()
    }

    /// Whether as many characters are highlighted as the arrows sent ask for. Never for none: that
    /// looks the same before the program has answered.
    pub fn key_answered(&self) -> bool {
        self.keyed.as_ref().is_some_and(|keyed| keyed.presses != 0 && keyed.shown == Some(keyed.presses))
    }

    /// `key_answered`, and no cell that could stand for part of a press.
    pub fn key_complete(&self) -> bool {
        self.key_answered() && self.keyed.as_ref().is_some_and(|keyed| !keyed.blank)
    }

    /// Whether the last output left the cursor or the row somewhere else.
    pub fn key_strayed(&self) -> bool {
        self.keyed.as_ref().is_some_and(|keyed| keyed.shown.is_none())
    }

    /// Ends a key selection that output moved away from and did not bring back.
    pub fn drop_strayed_selection(&mut self) {
        if self.key_strayed() {
            self.clear_selection();
        }
    }

    /// Ends a key selection; one made with the mouse stays.
    pub fn end_key_selection(&mut self) {
        if self.keyed.is_some() {
            self.clear_selection();
        }
    }

    /// The program's cursor (column, row from the top of the scrollback) and that row; None while
    /// the view is scrolled back.
    fn cursor_line(&self) -> Option<(u16, u32, Row)> {
        let bar = self.scrollbar();
        if bar.offset + bar.len < bar.total {
            return None;
        }
        let (mut x, mut y) = (0u16, 0u16);
        unsafe {
            ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_CURSOR_X, &mut x as *mut _ as *mut c_void);
            ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_CURSOR_Y, &mut y as *mut _ as *mut c_void);
        }
        // On a full row the cursor stays on the last character: the caret is after it.
        let mut pending = false;
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_CURSOR_PENDING_WRAP, &mut pending as *mut _ as *mut c_void) };
        let row = self.viewport_top()? + u32::from(y);
        Some((x + u16::from(pending), row, self.link_row(row)?))
    }

    pub fn clear_selection(&mut self) {
        self.keyed = None;
        unsafe { ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_SELECTION, std::ptr::null()) };
    }

    pub fn write(&mut self, bytes: &[u8]) {
        self.placements_cache.get_mut().take();
        self.win32.watch(bytes);
        unsafe { ghostty_terminal_vt_write(self.term, bytes.as_ptr(), bytes.len()) };
        // The highlight would stay on the same rows over what replaced the text.
        if erases_screen(bytes) {
            self.clear_selection();
        }
        self.feed_search();
    }

    pub fn allow_clipboard_write(&mut self, allow: bool) {
        self.shared.clipboard_write = allow;
    }

    pub fn take_clipboard(&mut self) -> [Option<String>; 2] {
        std::mem::take(&mut self.shared.clipboard)
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cell_w: u32, cell_h: u32) {
        if cols == 0 || rows == 0 {
            return;
        }
        self.end_key_selection();
        self.placements_cache.get_mut().take();
        self.cols = cols;
        self.rows = rows;
        self.shared.size = GhosttySizeReportSize { rows, columns: cols, cell_width: cell_w.max(1), cell_height: cell_h.max(1) };
        unsafe { ghostty_terminal_resize(self.term, cols, rows, cell_w.max(1), cell_h.max(1)) };
        self.feed_search();
    }

    pub fn take_title(&mut self) -> Option<String> {
        if !std::mem::take(&mut self.shared.title_changed) {
            return None;
        }
        let mut s = GhosttyString::default();
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_TITLE, &mut s as *mut _ as *mut c_void) };
        if s.ptr.is_null() {
            return Some(String::new());
        }
        let bytes = unsafe { std::slice::from_raw_parts(s.ptr, s.len) };
        Some(String::from_utf8_lossy(bytes).into_owned())
    }

    pub fn kitty_keyboard_flags(&self) -> u8 {
        let mut flags = 0u8;
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_KITTY_KEYBOARD_FLAGS, &mut flags as *mut _ as *mut c_void) };
        flags
    }

    fn get_bool(&self, data: GhosttyTerminalData) -> bool {
        let mut v = false;
        unsafe { ghostty_terminal_get(self.term, data, &mut v as *mut _ as *mut c_void) };
        v
    }

    fn mode(&self, mode: GhosttyMode) -> bool {
        let mut cfg = GhosttyTerminalModeConfig { mode, value: false };
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_MODE, &mut cfg as *mut _ as *mut c_void) };
        cfg.value
    }

    pub fn mouse_tracking(&self) -> bool {
        self.get_bool(GHOSTTY_TERMINAL_DATA_MOUSE_TRACKING)
    }

    pub fn alt_screen(&self) -> bool {
        let mut screen: GhosttyTerminalScreen = GHOSTTY_TERMINAL_SCREEN_PRIMARY;
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_ACTIVE_SCREEN, &mut screen as *mut _ as *mut c_void) };
        screen == GHOSTTY_TERMINAL_SCREEN_ALTERNATE
    }

    pub fn scroll_viewport(&mut self, delta: isize) {
        self.end_key_selection();
        self.placements_cache.get_mut().take();
        let mut s = GhosttyTerminalScrollViewport { tag: GHOSTTY_SCROLL_VIEWPORT_DELTA, ..Default::default() };
        s.value.delta = delta;
        unsafe { ghostty_terminal_scroll_viewport(self.term, s) };
        self.feed_search();
    }

    /// Scrolls so `row` (from the scrollback's top) is the first visible row.
    pub fn scroll_to_row(&mut self, row: usize) {
        self.end_key_selection();
        self.placements_cache.get_mut().take();
        let mut s = GhosttyTerminalScrollViewport { tag: GHOSTTY_SCROLL_VIEWPORT_ROW, ..Default::default() };
        s.value.row = row;
        unsafe { ghostty_terminal_scroll_viewport(self.term, s) };
        self.feed_search();
    }

    /// What a scrollbar needs: the scrollable area's total rows, the viewport's
    /// offset into it, and the viewport's length.
    pub fn scrollbar(&self) -> GhosttyTerminalScrollbar {
        let mut sb = GhosttyTerminalScrollbar::default();
        unsafe { ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_SCROLLBAR, &mut sb as *mut _ as *mut c_void) };
        sb
    }

    pub fn scroll_to_bottom(&mut self) {
        self.placements_cache.get_mut().take();
        let s = GhosttyTerminalScrollViewport { tag: GHOSTTY_SCROLL_VIEWPORT_BOTTOM, ..Default::default() };
        unsafe { ghostty_terminal_scroll_viewport(self.term, s) };
        self.feed_search();
    }

    /// Start (or reuse) this terminal's Ghostty search. The handle belongs to
    /// this Vt, so searches never leak between terminal tabs or panes.
    pub fn start_search(&mut self, needle: &str) {
        if self.search.is_none() {
            let mut search = std::ptr::null_mut();
            let result = unsafe { ghostty_search_new(std::ptr::null(), &mut search, self.term) };
            if result != GHOSTTY_SUCCESS || search.is_null() {
                tracing::warn!("terminal search: ghostty_search_new failed: {result:?}");
                return;
            }
            self.search = Some(search);
        }
        self.set_search_needle(needle);
    }

    pub fn set_search_needle(&mut self, needle: &str) {
        let Some(search) = self.search else { return };
        self.search_active = !needle.is_empty();
        let value = GhosttyString { ptr: needle.as_ptr(), len: needle.len() };
        let value = if needle.is_empty() { std::ptr::null() } else { &value as *const _ as *const c_void };
        let result = unsafe { ghostty_search_set(search, GHOSTTY_SEARCH_OPT_NEEDLE, value) };
        if result != GHOSTTY_SUCCESS {
            return;
        }
        if self.search_active {
            self.feed_search();
            self.progress_search();
        } else {
            self.search_progress = SearchProgress::default();
            self.search_spans.clear();
        }
    }

    pub fn clear_search(&mut self) {
        self.set_search_needle("");
    }

    pub fn search_progress(&self) -> SearchProgress {
        self.search_progress
    }

    /// Make one bounded unit of progress. Interactive searches must not call
    /// Ghostty's blocking `run` on the UI thread.
    pub fn progress_search(&mut self) -> bool {
        let Some(search) = self.search.filter(|_| self.search_active) else { return false };
        let before = (self.search_progress, self.search_spans.clone());
        let mut status = GHOSTTY_SEARCH_STATUS_COMPLETE;
        unsafe { ghostty_search_get(search, GHOSTTY_SEARCH_DATA_STATUS, &mut status as *mut _ as *mut c_void); }
        if status == GHOSTTY_SEARCH_STATUS_FEED_REQUIRED {
            self.feed_search();
        }
        let result = unsafe { ghostty_search_tick(search, &mut status) };
        if result == GHOSTTY_SUCCESS {
            self.read_search_data(search, status);
        }
        before != (self.search_progress, self.search_spans.clone())
    }

    /// Navigate only after incremental indexing is complete; the Ghostty
    /// select API catches up synchronously, so calling it early could stall UI.
    pub fn search_navigate(&mut self, previous: bool) -> bool {
        let Some(search) = self.search.filter(|_| self.search_active && self.search_progress.complete) else { return false };
        let option = if previous { GHOSTTY_SEARCH_OPT_SELECT_PREV } else { GHOSTTY_SEARCH_OPT_SELECT_NEXT };
        if unsafe { ghostty_search_set(search, option, std::ptr::null()) } != GHOSTTY_SUCCESS {
            return false;
        }
        self.feed_search();
        true
    }

    fn feed_search(&mut self) {
        let Some(search) = self.search.filter(|_| self.search_active) else { return };
        if unsafe { ghostty_search_feed(search) } != GHOSTTY_SUCCESS {
            return;
        }
        let mut status = GHOSTTY_SEARCH_STATUS_COMPLETE;
        unsafe { ghostty_search_get(search, GHOSTTY_SEARCH_DATA_STATUS, &mut status as *mut _ as *mut c_void); }
        self.read_search_data(search, status);
    }

    fn read_search_data(&mut self, search: GhosttySearch, status: GhosttySearchStatus) {
        let mut total = 0usize;
        let _ = unsafe { ghostty_search_get(search, GHOSTTY_SEARCH_DATA_TOTAL_MATCHES, &mut total as *mut _ as *mut c_void) };
        let mut selected_index = 0usize;
        let selected = unsafe {
            ghostty_search_get(search, GHOSTTY_SEARCH_DATA_SELECTED_INDEX, &mut selected_index as *mut _ as *mut c_void) == GHOSTTY_SUCCESS
        }.then_some(selected_index);
        self.search_progress = SearchProgress { total, selected, complete: status == GHOSTTY_SEARCH_STATUS_COMPLETE };

        // Ghostty returns viewport-only snapshots, not pointers into terminal
        // state. Convert them immediately: any later terminal mutation makes
        // the grid refs stale.
        let mut buffer = GhosttySelectionBuffer { ptr: std::ptr::null_mut(), cap: 0, len: 0 };
        let result = unsafe { ghostty_search_get(search, GHOSTTY_SEARCH_DATA_VIEWPORT_MATCHES, &mut buffer as *mut _ as *mut c_void) };
        let mut matches = Vec::new();
        if result == GHOSTTY_OUT_OF_SPACE && buffer.len > 0 {
            matches = std::iter::repeat_with(|| GhosttySelection { size: std::mem::size_of::<GhosttySelection>(), ..Default::default() })
                .take(buffer.len)
                .collect();
            buffer.ptr = matches.as_mut_ptr();
            buffer.cap = matches.len();
            buffer.len = 0;
            if unsafe { ghostty_search_get(search, GHOSTTY_SEARCH_DATA_VIEWPORT_MATCHES, &mut buffer as *mut _ as *mut c_void) } != GHOSTTY_SUCCESS {
                self.search_spans.clear();
                return;
            }
        } else if result != GHOSTTY_SUCCESS {
            self.search_spans.clear();
            return;
        }

        let mut selected_match = GhosttySelection { size: std::mem::size_of::<GhosttySelection>(), ..Default::default() };
        let has_selected_match = unsafe {
            ghostty_search_get(search, GHOSTTY_SEARCH_DATA_SELECTED_MATCH, &mut selected_match as *mut _ as *mut c_void) == GHOSTTY_SUCCESS
        };
        let mut spans = Vec::new();
        for matched in matches.iter().take(buffer.len) {
            let selected = if has_selected_match {
                let mut equal = false;
                unsafe { ghostty_terminal_selection_equal(self.term, matched, &selected_match, &mut equal); }
                equal
            } else {
                false
            };
            let mut start = GhosttyPointCoordinate::default();
            let mut end = GhosttyPointCoordinate::default();
            let (start_ok, end_ok) = unsafe {
                (
                    ghostty_terminal_point_from_grid_ref(self.term, &matched.start, GHOSTTY_POINT_TAG_VIEWPORT, &mut start),
                    ghostty_terminal_point_from_grid_ref(self.term, &matched.end, GHOSTTY_POINT_TAG_VIEWPORT, &mut end),
                )
            };
            if start_ok != GHOSTTY_SUCCESS || end_ok != GHOSTTY_SUCCESS {
                continue;
            }
            let swapped = (start.y, start.x) > (end.y, end.x);
            if swapped {
                std::mem::swap(&mut start, &mut end);
            }
            // A match ends on a wide character's first cell; cover its second too.
            if is_wide(if swapped { &matched.start } else { &matched.end }) {
                end.x += 1;
            }
            let last_row = end.y.min(self.rows.saturating_sub(1) as u32);
            if start.y >= self.rows as u32 || start.y > last_row {
                continue;
            }
            for row in start.y..=last_row {
                let first = if row == start.y { start.x } else { 0 };
                let last = if row == end.y { end.x } else { self.cols.saturating_sub(1) };
                if first <= last && first < self.cols {
                    spans.push(SearchSpan { row: row as u16, start: first, end: last.min(self.cols.saturating_sub(1)), selected });
                }
            }
        }
        self.search_spans = spans;
    }

    pub fn scroll_to_top(&mut self) {
        self.end_key_selection();
        self.placements_cache.get_mut().take();
        let s = GhosttyTerminalScrollViewport { tag: GHOSTTY_SCROLL_VIEWPORT_TOP, ..Default::default() };
        unsafe { ghostty_terminal_scroll_viewport(self.term, s) };
        self.feed_search();
    }

    /// Wraps pasted text the way the program asked (bracketed paste or not).
    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        if self.mode(BRACKETED_PASTE) {
            // Removing only the end marker would let `ESC[20` + marker + `1~` rebuild it, so every control but tab and line ends goes.
            let clean: String = text.chars().filter(|&c| !c.is_control() || matches!(c, '\t' | '\r' | '\n')).collect();
            // A Windows clipboard's CRLF is one line end, as without bracketed paste.
            [b"\x1b[200~".as_slice(), clean.replace("\r\n", "\r").as_bytes(), b"\x1b[201~"].concat()
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        }
    }

    /// Whether output since the last frame changed what's on screen: a title,
    /// or a cursor parked where it was, needs no frame.
    pub fn shows_change(&mut self) -> bool {
        if self.shared.held_since.is_some() {
            return true;
        }
        unsafe {
            let state = self.shared.state;
            ghostty_render_state_update(state, self.term);
            let mut dirty: GhosttyRenderStateDirty = GHOSTTY_RENDER_STATE_DIRTY_FULL;
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_DIRTY, &mut dirty as *mut _ as *mut c_void);
            dirty != GHOSTTY_RENDER_STATE_DIRTY_FALSE || self.drawable() != self.drawn
        }
    }

    /// The cursor and the colors (from the updated render state), and the kitty
    /// images' generation.
    unsafe fn drawable(&self) -> (CursorKey, u64, u64) {
        unsafe {
            let mut cur = GhosttyRenderStateCursor { size: std::mem::size_of::<GhosttyRenderStateCursor>(), ..Default::default() };
            ghostty_render_state_get(self.shared.state, GHOSTTY_RENDER_STATE_DATA_CURSOR, &mut cur as *mut _ as *mut c_void);
            let cursor = (cur.viewport_has_value, cur.viewport_x, cur.viewport_y, cur.visible, cur.visual_style as i32);
            let mut c = GhosttyRenderStateColors { size: std::mem::size_of::<GhosttyRenderStateColors>(), ..Default::default() };
            ghostty_render_state_get(self.shared.state, GHOSTTY_RENDER_STATE_DATA_COLORS, &mut c as *mut _ as *mut c_void);
            let mut h = std::hash::DefaultHasher::new();
            let rgb = |h: &mut std::hash::DefaultHasher, x: GhosttyColorRgb| std::hash::Hash::hash(&(x.r, x.g, x.b), h);
            for x in [c.background, c.foreground].into_iter().chain(c.palette).chain(c.cursor_has_value.then_some(c.cursor)) {
                rgb(&mut h, x);
            }
            let colors = std::hash::Hasher::finish(&h);
            let mut generation = 0u64;
            let mut g: GhosttyKittyGraphics = std::ptr::null_mut();
            if ghostty_terminal_get(self.term, GHOSTTY_TERMINAL_DATA_KITTY_GRAPHICS, &mut g as *mut _ as *mut c_void) == GHOSTTY_SUCCESS && !g.is_null() {
                ghostty_kitty_graphics_get(g, GHOSTTY_KITTY_GRAPHICS_DATA_GENERATION, &mut generation as *mut _ as *mut c_void);
            }
            (cursor, generation, colors)
        }
    }

    pub fn render_hold_deadline(&self) -> Option<Instant> {
        self.shared.held_since.map(|since| since + MAX_HOLD)
    }

    /// Updates the render state (respecting synchronized output) and reads one frame.
    pub fn frame(&mut self) -> Frame {
        unsafe {
            if let Some(since) = self.shared.held_since
                && since.elapsed() > MAX_HOLD
            {
                let cfg = GhosttyTerminalModeConfig { mode: SYNC_OUTPUT, value: false };
                ghostty_terminal_set(self.term, GHOSTTY_TERMINAL_OPT_MODE, &cfg as *const _ as *const c_void);
                self.shared.held_since = None;
            }
            let state = self.shared.state;
            if self.shared.held_since.is_none() {
                ghostty_render_state_update(state, self.term);
            }

            let mut colors = GhosttyRenderStateColors { size: std::mem::size_of::<GhosttyRenderStateColors>(), ..Default::default() };
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_COLORS, &mut colors as *mut _ as *mut c_void);
            let fg_default = Rgb::from(colors.foreground);
            let bg_default = Rgb::from(colors.background);

            // Rows libghostty keeps clean are taken as read last frame (see
            // "Row Identity" in its render.h); a resize or new colors (which
            // don't mark rows dirty) read them all.
            let with = (self.cols, self.drawable().2);
            let mut dirty: GhosttyRenderStateDirty = GHOSTTY_RENDER_STATE_DIRTY_FULL;
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_DIRTY, &mut dirty as *mut _ as *mut c_void);
            let all = dirty == GHOSTTY_RENDER_STATE_DIRTY_FULL || with != self.seen_with;
            let mut seen = HashMap::with_capacity(self.rows as usize);
            let mut rows = Vec::with_capacity(self.rows as usize);
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_ROW_ITERATOR, &mut self.rows_it as *mut _ as *mut c_void);
            while ghostty_render_state_row_iterator_next(self.rows_it) {
                let mut sel = GhosttyRenderStateRowSelection { size: std::mem::size_of::<GhosttyRenderStateRowSelection>(), ..Default::default() };
                let selected = ghostty_render_state_row_get(self.rows_it, GHOSTTY_RENDER_STATE_ROW_DATA_SELECTION, &mut sel as *mut _ as *mut c_void)
                    == GHOSTTY_SUCCESS;
                let selection = selected.then_some((sel.start_x, sel.end_x));
                let mut id = GhosttyRenderStateRowId::default();
                let known = ghostty_render_state_row_get(self.rows_it, GHOSTTY_RENDER_STATE_ROW_DATA_ID, &mut id as *mut _ as *mut c_void) == GHOSTTY_SUCCESS;
                // Everything changed: no row is kept (but each is remembered).
                let mut row_dirty = true;
                if !all {
                    ghostty_render_state_row_get(self.rows_it, GHOSTTY_RENDER_STATE_ROW_DATA_DIRTY, &mut row_dirty as *mut _ as *mut c_void);
                }
                let same = (known && !row_dirty).then(|| self.seen.get(&id.bits)).flatten().filter(|(_, s)| *s == selection);
                let row = match same {
                    Some((row, _)) => row.clone(),
                    None => {
                        ghostty_render_state_row_get(self.rows_it, GHOSTTY_RENDER_STATE_ROW_DATA_CELLS, &mut self.cells as *mut _ as *mut c_void);
                        let mut row = Vec::with_capacity(self.cols as usize);
                        let mut x: u16 = 0;
                        while ghostty_render_state_row_cells_next(self.cells) {
                            row.push(self.read_cell(fg_default, &colors.palette, selected && x >= sel.start_x && x <= sel.end_x));
                            x += 1;
                        }
                        Rc::new(row)
                    }
                };
                if known {
                    seen.insert(id.bits, (row.clone(), selection));
                }
                rows.push(row);
            }
            (self.seen, self.seen_with) = (seen, with);

            let mut cur = GhosttyRenderStateCursor { size: std::mem::size_of::<GhosttyRenderStateCursor>(), ..Default::default() };
            ghostty_render_state_get(state, GHOSTTY_RENDER_STATE_DATA_CURSOR, &mut cur as *mut _ as *mut c_void);
            let cursor = (cur.visible && cur.viewport_has_value).then(|| Cursor {
                x: if cur.wide_tail { cur.viewport_x.saturating_sub(1) } else { cur.viewport_x },
                y: cur.viewport_y,
                shape: match cur.visual_style {
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_BAR => CursorShape::Bar,
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_UNDERLINE => CursorShape::Underline,
                    GHOSTTY_RENDER_STATE_CURSOR_VISUAL_STYLE_BLOCK_HOLLOW => CursorShape::Hollow,
                    _ => CursorShape::Block,
                },
                color: if colors.cursor_has_value { colors.cursor.into() } else { fg_default },
            });

            self.drawn = self.drawable();
            ghostty_render_state_clean(state);
            let cursor_cell = cur.viewport_has_value.then_some((cur.viewport_x, cur.viewport_y));
            Frame { rows, all, cursor, cursor_cell, bg: bg_default, search_spans: self.search_spans.clone() }
        }
    }

    unsafe fn read_cell(&mut self, fg_default: Rgb, palette: &[GhosttyColorRgb; 256], selected: bool) -> Cell {
        unsafe {
            let c = self.cells;
            let mut raw: GhosttyCell = Default::default();
            ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_RAW, &mut raw as *mut _ as *mut c_void);
            let mut wide: GhosttyCellWide = GHOSTTY_CELL_WIDE_NARROW;
            ghostty_cell_get(raw, GHOSTTY_CELL_DATA_WIDE, &mut wide as *mut _ as *mut c_void);

            let mut style = GhosttyStyle { size: std::mem::size_of::<GhosttyStyle>(), ..Default::default() };
            ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_STYLE, &mut style as *mut _ as *mut c_void);

            let mut fg = GhosttyColorRgb::default();
            let fg = if ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_FG_COLOR, &mut fg as *mut _ as *mut c_void)
                == GHOSTTY_SUCCESS
            {
                Rgb::from(fg)
            } else {
                fg_default
            };
            let mut bg = GhosttyColorRgb::default();
            let bg = (ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_BG_COLOR, &mut bg as *mut _ as *mut c_void)
                == GHOSTTY_SUCCESS)
                .then(|| Rgb::from(bg));

            let (mut fg, mut bg) = (fg, bg);
            if style.inverse {
                let new_fg = bg.unwrap_or(self.theme.bg);
                bg = Some(fg);
                fg = new_fg;
            }
            if selected {
                bg = Some(self.theme.selection_bg);
            }
            let mut text = String::new();
            if wide != GHOSTTY_CELL_WIDE_SPACER_TAIL && wide != GHOSTTY_CELL_WIDE_SPACER_HEAD && !style.invisible {
                let mut len: u32 = 0;
                ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_LEN, &mut len as *mut _ as *mut c_void);
                if len > 0 {
                    let mut cps = vec![0u32; len as usize];
                    ghostty_render_state_row_cells_get(c, GHOSTTY_RENDER_STATE_ROW_CELLS_DATA_GRAPHEMES_BUF, cps.as_mut_ptr() as *mut c_void);
                    text = cps.into_iter().filter_map(char::from_u32).collect();
                }
            }

            if text.starts_with('\u{10eeee}') {
                text.clear();
                style.underline = 0;
                style.strikethrough = false;
            }

            // Contrast adjustment is opt-in; graphics always keep their colors.
            if self.theme.minimum_contrast > 1.0 && !preserves_graphics_color(&text) {
                fg = readable(fg, bg.unwrap_or(self.theme.bg), self.theme.minimum_contrast);
            }

            let underline = match style.underline as GhosttySgrUnderline {
                GHOSTTY_SGR_UNDERLINE_NONE => None,
                GHOSTTY_SGR_UNDERLINE_DOUBLE => Some(Underline::Double),
                GHOSTTY_SGR_UNDERLINE_CURLY => Some(Underline::Curly),
                GHOSTTY_SGR_UNDERLINE_DOTTED => Some(Underline::Dotted),
                GHOSTTY_SGR_UNDERLINE_DASHED => Some(Underline::Dashed),
                _ => Some(Underline::Single),
            };
            // Reverse video swaps the text's colors, not the underline's own.
            // Lazy, so cells without an underline skip the decode.
            let underline_color = underline.and_then(|_| match style.underline_color.tag {
                GHOSTTY_STYLE_COLOR_PALETTE => Some(Rgb::from(palette[style.underline_color.value.palette as usize])),
                GHOSTTY_STYLE_COLOR_RGB => Some(Rgb::from(style.underline_color.value.rgb)),
                _ => None,
            });

            Cell {
                text,
                fg,
                bg,
                bold: style.bold,
                italic: style.italic,
                faint: style.faint,
                underline,
                underline_color,
                strike: style.strikethrough,
                wide: wide == GHOSTTY_CELL_WIDE_WIDE,
            }
        }
    }

    /// Encodes one key press with the program's current keyboard modes.
    /// `consumed`: the modifiers that went into making `text` (Shift for ":",
    /// Option for "\u{df}" on a Mac), as Ghostty reports them. Without it the
    /// kitty keyboard protocol reports shift+; and Neovim never sees ":".
    pub fn encode_key(&mut self, key: GhosttyKey, mods: GhosttyMods, consumed: GhosttyMods, text: Option<&str>, unshifted: Option<char>) -> Vec<u8> {
        unsafe {
            ghostty_key_encoder_setopt_from_terminal(self.keys, self.term);
            #[cfg(target_os = "macos")]
            {
                let option = match gpui_macos::option_as_alt() {
                    gpui_macos::OptionAsAlt::None => GHOSTTY_OPTION_AS_ALT_FALSE,
                    gpui_macos::OptionAsAlt::Both => GHOSTTY_OPTION_AS_ALT_TRUE,
                    gpui_macos::OptionAsAlt::Left => GHOSTTY_OPTION_AS_ALT_LEFT,
                    gpui_macos::OptionAsAlt::Right => GHOSTTY_OPTION_AS_ALT_RIGHT,
                };
                ghostty_key_encoder_setopt(self.keys, GHOSTTY_KEY_ENCODER_OPT_MACOS_OPTION_AS_ALT, &option as *const _ as *const c_void);
            }
            let e = self.key_event;
            ghostty_key_event_set_action(e, GHOSTTY_KEY_ACTION_PRESS);
            ghostty_key_event_set_key(e, key);
            ghostty_key_event_set_mods(e, mods);
            let printable = text.is_some_and(|t| !t.is_empty() && !t.chars().any(|c| c.is_control()));
            ghostty_key_event_set_consumed_mods(e, if printable { consumed } else { 0 });
            match text {
                Some(t) if printable => {
                    ghostty_key_event_set_utf8(e, t.as_ptr() as *const _, t.len())
                }
                _ => ghostty_key_event_set_utf8(e, std::ptr::null(), 0),
            }
            ghostty_key_event_set_unshifted_codepoint(e, unshifted.map_or(0, |c| c as u32));
            let mut buf = [0u8; 128];
            let mut len = 0usize;
            let r = ghostty_key_encoder_encode(self.keys, e, buf.as_mut_ptr() as *mut _, buf.len(), &mut len);
            if r != GHOSTTY_SUCCESS {
                return Vec::new();
            }
            buf[..len].to_vec()
        }
    }

    /// Encodes a mouse event for a program that tracks the mouse. Positions are in pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_mouse(
        &mut self,
        action: GhosttyMouseAction,
        button: Option<GhosttyMouseButton>,
        mods: GhosttyMods,
        x: f32,
        y: f32,
        // (columns, rows, cell width, cell height), cells in px.
        size: (u32, u32, f32, f32),
        any_pressed: bool,
    ) -> Vec<u8> {
        // Ghostty takes whole-pixel cells; at zoom a cell is 11.7 px, and
        // rounding it alone made the reported column run ahead of the pointer
        // (2 cells by mid-line). So the position moves into a grid of whole
        // cells: same column and row exactly, pixels (SGR-pixels mode) within
        // a few percent.
        let (cols, rows, cw, ch) = size;
        let (cwi, chi) = (cw.round().max(1.0), ch.round().max(1.0));
        let (x, y) = (x / cw.max(1.0) * cwi, y / ch.max(1.0) * chi);
        unsafe {
            ghostty_mouse_encoder_setopt_from_terminal(self.mouse, self.term);
            let s = GhosttyMouseEncoderSize {
                size: std::mem::size_of::<GhosttyMouseEncoderSize>(),
                screen_width: cols * cwi as u32,
                screen_height: rows * chi as u32,
                cell_width: cwi as u32,
                cell_height: chi as u32,
                ..Default::default()
            };
            ghostty_mouse_encoder_setopt(self.mouse, GHOSTTY_MOUSE_ENCODER_OPT_SIZE, &s as *const _ as *const c_void);
            ghostty_mouse_encoder_setopt(self.mouse, GHOSTTY_MOUSE_ENCODER_OPT_ANY_BUTTON_PRESSED, &any_pressed as *const _ as *const c_void);
            let e = self.mouse_event;
            ghostty_mouse_event_set_action(e, action);
            match button {
                Some(b) => ghostty_mouse_event_set_button(e, b),
                None => ghostty_mouse_event_clear_button(e),
            }
            ghostty_mouse_event_set_mods(e, mods);
            ghostty_mouse_event_set_position(e, GhosttyMousePosition { x, y });
            let mut buf = [0u8; 64];
            let mut len = 0usize;
            let r = ghostty_mouse_encoder_encode(self.mouse, e, buf.as_mut_ptr() as *mut _, buf.len(), &mut len);
            if r != GHOSTTY_SUCCESS || len == 0 {
                return Vec::new();
            }
            // Refreshing the encoder's terminal/size options resets its cell tracking.
            if action == GHOSTTY_MOUSE_ACTION_MOTION && self.last_mouse_report == buf[..len] {
                return Vec::new();
            }
            let report = buf[..len].to_vec();
            // Remember the motion equivalent of a press/release, so a focus click
            // cannot start a drag at the same cell. Let the encoder handle each
            // format's coordinates, including the finer SGR-pixel positions.
            if action != GHOSTTY_MOUSE_ACTION_MOTION {
                ghostty_mouse_event_set_action(e, GHOSTTY_MOUSE_ACTION_MOTION);
                if action == GHOSTTY_MOUSE_ACTION_RELEASE {
                    ghostty_mouse_event_clear_button(e);
                }
                len = 0;
                if ghostty_mouse_encoder_encode(self.mouse, e, buf.as_mut_ptr() as *mut _, buf.len(), &mut len) != GHOSTTY_SUCCESS {
                    len = 0;
                }
            }
            self.last_mouse_report.clear();
            self.last_mouse_report.extend_from_slice(&buf[..len]);
            report
        }
    }
}

impl Drop for Vt {
    fn drop(&mut self) {
        unsafe {
            if let Some(search) = self.search {
                ghostty_search_free(search);
            }
            ghostty_selection_gesture_event_free(self.press);
            ghostty_selection_gesture_event_free(self.drag);
            ghostty_selection_gesture_event_free(self.release);
            ghostty_selection_gesture_free(self.gesture, self.term);
            ghostty_mouse_event_free(self.mouse_event);
            ghostty_mouse_encoder_free(self.mouse);
            ghostty_key_event_free(self.key_event);
            ghostty_key_encoder_free(self.keys);
            ghostty_render_state_row_cells_free(self.cells);
            ghostty_render_state_row_iterator_free(self.rows_it);
            ghostty_terminal_free(self.term);
            ghostty_render_state_free(self.shared.state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erases_screen_sees_clears_resets_and_alternate_screen_switches() {
        for yes in ["\x1b[2J", "\x1b[3J", "abc\x1b[H\x1b[2Jdef", "\x1bc", "\x1b[?1049h", "\x1b[?1049l", "\x1b[?47h", "\x1b[?1047l", "x\x1b[0m\x1b[3J"] {
            assert!(erases_screen(yes.as_bytes()), "{yes:?}");
        }
        for no in ["", "plain", "\x1b[J", "\x1b[0J", "\x1b[1J", "\x1b[2K", "\x1b[?25l", "\x1b[?2004h", "\x1b[12;3H", "\x1b", "\x1b[2", "\x1b[1;2J"] {
            assert!(!erases_screen(no.as_bytes()), "{no:?}");
        }
    }

    fn finish_search(vt: &mut Vt) {
        for _ in 0..100_000 {
            if vt.search_progress().complete {
                return;
            }
            vt.progress_search();
        }
        panic!("terminal search did not finish incrementally");
    }

    #[test]
    fn bracketed_paste_cannot_rebuild_its_end_marker() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"\x1b[?2004h");
        for evil in ["a\x1b[20\x1b[201~1~b", "\x1b[201~", "x\u{9b}201~y", "\x1b\x1b[201\x1b[201~~"] {
            let out = vt.paste_bytes(evil);
            assert!(out.starts_with(b"\x1b[200~") && out.ends_with(b"\x1b[201~"), "{evil:?}");
            let inner = &out[6..out.len() - 6];
            assert!(!inner.contains(&0x1b), "{evil:?}");
            assert!(!String::from_utf8_lossy(inner).contains('\u{9b}'), "{evil:?}");
        }
        assert_eq!(vt.paste_bytes("a\u{80}b\u{85}c\u{9d}d\u{9f}e\u{a0}f"), "\x1b[200~abcde\u{a0}f\x1b[201~".as_bytes());
        assert_eq!(vt.paste_bytes(""), b"\x1b[200~\x1b[201~");
        assert_eq!(vt.paste_bytes("plain\ntext"), b"\x1b[200~plain\ntext\x1b[201~");
        // Without bracketed paste nothing is wrapped.
        let plain = Vt::new(20, 3);
        assert_eq!(plain.paste_bytes("a\nb"), b"a\rb");
    }

    #[test]
    fn bracketed_paste_drops_every_escape_at_any_nesting_and_keeps_the_rest() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"\x1b[?2004h");
        let mut evil = vec![
            "\x1b".to_owned(),
            "\u{9b}".to_owned(),
            "\x1bstart".to_owned(),
            "end\x1b".to_owned(),
            "\u{9b}start and end\u{9b}".to_owned(),
            "\x1b\u{9b}\x1b\u{9b}".to_owned(),
            // Lossily decoded bad UTF-8 around the escapes.
            "\u{fffd}\x1b\u{fffd}[201~\u{fffd}\u{9b}\u{fffd}201~".to_owned(),
            "\u{65e5}\x1b[201~\u{1f600}\r\n\t\u{9b}201~".to_owned(),
        ];
        // Each wrap would rebuild the end marker if one layer were removed.
        let (mut esc, mut c1, mut mixed) = ("\x1b[201~".to_owned(), "\u{9b}201~".to_owned(), "\x1b[201~".to_owned());
        for _ in 0..12 {
            esc = format!("\x1b[20{esc}1~");
            c1 = format!("\u{9b}20{c1}1~");
            mixed = format!("\x1b{mixed}[201~\u{9b}");
            evil.extend([esc.clone(), c1.clone(), mixed.clone()]);
        }
        for text in &evil {
            let out = vt.paste_bytes(text);
            assert!(out.starts_with(b"\x1b[200~") && out.ends_with(b"\x1b[201~"), "{text:?}");
            let inner = std::str::from_utf8(&out[6..out.len() - 6]).unwrap();
            // Only the two escapes go and CRLF is one line end; every other character arrives as typed.
            let want = text.chars().filter(|c| !matches!(c, '\x1b' | '\u{9b}')).collect::<String>().replace("\r\n", "\r");
            assert_eq!(inner, want, "{text:?}");
        }
        // Without bracketed paste the text is passed as before, escapes and all.
        vt.write(b"\x1b[?2004l");
        assert_eq!(vt.paste_bytes("\x1b[201~a\u{9b}\r\nb\n"), "\x1b[201~a\u{9b}\rb\r".as_bytes());
        assert_eq!(vt.paste_bytes(""), b"");
    }

    #[test]
    fn bracketed_paste_keeps_only_tab_and_line_ends_of_all_control_characters() {
        let (plain, mut wrapped) = (Vt::new(20, 3), Vt::new(20, 3));
        wrapped.write(b"\x1b[?2004h");
        let inner = |text: &str| {
            let out = String::from_utf8(wrapped.paste_bytes(text)).unwrap();
            out.strip_prefix("\x1b[200~").and_then(|t| t.strip_suffix("\x1b[201~")).expect("wrapped").to_owned()
        };
        let controls: Vec<char> = (0..=0x1f).chain([0x7f]).chain(0x80..=0x9f).map(|n| char::from_u32(n).unwrap()).collect();
        assert_eq!(controls.len(), 65);
        for &c in &controls {
            let text = format!("{c}a{c}{c}b{c}");
            let kept = matches!(c, '\t' | '\n' | '\r');
            assert_eq!(inner(&text), if kept { text.clone() } else { "ab".to_owned() }, "U+{:04X}", c as u32);
            assert_eq!(inner(&c.to_string()), if kept { c.to_string() } else { String::new() }, "U+{:04X} alone", c as u32);
            let typed = if c == '\n' { "\ra\r\rb\r".to_owned() } else { text.clone() };
            assert_eq!(plain.paste_bytes(&text), typed.as_bytes(), "U+{:04X} without bracketed paste", c as u32);
        }
        assert_eq!(inner(&controls.iter().collect::<String>()), "\t\n\r");
        // The neighbours of the ranges, and text that only looks unusual.
        for text in [
            "",
            " ~\u{a0}",
            "\u{1f469}\u{200d}\u{1f4bb} \u{1f1ee}\u{1f1f3} \u{2764}\u{fe0f}",
            "e\u{301} n\u{303}\u{323}",
            "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{202b}\u{645}\u{631}\u{62d}\u{628}\u{627}\u{202c}\u{200f}",
            "a\u{2028}b\u{2029}c\u{feff}\u{ad}",
            "\r\n\tif x:\r\n\t\ty\n\n",
        ] {
            // A Windows line end is one line end.
            assert_eq!(inner(text), text.replace("\r\n", "\r"), "{text:?}");
        }
        // Pieces of the end marker stay text whatever stood between them.
        for &c in controls.iter().filter(|c| !matches!(c, '\t' | '\n' | '\r')) {
            assert_eq!(inner(&format!("\x1b{c}[20{c}1~\u{9b}{c}201{c}~")), "[201~201~", "U+{:04X}", c as u32);
        }
    }

    #[test]
    fn terminal_search_matches_case_insensitively_and_wraps_navigation() {
        let mut vt = Vt::new(32, 4);
        vt.write(b"Needle here\r\nnot this\r\nneedle again");
        vt.select(Select::Press, 0, 0, 1.0, 5.0, 10.0, 40.0);
        vt.select(Select::Drag, 5, 0, 60.0, 5.0, 10.0, 40.0);
        vt.select(Select::Release, 5, 0, 60.0, 5.0, 10.0, 40.0);
        let clipboard_selection = vt.selection_text();
        assert!(clipboard_selection.is_some());
        vt.start_search("needle");
        finish_search(&mut vt);

        assert_eq!(vt.search_progress().total, 2);
        assert_eq!(vt.search_progress().selected, None);
        assert_eq!(vt.search_spans.len(), 2);
        assert!(vt.search_spans.iter().all(|span| !span.selected));

        assert!(vt.search_navigate(false));
        assert_eq!(vt.search_progress().selected, Some(0));
        assert!(vt.search_spans.iter().any(|span| span.selected));
        assert_eq!(vt.selection_text(), clipboard_selection, "search doesn't replace the user's copy selection");
        assert!(vt.search_navigate(false));
        assert_eq!(vt.search_progress().selected, Some(1));
        assert!(vt.search_navigate(false));
        assert_eq!(vt.search_progress().selected, Some(0), "next wraps to newest");
        assert!(vt.search_navigate(true));
        assert_eq!(vt.search_progress().selected, Some(1), "previous wraps to oldest");

        vt.clear_search();
        assert_eq!(vt.search_progress(), SearchProgress::default());
        assert!(vt.search_spans.is_empty());
    }

    #[test]
    fn terminal_search_covers_scrollback_and_its_state_is_per_terminal() {
        let mut first = Vt::new(32, 3);
        let mut second = Vt::new(32, 3);
        for line in 0..10 {
            first.write(format!("first-{line}\r\n").as_bytes());
            second.write(format!("second-{line}\r\n").as_bytes());
        }

        first.start_search("first-0");
        second.start_search("second-9");
        finish_search(&mut first);
        finish_search(&mut second);
        assert_eq!(first.search_progress().total, 1);
        assert_eq!(second.search_progress().total, 1);
        assert!(first.search_spans.is_empty(), "old scrollback isn't in the viewport yet");
        let second_spans = second.search_spans.clone();
        assert!(!second_spans.is_empty(), "the second terminal's current match is visible");

        assert!(first.search_navigate(false));
        assert!(!first.search_spans.is_empty(), "selecting a history result scrolls it into view");
        assert!(first.search_spans.iter().all(|span| span.selected));
        assert_eq!(second.search_spans, second_spans, "searching one terminal doesn't draw in another");
    }

    #[test]
    fn terminal_search_highlights_both_cells_of_a_wide_character() {
        let spans = |cols: u16, text: &str, query: &str| {
            let mut vt = Vt::new(cols, 3);
            vt.write(text.as_bytes());
            vt.start_search(query);
            finish_search(&mut vt);
            vt.search_spans.iter().map(|span| (span.row, span.start, span.end)).collect::<Vec<_>>()
        };
        assert_eq!(spans(20, "日本語 ab", "本"), vec![(0, 2, 3)]);
        assert_eq!(spans(20, "日本語 ab", "日本"), vec![(0, 0, 3)]);
        assert_eq!(spans(20, "x😀y", "😀"), vec![(0, 1, 2)]);
        assert_eq!(spans(6, "abcd日", "日"), vec![(0, 4, 5)], "in the last two columns");
        assert_eq!(spans(5, "abcd日", "d日"), vec![(0, 3, 4), (1, 0, 1)], "wrapped to the next row");
        assert_eq!(spans(20, "日本語 ab", "語 a"), vec![(0, 4, 7)], "a narrow end keeps its own cell");
    }

    #[test]
    fn scrollback_retains_five_thousand_styled_lines() {
        for cols in [80, 200] {
            let mut vt = Vt::new(cols, 25);
            for line in 1..=5000 {
                vt.write(format!("\x1b[1;31m{line:04}\x1b[0m {}\r\n", "x".repeat(cols as usize - 6)).as_bytes());
            }
            vt.scroll_viewport(-10_000);
            for first in (1..=5000).step_by(25) {
                let frame = vt.frame();
                for (offset, row) in frame.rows.iter().enumerate() {
                    let text: String = row.iter().map(|c| c.text.as_str()).collect();
                    assert!(text.starts_with(&format!("{:04} ", first + offset)), "{cols} columns: {text:?}");
                }
                vt.scroll_viewport(25);
            }
        }
    }

    #[test]
    fn a_new_terminal_keeps_the_configured_scrollback() {
        let original = crate::settings::get();
        let top_line = |lines: u32| {
            crate::settings::set(crate::settings::Settings { scrollback_lines: lines, ..(*original).clone() });
            let mut vt = Vt::new(40, 10);
            for line in 1..=3000 {
                vt.write(format!("{line:04}\r\n").as_bytes());
            }
            vt.scroll_viewport(-10_000);
            let first: String = vt.frame().rows[0].iter().map(|c| c.text.as_str()).collect();
            first.trim().parse::<u32>().unwrap()
        };
        let small = top_line(1_000);
        let default = top_line(crate::settings::SCROLLBACK_DEFAULT);
        crate::settings::set((*original).clone());
        assert!(small > 1_000, "1,000 lines drop most of the oldest of 3,000, top is {small}");
        assert_eq!(default, 1, "the default keeps all 3,000");
    }

    /// The scrollback limits ghostty was given: (lines, bytes).
    fn scrollback_limits(vt: &Vt) -> (usize, usize) {
        let (mut lines, mut bytes) = (0usize, 0usize);
        unsafe {
            ok(ghostty_terminal_get(vt.term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_LINES, &mut lines as *mut _ as *mut c_void), "get scrollback_max_lines");
            ok(ghostty_terminal_get(vt.term, GHOSTTY_TERMINAL_DATA_SCROLLBACK_MAX_BYTES, &mut bytes as *mut _ as *mut c_void), "get scrollback_max_bytes");
        }
        (lines, bytes)
    }

    #[test]
    fn scrollback_limits_are_a_thousand_bytes_per_line_from_the_smallest_to_the_largest_setting() {
        use crate::settings::{SCROLLBACK_DEFAULT, SCROLLBACK_MAX, SCROLLBACK_MIN};
        let original = crate::settings::get();
        let limits = |lines: u32| {
            crate::settings::set(crate::settings::Settings { scrollback_lines: lines, ..(*original).clone() });
            scrollback_limits(&Vt::new(80, 24))
        };
        let (min, default, max) = (limits(SCROLLBACK_MIN), limits(SCROLLBACK_DEFAULT), limits(SCROLLBACK_MAX));
        crate::settings::set((*original).clone());
        assert_eq!(min, (1_000, 1_000_000));
        assert_eq!(default, (10_000, 10_000_000), "the long-standing default");
        // Ghostty frees whole ~400 KB pages, so a pane stays within ~100 MB at the top setting.
        assert_eq!(max, (100_000, 100_000_000));
    }

    #[test]
    fn open_terminals_keep_their_scrollback_when_the_setting_changes() {
        let original = crate::settings::get();
        let with = |lines: u32| crate::settings::set(crate::settings::Settings { scrollback_lines: lines, ..(*original).clone() });
        let top_line = |vt: &mut Vt| {
            vt.scroll_viewport(-200_000);
            let first: String = vt.frame().rows[0].iter().map(|c| c.text.as_str()).collect();
            first.trim().parse::<u32>().unwrap_or_else(|e| panic!("{first:?}: {e}"))
        };
        with(crate::settings::SCROLLBACK_MIN);
        let mut open = Vt::new(40, 10);
        for line in 1..=1500 {
            open.write(format!("{line:04}\r\n").as_bytes());
        }
        // The settings file is reloaded while the pane is open.
        with(crate::settings::SCROLLBACK_MAX);
        for line in 1501..=3000 {
            open.write(format!("{line:04}\r\n").as_bytes());
        }
        // A pane opened (or reattached) after the change gets the new value.
        let mut reopened = Vt::new(40, 10);
        for line in 1..=3000 {
            reopened.write(format!("{line:04}\r\n").as_bytes());
        }
        let (open_limits, reopened_limits) = (scrollback_limits(&open), scrollback_limits(&reopened));
        crate::settings::set((*original).clone());
        assert_eq!(open_limits, (1_000, 1_000_000), "an open pane keeps its own limit");
        assert_eq!(reopened_limits, (100_000, 100_000_000));
        let (open_top, reopened_top) = (top_line(&mut open), top_line(&mut reopened));
        assert!(open_top > 1, "the open pane still drops its oldest lines, top is {open_top}");
        assert_eq!(reopened_top, 1, "the new pane keeps all 3,000");
    }

    #[test]
    fn wide_panes_and_long_lines_keep_fewer_lines_than_the_setting_says() {
        let original = crate::settings::get();
        crate::settings::set(crate::settings::Settings { scrollback_lines: crate::settings::SCROLLBACK_MIN, ..(*original).clone() });
        // 300 columns: a row takes ~2.4 KB of page memory, so the 1 MB byte cap
        // is reached long before 1,000 rows.
        let mut wide = Vt::new(300, 10);
        for line in 1..=3000 {
            wide.write(format!("{line:04} {}\r\n", "x".repeat(290)).as_bytes());
        }
        // 80 columns, 4 KB lines: each line wraps into ~50 rows, and the limit counts rows.
        let mut long = Vt::new(80, 10);
        for line in 1..=300 {
            long.write(format!("{line:04}{}\r\n", "x".repeat(3996)).as_bytes());
        }
        let kept = |vt: &Vt| {
            let sb = vt.scrollbar();
            sb.total - sb.len
        };
        let (wide_rows, long_rows) = (kept(&wide), kept(&long));
        crate::settings::set((*original).clone());
        assert!(wide_rows > 0 && wide_rows < 1_000, "300 columns keep {wide_rows} rows");
        assert!(long_rows > 0 && long_rows < 2_000, "4 KB lines keep {long_rows} rows: fewer than 40 of the 300 lines");
    }

    #[test]
    fn vs16_makes_an_emoji_two_cells_wide() {
        let mut vt = Vt::new(10, 2);
        vt.write("\u{270d}\u{fe0f}!\x1bc\u{270d}\u{fe0f}!".as_bytes());
        let f = vt.frame();
        assert!(f.rows[0][0].wide, "also after a reset");
        assert_eq!(f.rows[0][0].text, "\u{270d}\u{fe0f}");
        assert_eq!(f.rows[0][2].text, "!");
    }

    #[test]
    fn synchronized_output_releases_at_its_deadline() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"before");
        vt.write(b"\x1b[?2026h\r\x1b[Kafter");
        let text = |frame: Frame| frame.rows[0].iter().map(|c| c.text.as_str()).collect::<String>();
        assert!(text(vt.frame()).starts_with("before"));
        let since = Instant::now() - MAX_HOLD - Duration::from_millis(1);
        vt.shared.held_since = Some(since);
        assert_eq!(vt.render_hold_deadline(), Some(since + MAX_HOLD));
        assert!(text(vt.frame()).starts_with("after"));
        assert_eq!(vt.render_hold_deadline(), None);
    }

    #[test]
    fn the_render_hold_deadline_follows_synchronized_output() {
        let mut vt = Vt::new(20, 3);
        // Nothing held: no wake-up to schedule, also after empty output.
        assert_eq!(vt.render_hold_deadline(), None);
        vt.write(b"");
        assert_eq!(vt.render_hold_deadline(), None);
        let before = Instant::now();
        vt.write(b"\x1b[?2026h");
        let deadline = vt.render_hold_deadline().expect("held output has a deadline");
        assert!(deadline >= before + MAX_HOLD && deadline <= Instant::now() + MAX_HOLD, "one MAX_HOLD after the hold began");
        // A frame before the deadline keeps holding.
        let _ = vt.frame();
        assert_eq!(vt.render_hold_deadline(), Some(deadline));
        // The program ending the hold clears it.
        vt.write(b"\x1b[?2026l");
        assert_eq!(vt.render_hold_deadline(), None);
    }

    #[test]
    fn styled_text_reaches_the_frame() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"hi \x1b[1;31mred\x1b[0m\r\n\xe4\xb8\xad!");
        let f = vt.frame();
        assert_eq!(f.rows.len(), 3);
        let first: String = f.rows[0].iter().map(|c| c.text.as_str()).collect();
        assert!(first.starts_with("hi red"), "{first:?}");
        assert!(f.rows[0][3].bold);
        assert_eq!(f.rows[0][3].fg, theme().palette16[1]);
        assert!(f.rows[1][0].wide);
        assert_eq!(f.rows[1][0].text, "中");
        assert_eq!(f.rows[1][1].text, "");
        assert_eq!(f.rows[1][2].text, "!");
        let c = f.cursor.unwrap();
        assert_eq!((c.x, c.y), (3, 1));
    }

    #[test]
    fn a_frame_reads_again_only_the_rows_that_changed() {
        let mut vt = Vt::new(20, 4);
        // The cursor ends on the last row: the row it leaves counts as changed.
        vt.write(b"one\r\ntwo\r\nthree\r\n");
        let before = vt.frame();
        vt.write(b"\x1b[2;1Hchanged");
        let after = vt.frame();
        let same = |y: usize| Rc::ptr_eq(&before.rows[y], &after.rows[y]);
        assert!(same(0) && same(2), "untouched rows aren't read again");
        assert!(!same(1));
        assert!(after.rows[1].iter().map(|c| c.text.as_str()).collect::<String>().starts_with("changed"));
        vt.write(b"\x1b]4;1;rgb:12/34/56\x1b\\");
        let recolored = vt.frame();
        assert!(!Rc::ptr_eq(&after.rows[0], &recolored.rows[0]), "a palette change reads every row");
    }

    #[test]
    fn resize_queues_a_report_only_when_the_program_requested_it() {
        let mut vt = Vt::new(20, 4);
        vt.resize(30, 5, 9, 18);
        assert!(vt.take_replies().is_empty(), "a shell receives no resize input");
        vt.write(b"\x1b[?2048h");
        assert_eq!(vt.take_replies(), b"\x1b[48;5;30;90;270t", "enabling reports current geometry before pixel mouse input");
        vt.resize(40, 6, 9, 18);
        assert_eq!(vt.take_replies(), b"\x1b[48;6;40;108;360t");
        assert!(vt.take_replies().is_empty(), "the report is sent only once");
        vt.write(b"\x1b[?2048l");
        vt.resize(50, 7, 9, 18);
        assert!(vt.take_replies().is_empty());
    }

    #[test]
    fn text_that_would_vanish_turns_readable() {
        let (ink, white, dark_red) = (Rgb(0x25, 0x27, 0x2c), Rgb(0xff, 0xff, 0xff), Rgb(0x46, 0x1e, 0x20));
        assert_eq!(readable(ink, white, 1.6), ink);
        assert_ne!(readable(ink, dark_red, 1.6), ink);
        assert_eq!(readable(Rgb(0xfa, 0xfa, 0xfa), white, 1.6), Rgb(0x1b, 0x1b, 0x1e));
        // Dim text keeps its color.
        assert_eq!(readable(Rgb(0x7b, 0x7e, 0x87), white, 1.6), Rgb(0x7b, 0x7e, 0x87));
    }

    #[test]
    fn program_colors_are_unchanged_by_default_and_contrast_reloads_live() {
        let mut vt = Vt::new(8, 4);
        let original = theme();
        assert_eq!(original.minimum_contrast, 1.0);
        vt.write(b"\x1b[38;2;215;153;33;48;2;104;157;106m XX  \x1b[0m\r\n\x1b[38;5;178;48;5;72m XX  \x1b[0m\r\n\x1b[33;46m XX  \x1b[0m");
        let expected = [Rgb(215, 153, 33), Rgb(215, 175, 0), original.palette16[3]];
        let before = vt.frame();
        for (row, fg) in before.rows.iter().zip(expected) {
            assert_eq!(row[1].fg, fg);
        }
        vt.set_theme(Theme { minimum_contrast: 1.6, ..original.clone() });
        let adjusted = vt.frame();
        for (i, fg) in expected.iter().enumerate() {
            assert_ne!(adjusted.rows[i][1].fg, *fg);
            assert!(!Rc::ptr_eq(&before.rows[i], &adjusted.rows[i]));
        }
        vt.set_theme(original);
        let restored = vt.frame();
        for (i, fg) in expected.iter().enumerate() {
            assert_eq!(restored.rows[i][1].fg, *fg);
        }
    }

    #[test]
    fn graphics_keep_low_contrast_colors_in_frames() {
        let mut vt = Vt::new(8, 2);
        vt.set_theme(Theme { minimum_contrast: 1.6, ..theme() });
        let fg = Rgb(30, 31, 40);
        for code in (0x2500..=0x259f).chain(0xe0b0..=0xe0d7).chain(0x1fb00..=0x1fbff).chain(0x1cc00..=0x1cebf).chain([0x23fa]) {
            let ch = char::from_u32(code).unwrap();
            vt.write(format!("\x1b[H\x1b[38;2;30;31;40;48;2;32;33;42m{ch}X").as_bytes());
            let frame = vt.frame();
            assert_eq!(frame.rows[0][0].fg, fg, "{code:x}");
            let text = frame.rows[0].iter().find(|c| c.text == "X").unwrap();
            assert_ne!(text.fg, fg, "ordinary text still gets contrast adjustment");
        }
        for code in [0x24ff, 0x25a0, 0xe0af, 0xe0d8, 0x1faff, 0x1fc00, 0x1cbff, 0x1cec0] {
            assert!(!preserves_graphics_color(&char::from_u32(code).unwrap().to_string()), "{code:x}");
        }
    }

    #[test]
    fn repeated_clicks_select_words_then_lines() {
        let mut vt = Vt::new(30, 3);
        vt.write(b"hello world\r\nsecond line");
        for (x, expected) in [(12.0, None), (14.0, Some("hello")), (13.0, Some("hello world"))] {
            vt.select(Select::Press, 1, 0, x, 5.0, 10.0, 60.0);
            vt.select(Select::Release, 1, 0, x, 5.0, 10.0, 60.0);
            assert_eq!(vt.selection_text().as_deref(), expected);
        }
        // A nearby cell outside the pixel tolerance starts a new gesture.
        vt.select(Select::Press, 2, 0, 27.0, 5.0, 10.0, 60.0);
        vt.select(Select::Release, 2, 0, 27.0, 5.0, 10.0, 60.0);
        assert_eq!(vt.selection_text(), None);
    }

    #[test]
    fn keys_follow_the_program_modes() {
        let mut vt = Vt::new(20, 3);
        assert_eq!(vt.encode_key(GHOSTTY_KEY_A, 0, 0, Some("a"), Some('a')), b"a");
        assert_eq!(vt.encode_key(GHOSTTY_KEY_C, GHOSTTY_MODS_CTRL as u16, 0, None, Some('c')), b"\x03");
        assert_eq!(vt.encode_key(GHOSTTY_KEY_ARROW_UP, 0, 0, None, None), b"\x1b[A");
        vt.write(b"\x1b[?1h"); // application cursor keys
        assert_eq!(vt.encode_key(GHOSTTY_KEY_ARROW_UP, 0, 0, None, None), b"\x1bOA");
    }

    #[test]
    fn a_selection_shown_while_dragging_matches_the_rows_it_covers() {
        let mut vt = Vt::new(20, 6);
        vt.write(b"aaaa\r\nbbbb\r\ncccc\r\ndddd\r\neeee\r\n");
        let highlighted = |f: &Frame| f.rows.iter().map(|r| r.iter().any(|c| c.bg == Some(theme().selection_bg))).collect::<Vec<_>>();
        vt.frame();
        vt.select(Select::Press, 0, 0, 1.0, 5.0, 10.0, 20.0);
        for row in 1..5 {
            vt.select(Select::Drag, 2, row, 25.0, row as f32 * 20.0 + 5.0, 10.0, 20.0);
            vt.frame();
        }
        vt.select(Select::Drag, 2, 1, 25.0, 25.0, 10.0, 20.0);
        assert_eq!(highlighted(&vt.frame()), [true, true, false, false, false, false], "back up to row 1");
    }

    #[test]
    fn a_drag_ends_under_the_pointer_with_fractional_cells() {
        // At zoom 1.3 a cell is 9.75 px wide: the selection must end where the
        // pointer is, not run ahead of it as x grows.
        let mut vt = Vt::new(80, 2);
        let line: String = (0..80).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        vt.write(line.as_bytes());
        let cw = 9.75;
        let x = 39.0 * cw + 6.0; // past the middle of column 39
        vt.select(Select::Press, 0, 0, 1.0, 5.0, cw, 40.0);
        vt.select(Select::Drag, 39, 0, x, 5.0, cw, 40.0);
        vt.select(Select::Release, 39, 0, x, 5.0, cw, 40.0);
        assert_eq!(vt.selection_text().as_deref(), Some(&line[..40]));
    }

    #[test]
    fn a_cell_joins_the_drag_only_past_its_middle_with_fractional_cells() {
        // Just before the middle of column 39 (9.75 px cells): 39 stays out. A
        // cell width rounded down to 9 puts the pointer past "the middle" and
        // the highlight flickers between cells as the pointer moves.
        let mut vt = Vt::new(80, 2);
        let line: String = (0..80).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        vt.write(line.as_bytes());
        let cw = 9.75;
        let x = 39.0 * cw + 4.0;
        vt.select(Select::Press, 0, 0, 1.0, 5.0, cw, 40.0);
        vt.select(Select::Drag, 39, 0, x, 5.0, cw, 40.0);
        vt.select(Select::Release, 39, 0, x, 5.0, cw, 40.0);
        assert_eq!(vt.selection_text().as_deref(), Some(&line[..39]));
    }

    #[test]
    fn mouse_reports_the_cell_under_the_pointer_with_fractional_cells() {
        // Programs that take the mouse (pi, vim) get the pointer's cell. At
        // zoom 1.3 a cell is 11.7 px; rounded to 11 the column ran ahead.
        let mut vt = Vt::new(80, 2);
        vt.write(b"\x1b[?1000h\x1b[?1006h");
        let (cw, ch) = (11.7, 30.0);
        let x = 39.0 * cw + 5.0; // inside column 39 (1-based 40)
        let bytes = vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(GHOSTTY_MOUSE_BUTTON_LEFT), 0, x, 10.0, (80, 2, cw, ch), false);
        assert_eq!(String::from_utf8_lossy(&bytes), "\x1b[<0;40;1M");
    }

    #[test]
    fn mouse_hover_tracks_only_changed_cells_and_respects_button_mode() {
        let mut vt = Vt::new(80, 2);
        let size = (80, 2, 10.0, 20.0);
        vt.write(b"\x1b[?1003h\x1b[?1006h");
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 15.0, 5.0, size, false), b"\x1b[<35;2;1M");
        assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 16.0, 5.0, size, false).is_empty());
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 25.0, 5.0, size, false), b"\x1b[<35;3;1M");
        vt.write(b"\x1b[?1002h");
        assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 35.0, 5.0, size, false).is_empty());
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, Some(GHOSTTY_MOUSE_BUTTON_LEFT), 0, 35.0, 5.0, size, true), b"\x1b[<32;4;1M");
        vt.write(b"\x1b[?1003h\x1b[?1016h");
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 15.0, 5.0, size, false), b"\x1b[<35;15;5M");
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 16.0, 5.0, size, false), b"\x1b[<35;16;5M");
    }

    #[test]
    fn mouse_clicks_do_not_report_same_cell_drags_in_any_cell_encoding() {
        let size = (80, 2, 11.7, 20.0);
        for tracking in [b"\x1b[?1002h".as_slice(), b"\x1b[?1003h"] {
            for format in [b"".as_slice(), b"\x1b[?1005h", b"\x1b[?1006h", b"\x1b[?1015h"] {
                let mut vt = Vt::new(80, 2);
                vt.write(tracking);
                vt.write(format);
                let left = Some(GHOSTTY_MOUSE_BUTTON_LEFT);
                for _ in 0..2 {
                    assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, left, 0, 15.0, 5.0, size, true).is_empty());
                    assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 15.0, 5.0, size, true).is_empty());
                    assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 16.0, 6.0, size, true).is_empty());
                    assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_RELEASE, left, 0, 16.0, 6.0, size, false).is_empty());
                    assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 16.0, 6.0, size, false).is_empty());
                }
                assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, left, 0, 15.0, 5.0, size, true).is_empty());
                assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 25.0, 5.0, size, true).is_empty());
                assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 26.0, 6.0, size, true).is_empty());
                // Another button can report at the same cell; press/release are never filtered.
                let right = Some(GHOSTTY_MOUSE_BUTTON_RIGHT);
                assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, right, 0, 25.0, 5.0, size, true).is_empty());
                assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, right, 0, 26.0, 6.0, size, true).is_empty());
                assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 26.0, 6.0, size, true).is_empty());
                assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_RELEASE, right, 0, 26.0, 6.0, size, true).is_empty());
            }
        }
    }

    #[test]
    fn button_motion_needs_the_views_press_ownership_gate() {
        let mut vt = Vt::new(80, 2);
        vt.write(b"\x1b[?1002h\x1b[?1006h");
        // Ghostty trusts the event's button even if this pane never saw a press.
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, Some(GHOSTTY_MOUSE_BUTTON_LEFT), 0, 35.0, 5.0, (80, 2, 10.0, 20.0), false), b"\x1b[<32;4;1M");
    }

    #[test]
    fn dragging_selects_and_copies_text() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"hello world\r\nsecond");
        vt.select(Select::Press, 0, 0, 2.0, 5.0, 10.0, 60.0);
        vt.select(Select::Drag, 4, 0, 46.0, 5.0, 10.0, 60.0);
        vt.select(Select::Release, 4, 0, 46.0, 5.0, 10.0, 60.0);
        assert_eq!(vt.selection_text().as_deref(), Some("hello"));
        vt.clear_selection();
        assert_eq!(vt.selection_text(), None);
    }

    #[test]
    fn kitty_images_are_stored_placed_and_acknowledged() {
        let mut vt = Vt::new(20, 5);
        vt.resize(20, 5, 8, 16);
        // A 1x1 red PNG, transmitted and displayed, asking for a reply.
        vt.write(b"\x1b_Ga=T,f=100,i=7,q=0;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==\x1b\\");
        let p = vt.placements();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].image, p[0].col, p[0].row), (7, 0, 0));
        assert_eq!(p[0].pixel_geometry(9.75, 20.5), [0.0, 0.0, 1.0, 1.0]);
        let (w, h, bgra) = vt.image_bgra(7, p[0].source).unwrap();
        assert_eq!((w, h), (1, 1));
        assert_eq!(&bgra[..], &[0, 0, 255, 255]);
        let reply = String::from_utf8(vt.take_replies()).unwrap();
        assert!(reply.contains("i=7") && reply.contains("OK"), "{reply:?}");
    }

    fn virtual_image(vt: &mut Vt, id: u32, placement: u32) {
        use base64::Engine;
        let pixels = base64::engine::general_purpose::STANDARD.encode([255u8, 0, 0].repeat(32));
        vt.write(format!("\x1b_Ga=T,U=1,f=24,i={id},p={placement},s=8,v=4,c=8,r=4,q=2;{pixels}\x1b\\").as_bytes());
    }

    fn placeholder(row: usize, col: usize, high: Option<usize>) -> String {
        let marks = ['\u{305}', '\u{30d}', '\u{30e}', '\u{310}', '\u{312}', '\u{33d}', '\u{33e}', '\u{33f}'];
        format!("\u{10eeee}{}{}{}", marks[row], marks[col], high.map(|i| marks[i].to_string()).unwrap_or_default())
    }

    #[test]
    fn kitty_placeholders_resolve_slices_and_scroll_with_their_cells() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 7, 0);
        vt.write(b"\x1b[38;5;7m");
        for row in 0..4 {
            for col in 0..8 {
                vt.write(placeholder(row, col, None).as_bytes());
            }
            vt.write(b"\r\n");
        }
        let frame = vt.frame();
        assert!(frame.rows.iter().flat_map(|r| r.iter()).all(|c| c.text.is_empty()));
        // The row slices join into one sprite, so no seams show between rows.
        let p = vt.placements();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].image, p[0].col, p[0].row, p[0].width, p[0].height), (7, 0, 0, 64, 32));
        assert_eq!(p[0].source, [0, 0, 8, 4]);
        assert_eq!(p[0].pixel_geometry(9.75, 20.5), [0.0, 0.0, 78.0, 82.0]);
        vt.write(b"\x1b[6;1H\n\n");
        vt.frame();
        let p = vt.placements();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!((p[0].row, p[0].height, p[0].source), (0, 16, [0, 2, 8, 2]));
    }

    /// Image rows `rows` (row, columns) written on consecutive terminal rows, after `skip` blank ones each.
    fn kitty_rows(rows: &[(usize, usize)], skip: usize) -> Vec<Placement> {
        let mut vt = Vt::new(20, 8);
        vt.resize(20, 8, 8, 8);
        virtual_image(&mut vt, 7, 0);
        vt.write(b"\x1b[38;5;7m");
        for &(row, cols) in rows {
            for col in 0..cols {
                vt.write(placeholder(row, col, None).as_bytes());
            }
            vt.write("\r\n".repeat(1 + skip).as_bytes());
        }
        vt.frame();
        let mut p = vt.placements();
        p.sort_by_key(|p| p.row);
        p
    }

    #[test]
    fn kitty_slices_join_only_when_they_continue_each_other() {
        let rows = |p: &[Placement]| p.iter().map(|p| (p.row, p.height, p.source)).collect::<Vec<_>>();
        // One slice alone stays one slice.
        assert_eq!(rows(&kitty_rows(&[(0, 8)], 0)), [(0, 8, [0, 0, 8, 1])]);
        // Source rows that skip one: no join.
        assert_eq!(rows(&kitty_rows(&[(0, 8), (2, 8)], 0)), [(0, 8, [0, 0, 8, 1]), (1, 8, [0, 2, 8, 1])]);
        // Source rows upside down: no join.
        assert_eq!(rows(&kitty_rows(&[(1, 8), (0, 8)], 0)), [(0, 8, [0, 1, 8, 1]), (1, 8, [0, 0, 8, 1])]);
        // A blank terminal row between them: no join.
        assert_eq!(rows(&kitty_rows(&[(0, 8), (1, 8)], 1)), [(0, 8, [0, 0, 8, 1]), (2, 8, [0, 1, 8, 1])]);
        // A narrower slice below: no join.
        assert_eq!(rows(&kitty_rows(&[(0, 8), (1, 4)], 0)), [(0, 8, [0, 0, 8, 1]), (1, 8, [0, 1, 4, 1])]);
        // Three in a row join into one, and a fourth after a gap starts again.
        let p = kitty_rows(&[(0, 8), (1, 8), (2, 8)], 0);
        assert_eq!(rows(&p), [(0, 24, [0, 0, 8, 3])]);
        assert_eq!(p[0].pixel_geometry(8.0, 8.0), [0.0, 0.0, 64.0, 24.0]);
    }

    #[test]
    fn kitty_slices_of_two_images_never_join() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 7, 0);
        virtual_image(&mut vt, 8, 0);
        for (row, image) in [(0, 7), (1, 8)] {
            vt.write(format!("\x1b[38;5;{image}m").as_bytes());
            for col in 0..8 {
                vt.write(placeholder(row, col, None).as_bytes());
            }
            vt.write(b"\r\n");
        }
        vt.frame();
        let mut p = vt.placements();
        p.sort_by_key(|p| p.row);
        assert_eq!(p.iter().map(|p| (p.image, p.row, p.source)).collect::<Vec<_>>(), [(7, 0, [0, 0, 8, 1]), (8, 1, [0, 1, 8, 1])]);
    }

    #[test]
    fn kitty_placeholders_support_partial_runs_and_omitted_diacritics() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 7, 0);
        vt.write(b"\x1b[38;5;7m");
        vt.write(format!("{}\u{10eeee}  {}", placeholder(2, 3, None), placeholder(2, 7, None)).as_bytes());
        let p = vt.placements();
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!((p[0].col, p[0].width, p[0].source), (0, 16, [3, 2, 2, 1]));
        assert_eq!((p[1].col, p[1].width, p[1].source), (4, 8, [7, 2, 1, 1]));
    }

    #[test]
    fn kitty_placeholders_decode_ids_before_theme_and_contrast() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 0x01020304, 0x050607);
        virtual_image(&mut vt, 263, 0);
        let mut theme = vt.theme.clone();
        theme.minimum_contrast = 21.0;
        theme.palette16[7] = Rgb(255, 0, 0);
        vt.set_theme(theme);
        vt.write(b"\x1b[38;2;2;3;4;58;2;5;6;7m");
        vt.write(placeholder(1, 2, Some(1)).as_bytes());
        vt.write(b"\x1b[59;38;2;0;1;7m");
        vt.write(placeholder(3, 4, None).as_bytes());
        vt.frame();
        let p = vt.placements();
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!((p[0].image, p[0].source), (0x01020304, [2, 1, 1, 1]));
        assert_eq!((p[1].image, p[1].source), (263, [4, 3, 1, 1]));
    }

    #[test]
    fn kitty_placeholders_without_images_never_draw_text_or_decorations() {
        let mut vt = Vt::new(20, 6);
        vt.write("\x1b[4;9m\u{10eeee}\u{305}\u{30d}".as_bytes());
        let frame = vt.frame();
        let c = &frame.rows[0][0];
        assert!(c.text.is_empty() && c.underline.is_none() && !c.strike);
        assert!(vt.placements().is_empty());
    }

    #[test]
    fn cells_carry_the_underline_style_and_its_color() {
        let mut vt = Vt::new(20, 6);
        // Every way to ask for each style, one cell each.
        let styles = [
            ("4", Some(Underline::Single)),
            ("4:1", Some(Underline::Single)),
            ("21", Some(Underline::Double)),
            ("4:2", Some(Underline::Double)),
            ("4:3", Some(Underline::Curly)),
            ("4:4", Some(Underline::Dotted)),
            ("4:5", Some(Underline::Dashed)),
            ("4:0", None),
        ];
        for (sgr, _) in styles {
            vt.write(format!("\x1b[{sgr}mx\x1b[0m").as_bytes());
        }
        let frame = vt.frame();
        for (x, (sgr, style)) in styles.into_iter().enumerate() {
            assert_eq!(frame.rows[0][x].underline, style, "SGR {sgr}");
            assert_eq!(frame.rows[0][x].underline_color, None, "SGR {sgr}");
        }
        assert_eq!(frame.rows[0][styles.len()].underline, None);

        // The color in both spellings, from the palette, taken back with 59,
        // and without an underline to draw it.
        vt.write(b"\r\n\x1b[38;2;1;2;3m");
        vt.write(b"\x1b[4:3m\x1b[58:2::255:0:0ma\x1b[58;2;0;255;0mb\x1b[58:5:196mc\x1b[58;5;1md\x1b[59me\x1b[24m\x1b[58:2::255:0:0mf\x1b[0m");
        let frame = vt.frame();
        let colors: Vec<_> = frame.rows[1][..6].iter().map(|c| c.underline_color).collect();
        assert_eq!(colors, [Some(Rgb(255, 0, 0)), Some(Rgb(0, 255, 0)), Some(Rgb(255, 0, 0)), Some(theme().palette16[1]), None, None]);
        assert!(frame.rows[1][..5].iter().all(|c| c.underline == Some(Underline::Curly) && c.fg == Rgb(1, 2, 3)));
        assert_eq!(frame.rows[1][5].underline, None);

        // Reverse video swaps the text's colors, not the underline's.
        vt.write(b"\r\n\x1b[7;4;58:2::9:8:7mr\x1b[0m");
        let c = vt.frame().rows[2][0].clone();
        assert_eq!((c.underline, c.underline_color), (Some(Underline::Single), Some(Rgb(9, 8, 7))));
    }

    #[test]
    fn a_reset_clears_the_underline_and_its_color_and_palette_ends_resolve() {
        let mut vt = Vt::new(20, 2);
        // SGR 0 takes both back; the next underline has the text's color again.
        vt.write(b"\x1b[4:3;58:2::1:2:3ma\x1b[0mb\x1b[4mc\x1b[0m");
        // The first palette entry, and an underline on a blank cell.
        vt.write(b"\x1b[4;58:5:0md \x1b[0m");
        let frame = vt.frame();
        let cells: Vec<_> = frame.rows[0][..5].iter().map(|c| (c.underline, c.underline_color)).collect();
        assert_eq!(cells, [
            (Some(Underline::Curly), Some(Rgb(1, 2, 3))),
            (None, None),
            (Some(Underline::Single), None),
            (Some(Underline::Single), Some(theme().palette16[0])),
            (Some(Underline::Single), Some(theme().palette16[0])),
        ]);
        // The last palette entry resolves to a color too.
        vt.write(b"\r\n\x1b[4;58:5:255mz\x1b[0m");
        assert!(vt.frame().rows[1][0].underline_color.is_some());
    }

    #[test]
    fn pixel_mouse_reports_skip_only_the_same_pixel_after_a_press() {
        let size = (80, 2, 10.0, 20.0);
        let mut vt = Vt::new(80, 2);
        vt.write(b"\x1b[?1002h\x1b[?1016h");
        let left = Some(GHOSTTY_MOUSE_BUTTON_LEFT);
        assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, left, 0, 15.0, 5.0, size, true).is_empty());
        // The press's own pixel is no drag; a pixel over, in the same cell, is.
        assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 15.0, 5.0, size, true).is_empty());
        assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, left, 0, 16.0, 5.0, size, true).is_empty());
        assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_RELEASE, left, 0, 16.0, 5.0, size, false).is_empty());
    }

    #[test]
    fn any_motion_after_a_release_is_reported_once_it_moves() {
        let size = (80, 2, 10.0, 20.0);
        let mut vt = Vt::new(80, 2);
        vt.write(b"\x1b[?1003h\x1b[?1006h");
        let left = Some(GHOSTTY_MOUSE_BUTTON_LEFT);
        assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, left, 0, 15.0, 5.0, size, true).is_empty());
        assert!(!vt.encode_mouse(GHOSTTY_MOUSE_ACTION_RELEASE, left, 0, 15.0, 5.0, size, false).is_empty());
        assert!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 15.0, 5.0, size, false).is_empty());
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, 0, 35.0, 5.0, size, false), b"\x1b[<35;4;1M");
        // The modifiers of the motion are in it (Shift: 4).
        assert_eq!(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, GHOSTTY_MODS_SHIFT as GhosttyMods, 45.0, 5.0, size, false), b"\x1b[<39;5;1M");
    }

    #[test]
    fn underline_color_set_before_the_underline_appears_with_it() {
        let mut vt = Vt::new(20, 2);
        // 58 first, no underline yet: the color waits on the style, not the order.
        vt.write(b"\x1b[58:5:196ma\x1b[4:2mb\x1b[24mc\x1b[4md\x1b[58:2::1:2:3me\x1b[0m");
        let frame = vt.frame();
        let cells: Vec<_> = frame.rows[0][..5].iter().map(|c| (c.underline, c.underline_color)).collect();
        let (red, own) = (Some(Rgb(255, 0, 0)), Some(Rgb(1, 2, 3)));
        assert_eq!(cells, [(None, None), (Some(Underline::Double), red), (None, None), (Some(Underline::Single), red), (Some(Underline::Single), own)]);
    }

    #[test]
    fn kitty_placeholder_cache_tracks_writes_resize_and_viewport() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 7, 0);
        vt.write(b"\x1b[38;5;7m");
        vt.write(placeholder(0, 0, None).as_bytes());
        let first = vt.placements();
        assert_eq!(first, vt.placements());
        assert!(vt.placements_cache.borrow().is_some());
        vt.resize(20, 6, 16, 16);
        assert!(vt.placements_cache.borrow().is_none());
        assert_eq!(vt.placements()[0].width, 16);
        vt.write(b"\x1b[6;1H\n\n");
        assert!(vt.placements().is_empty());
        vt.scroll_viewport(-2);
        assert_eq!(vt.placements().len(), 1);
        vt.scroll_to_bottom();
        assert!(vt.placements().is_empty());
        vt.scroll_viewport(-2);
        assert_eq!(vt.placements().len(), 1);
        vt.write(b"\x1b_Ga=d,d=I,i=7,q=2\x1b\\");
        assert!(vt.placements().is_empty());
    }

    #[test]
    fn kitty_placeholders_repeat_enlarged_source_pixels_without_holes() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        vt.write(b"\x1b_Ga=T,U=1,f=24,i=7,s=1,v=1,c=4,r=4,q=2;/wAA\x1b\\\x1b[38;5;7m");
        for row in 0..4 {
            for col in 0..4 {
                vt.write(placeholder(row, col, None).as_bytes());
            }
            vt.write(b"\r\n");
        }
        let placements = vt.placements();
        assert_eq!(placements.len(), 4);
        for p in placements {
            assert_eq!(p.source, [0, 0, 1, 1]);
            assert_eq!((p.width, p.height), (32, 8));
        }
    }

    #[test]
    fn kitty_placeholders_use_the_fixed_layer_below_nonnegative_direct_images() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 8);
        virtual_image(&mut vt, 7, 1);
        vt.write(b"\x1b_Ga=p,U=1,i=7,p=1,c=8,r=4,z=10,q=2\x1b\\\x1b[38;5;7m");
        vt.write(placeholder(0, 0, None).as_bytes());
        vt.write(b"\x1b[H\x1b_Ga=T,f=24,i=8,s=1,v=1,z=1,q=2;/wAA\x1b\\");
        let placements = vt.placements();
        assert_eq!(placements.len(), 2);
        assert_eq!((placements[0].image, placements[0].z), (7, -1));
        assert_eq!((placements[1].image, placements[1].z), (8, 1));
    }

    #[test]
    fn kitty_placeholder_diacritics_match_the_vendored_table() {
        assert_eq!(kitty_placeholder_diacritic_index(0x305), Some(0));
        assert_eq!(kitty_placeholder_diacritic_index(0x1d244), Some(296));
        assert_eq!(kitty_placeholder_diacritic_index(0x301), None);
    }

    #[test]
    fn kitty_placeholders_center_images_without_stretching() {
        let mut vt = Vt::new(20, 6);
        vt.resize(20, 6, 8, 20);
        virtual_image(&mut vt, 7, 0);
        vt.write(b"\x1b[38;5;7m");
        vt.write(placeholder(1, 0, None).as_bytes());
        vt.write(placeholder(1, 1, None).as_bytes());
        let p = vt.placements();
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(p[0].source, [0, 0, 2, 2]);
        assert_eq!((p[0].width, p[0].height, p[0].offset), (16, 16, [0, 4]));
    }

    #[test]
    fn links_follow_wrapped_lines() {
        let mut vt = Vt::new(20, 4);
        vt.write(b"go https://example.com/a/long/path ok");
        let hit = vt.link_at(5, 1, found).unwrap();
        assert_eq!(hit.target, "https://example.com/a/long/path");
        assert_eq!(hit.spans, vec![(0, 3, 19), (1, 0, 13)]);
        assert_eq!(vt.link_at(1, 0, found), None);
        assert_eq!(vt.link_at(16, 1, found), None);
    }

    #[test]
    fn links_wrapped_out_of_view_keep_their_whole_text() {
        let mut vt = Vt::new(10, 2);
        vt.write(b"https://example.com/abcdefgh");
        // Three rows of link on a two-row screen: the first scrolled away.
        let hit = vt.link_at(2, 0, found).unwrap();
        assert_eq!(hit.target, "https://example.com/abcdefgh");
        assert_eq!(hit.spans, vec![(0, 0, 9), (1, 0, 7)]);
    }

    #[test]
    fn links_join_lines_a_program_broke() {
        let mut vt = Vt::new(20, 4);
        // Broken by the program, as Claude Code does: a newline, then indentation.
        vt.write(b"  see /tmp/abc/de\r\n  fg/x.png ok");
        let whole = |text: &str, at: usize, _| {
            let range = crate::links::find(text, at)?;
            (&text[range.clone()] == "/tmp/abc/defg/x.png").then_some(range)
        };
        for (col, row) in [(8, 0), (3, 1)] {
            let hit = vt.link_at(col, row, whole).unwrap();
            assert_eq!(hit.target, "/tmp/abc/defg/x.png");
            assert_eq!(hit.spans, vec![(0, 6, 16), (1, 2, 9)]);
        }
        // A word ending the line above stays out of it.
        let mut vt = Vt::new(16, 4);
        vt.write(b"> I think when\r\n  /tmp/abc/de\r\n  fg/x.png ok");
        let hit = vt.link_at(3, 1, whole).unwrap();
        assert_eq!(hit.spans, vec![(1, 2, 12), (2, 2, 9)]);
        assert_eq!(vt.link_at(3, 2, whole).unwrap().target, "/tmp/abc/defg/x.png");
        let mut vt = Vt::new(20, 4);
        vt.write(b"  see /tmp/abc/de\r\n  fg/x.png ok");
        // What reads as a link on its own line keeps it unless the join is one.
        let unjoined = |text: &str, at: usize, joined: bool| crate::links::find(text, at).filter(|_| !joined);
        assert_eq!(vt.link_at(8, 0, unjoined).unwrap().target, "/tmp/abc/de");
        assert_eq!(vt.link_at(13, 1, whole), None);
    }

    #[test]
    fn joined_lines_prefer_the_longest_link() {
        // Broken next to slashes: the first rows name folders that exist.
        let mut vt = Vt::new(15, 4);
        vt.write(b"  /Users/me/ab\r\n  /Workspace/o\r\n  /x.rs end");
        let exists = |text: &str, at: usize, _| {
            let range = crate::links::find(text, at)?;
            ["/Users/me/ab", "/Users/me/ab/Workspace/o", "/Users/me/ab/Workspace/o/x.rs"].contains(&&text[range.clone()]).then_some(range)
        };
        for (col, row) in [(4, 0), (4, 1), (3, 2)] {
            assert_eq!(vt.link_at(col, row, exists).unwrap().target, "/Users/me/ab/Workspace/o/x.rs");
        }
    }

    #[test]
    fn only_rows_reaching_the_edge_join() {
        let exists = |text: &str, at: usize, _| {
            let range = crate::links::find(text, at)?;
            ["src/", "src/vt.rs", "/tmp/ab", "/tmp/ab/cd/x.png"].contains(&&text[range.clone()]).then_some(range)
        };
        // A folder an agent lists, its files below: not one path.
        let mut vt = Vt::new(30, 4);
        vt.write(b"src/\r\n  vt.rs");
        assert_eq!(vt.link_at(1, 0, exists), None);
        assert_eq!(vt.link_at(3, 1, exists), None);
        // A blank line ends what a program broke.
        let mut vt = Vt::new(11, 4);
        vt.write(b"see /tmp/ab\r\n\r\n/cd/x.png");
        assert_eq!(vt.link_at(6, 0, exists).unwrap().target, "/tmp/ab");
    }

    #[test]
    fn joined_lines_tell_find() {
        let mut vt = Vt::new(26, 4);
        vt.write(b"Visit https://example.com\r\n  and then run it");
        // Glued, the URL would take in the word below it.
        assert_eq!(vt.link_at(3, 1, found).unwrap().target, "https://example.comand");
        let unjoined = |text: &str, at: usize, joined: bool| crate::links::find(text, at).filter(|_| !joined);
        assert_eq!(vt.link_at(3, 1, unjoined), None);
        assert_eq!(vt.link_at(8, 0, unjoined).unwrap().target, "https://example.com");
    }

    #[test]
    fn find_last_sees_the_link_returned() {
        let mut vt = Vt::new(6, 4);
        vt.write(b"  xx/a\r\n  b");
        let seen = std::cell::RefCell::new(String::new());
        // Joined, a shorter link than the row's own: the row's wins.
        let find = |text: &str, at: usize, joined: bool| {
            let range = if joined { at..at + 1 } else { crate::links::word(text, at)? };
            *seen.borrow_mut() = text[range.clone()].to_owned();
            Some(range)
        };
        assert_eq!(vt.link_at(3, 0, find).unwrap().target, "xx/a");
        assert_eq!(*seen.borrow(), "xx/a");
    }

    #[test]
    fn joins_that_leave_the_word_alone_skip_find() {
        let mut vt = Vt::new(13, 4);
        vt.write(b"one two three\r\nfour five six\r\nseven");
        let mut calls = 0;
        assert_eq!(vt.link_at(6, 1, |_: &str, _, _| { calls += 1; None }), None);
        assert_eq!(calls, 1);
    }

    fn found(text: &str, at: usize, _: bool) -> Option<std::ops::Range<usize>> {
        crate::links::find(text, at)
    }

    #[test]
    fn marked_links_open_their_uri() {
        let mut vt = Vt::new(30, 2);
        vt.write(b"see \x1b]8;;https://github.com/vjk7989/h0x-ADE-app\x1b\\the docs\x1b]8;;\x1b\\ now");
        let hit = vt.link_at(6, 0, found).unwrap();
        assert_eq!(hit.target, "https://github.com/vjk7989/h0x-ADE-app");
        assert_eq!(hit.spans, vec![(0, 4, 11)]);
        assert_eq!(vt.link_at(13, 0, found), None);
    }

    #[test]
    fn osc52_writes_start_disabled_until_the_setting_allows_them() {
        let mut vt = Vt::new(80, 24);
        vt.write(b"\x1b]52;c;aGk=\x07");
        assert_eq!(vt.take_clipboard(), [None, None]);
        vt.allow_clipboard_write(true);
        vt.write(b"\x1b]52;c;aGk=\x07");
        assert_eq!(vt.take_clipboard(), [Some("hi".into()), None]);
    }

    #[test]
    fn osc52_writes_are_decoded_and_bounded() {
        use base64::Engine;
        let mut vt = Vt::new(80, 24);
        vt.allow_clipboard_write(true);
        vt.write(b"\x1b]52;c;aGVs");
        assert_eq!(vt.take_clipboard(), [None, None]);
        vt.write(b"bG8=\x07");
        assert_eq!(vt.take_clipboard(), [Some("hello".into()), None]);
        vt.write(b"\x1b]52;c;8J+YgA==\x1b\\");
        assert_eq!(vt.take_clipboard(), [Some("😀".into()), None]);
        for selector in b"01234567" {
            vt.write(format!("\x1b]52;{};aGk=\x07", *selector as char).as_bytes());
            assert_eq!(vt.take_clipboard(), [Some("hi".into()), None]);
        }
        vt.write(b"\x1b]52;p;aGk=\x07");
        let expected = if cfg!(target_os = "linux") { Some("hi".into()) } else { None };
        assert_eq!(vt.take_clipboard(), [None, expected]);
        for sequence in [b"\x1b]52;c;?\x07".as_slice(), b"\x1b]52;c;%%%\x07", b"\x1b]52;c;/w==\x07", b"\x1b]52;s;aGk=\x07"] {
            vt.write(sequence);
            assert_eq!(vt.take_clipboard(), [None, None]);
            assert!(vt.take_replies().is_empty());
        }
        let limit = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; MAX_CLIPBOARD_BYTES]);
        vt.write(format!("\x1b]52;c;{limit}\x07").as_bytes());
        assert_eq!(vt.take_clipboard()[0].as_ref().map(String::len), Some(MAX_CLIPBOARD_BYTES));
        let huge = base64::engine::general_purpose::STANDARD.encode(vec![b'x'; MAX_CLIPBOARD_BYTES + 1]);
        vt.write(format!("\x1b]52;c;{huge}\x07").as_bytes());
        assert_eq!(vt.take_clipboard(), [None, None]);
        vt.write(b"\x1b]52;c;b2s=\x07");
        assert_eq!(vt.take_clipboard(), [Some("ok".into()), None]);
        vt.allow_clipboard_write(false);
        vt.write(b"\x1b]52;c;aGk=\x07");
        assert_eq!(vt.take_clipboard(), [None, None]);
        vt.allow_clipboard_write(true);
        vt.write(b"\x1b]52;c;YQ==\x07\x1b]52;c;Yg==\x07");
        assert_eq!(vt.take_clipboard(), [Some("b".into()), None]);
        vt.write(b"\x1b]52;c;YQ==\x07\x1b]52;c;\x07");
        assert_eq!(vt.take_clipboard(), [Some(String::new()), None]);
        vt.write(b"\x1b]52;p;\x1b\\");
        let expected = if cfg!(target_os = "linux") { Some(String::new()) } else { None };
        assert_eq!(vt.take_clipboard(), [None, expected]);
    }

    #[test]
    fn title_is_reported_once() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"\x1b]2;hello\x07");
        assert_eq!(vt.take_title().as_deref(), Some("hello"));
        assert_eq!(vt.take_title(), None);
    }

    #[test]
    fn absolute_scroll_refreshes_search_highlights_across_pages() {
        let mut vt = Vt::new(80, 24);
        vt.write(b"ONLY TOP NEEDLE\r\n");
        for line in 1..=2000 {
            vt.write(format!("nonmatching line {line}\r\n").as_bytes());
        }
        vt.start_search("NEEDLE");
        finish_search(&mut vt);
        assert_eq!(vt.search_progress().total, 1);
        assert!(vt.search_spans.is_empty());

        vt.scroll_to_row(0);
        assert_eq!(vt.search_spans.len(), 1);
        assert_eq!(vt.search_spans[0].row, 0);
        for row in [500, 1000, 1500] {
            vt.scroll_to_row(row);
            assert!(vt.search_spans.is_empty(), "stale highlights at row {row}");
            vt.scroll_to_top();
            assert_eq!(vt.search_spans.len(), 1, "missing top highlight after row {row}");
            assert_eq!(vt.search_spans[0].row, 0);
        }
    }

    #[test]
    fn scroll_to_top_reaches_the_oldest_line_and_bottom_returns() {
        let mut vt = Vt::new(20, 5);
        for line in 1..=50 {
            vt.write(format!("{line:04}\r\n").as_bytes());
        }
        let visible = |vt: &mut Vt| -> Vec<String> {
            vt.frame().rows.iter().map(|row| row.iter().map(|c| c.text.as_str()).collect::<String>()).collect()
        };
        vt.scroll_to_top();
        let top = visible(&mut vt);
        assert!(top[0].starts_with("0001"), "{top:?}");
        vt.scroll_to_bottom();
        let bottom = visible(&mut vt);
        assert!(bottom.iter().any(|row| row.starts_with("0050")), "{bottom:?}");
    }

    /// GHSA-jqr7-69mm-v35h: narrowing a page 65535 columns wide overflowed its
    /// 16-bit row count. The primary screen (reflowed) and the alternate screen
    /// (resized in place) must both narrow cleanly and keep working.
    #[test]
    fn a_terminal_65535_columns_wide_narrows_to_a_few_columns_and_keeps_working() {
        let text = |row: &[Cell]| row.iter().map(|c| c.text.as_str()).collect::<String>();
        for alt in [false, true] {
            for (rows, narrow) in [(4u16, 4u16), (4, 1), (1, 4)] {
                let case = format!("alt screen {alt}, {rows} rows, 65535 -> {narrow} columns");
                let mut vt = Vt::new(u16::MAX, rows);
                if alt {
                    vt.write(b"\x1b[?1049h");
                }
                vt.write(b"\x1b[1;31mabcdefgh\x1b[0m");
                vt.resize(narrow, rows, 8, 16);
                vt.scroll_to_top();
                let f = vt.frame();
                assert_eq!(f.rows.len(), rows as usize, "{case}");
                assert!(f.rows.iter().all(|row| row.len() == narrow as usize), "{case}");
                assert_eq!(text(&f.rows[0]), "abcdefgh"[..narrow as usize], "{case}: the oldest row keeps its text");
                assert!(f.rows[0][0].bold && f.rows[0][0].fg == theme().palette16[1], "{case}: and its style");
                let sb = vt.scrollbar();
                assert!(sb.total >= u64::from(rows) && sb.total <= 32, "{case}: {} rows after narrowing", sb.total);
                // Output after the narrowing still lands, and widening again works.
                vt.scroll_to_bottom();
                vt.write(b"\x1b[2J\x1b[Hok");
                vt.resize(80, rows, 8, 16);
                let f = vt.frame();
                assert!(f.rows.iter().all(|row| row.len() == 80), "{case}");
                // Widening may join "ok" to history it was wrapped from; the alternate
                // screen never reflows, so one column leaves "o" and "k" on two rows.
                let screen: Vec<String> = f.rows.iter().map(|row| text(row).trim_end().to_owned()).collect();
                assert!(screen.concat().contains("ok"), "{case}: {screen:?}");
            }
        }
    }

    /// GHSA-w9q4-5jvv-mcv4: a clear that scrolls the screen into a scrollback too
    /// small to keep it freed the page the cursor was on, and the cursor kept that
    /// page's style and hyperlink. Output alone does it, so the smallest setting
    /// and even smaller byte limits must stay sound and bounded.
    #[test]
    fn clearing_into_a_tiny_scrollback_with_a_styled_hyperlinked_cursor_stays_sound() {
        let original = crate::settings::get();
        crate::settings::set(crate::settings::Settings { scrollback_lines: crate::settings::SCROLLBACK_MIN, ..(*original).clone() });
        let mut vts = vec![("the smallest setting".to_owned(), Vt::new(80, 24))];
        crate::settings::set((*original).clone());
        assert_eq!(scrollback_limits(&vts[0].1), (1_000, 1_000_000));
        for bytes in [0usize, 1, 4096] {
            let vt = Vt::new(80, 24);
            unsafe { ok(ghostty_terminal_set(vt.term, GHOSTTY_TERMINAL_OPT_SCROLLBACK_MAX_BYTES, &bytes as *const _ as *const c_void), "scrollback_max_bytes") };
            vts.push((format!("{bytes} scrollback bytes"), vt));
        }
        for (case, vt) in &mut vts {
            for round in 0..300u32 {
                for line in 0..30u32 {
                    vt.write(format!("\x1b[3{}m{round:03} {line:02} {}\x1b[0m\r\n", line % 8, "y".repeat(60)).as_bytes());
                }
                // A styled cursor inside an OSC 8 link, then either clear that scrolls into scrollback.
                vt.write(format!("\x1b[1;4;38;2;1;2;3m\x1b]8;id=r{round};https://example.com/{round}\x1b\\").as_bytes());
                if round % 2 == 0 {
                    vt.write(b"\x1b[22J");
                } else {
                    // CSI 2 J scrolls too when the last row is a marked shell prompt.
                    vt.write(b"\x1b]133;A\x07$ \x1b]133;B\x07\x1b[2J");
                }
                // Printing, then restyling and closing the link, after the clear.
                vt.write(format!("\x1b[Hafter {round}").as_bytes());
                vt.write(b"\x1b[0m\x1b]8;;\x1b\\ plain");
            }
            vt.scroll_to_bottom();
            let f = vt.frame();
            let first: String = f.rows[0].iter().map(|c| c.text.as_str()).collect();
            assert!(first.starts_with("after 299 plain"), "{case}: {first:?}");
            assert!(f.rows[0][0].bold && f.rows[0][0].underline.is_some(), "{case}: the cursor's style survives the clear");
            assert!(!f.rows[0][10].bold && f.rows[0][10].underline.is_none(), "{case}: and ends where it was reset");
            assert_eq!(vt.link_at(0, 0, found).map(|hit| hit.target).as_deref(), Some("https://example.com/299"), "{case}");
            assert_eq!(vt.link_at(10, 0, found), None, "{case}: the link was closed");
            let sb = vt.scrollbar();
            let kept = sb.total - sb.len;
            assert!(kept < 2_000, "{case}: {kept} of ~16,000 rows kept");
        }
    }

    /// ghostty 1b8b3f55b: made wider without reflow, a page's rows move into the room left in
    /// the page before it until one's marks, styles or links no longer fit there. The cursor,
    /// viewport and selection on the rows that did move were left on a freed page. An
    /// 80-column page holds 573 to 598 rows (by the system's page size); the rows from line
    /// 611 on are the ones that soon do not fit.
    #[test]
    fn widening_without_reflow_keeps_cursor_viewport_and_selection_when_only_some_rows_move() {
        type Rich = fn(usize) -> String;
        let kinds: [(&str, Rich); 3] = [
            ("grapheme clusters", |_| "e\u{301}".repeat(50)),
            ("styles", |n| (0..12).map(|i| format!("\x1b[38;2;{};{i};1mx", n % 256)).collect::<String>() + "\x1b[0m"),
            ("links", |n| format!("\x1b]8;;http://a.example/{n}\x1b\\link\x1b]8;;\x1b\\")),
        ];
        // The rows around the ones that move.
        let texts = |vt: &Vt, first: u16| (first..(first + 40).min(vt.rows)).map(|r| vt.row_text(r).unwrap().trim_end().to_owned()).collect::<Vec<_>>();
        let steps: Vec<u16> = (81..=100).collect();
        let paths: [&[u16]; 4] = [&[100], &steps, &[60, 100], &[60, 80, 100]];
        for (kind, rich) in kinds {
            let lines: Vec<String> = (0..700).map(|n| if n < 611 { format!("line {n}") } else { format!("line {n} {}", rich(n)) }).collect();
            for widths in paths {
                // The alternate screen shows every line; the main one, not wrapping, the last 120.
                for (enter, rows, top) in [("\x1b[?1049h", 700u16, 0u16), ("\x1b[?7l", 120, 580)] {
                    for line in [599u16, 611, 630] {
                        let case = format!("{kind}, {rows} rows, cursor on line {line}, widths {widths:?}");
                        let mut vt = Vt::new(80, rows);
                        vt.write(enter.as_bytes());
                        vt.write(lines.join("\r\n").as_bytes());
                        vt.write(format!("\x1b[{};15H", line - top + 1).as_bytes());
                        let before = texts(&vt, 598 - top);
                        assert!(before[usize::from(line - 598)].starts_with(&format!("line {line}")), "{case}");
                        for &cols in widths {
                            vt.resize(cols, rows, 8, 16);
                        }
                        assert!(texts(&vt, 598 - top) == before, "{case}: the text changed");
                        assert_eq!(vt.frame().cursor_cell, Some((14, line - top)), "{case}");
                        vt.write(b"HERE");
                        assert!(vt.row_text(line - top).unwrap().contains("HERE"), "{case}");
                    }
                }
                // Scrolled back to a line that moves, with that line's text selected.
                for line in [599u16, 605, 650] {
                    let case = format!("{kind}, scrolled to line {line}, widths {widths:?}");
                    let mut vt = Vt::new(80, 24);
                    vt.write(b"\x1b[?7l");
                    vt.write(lines.join("\r\n").as_bytes());
                    vt.scroll_to_row(line.into());
                    vt.select(Select::Press, 0, 0, 2.0, 5.0, 10.0, 480.0);
                    vt.select(Select::Drag, 7, 0, 76.0, 5.0, 10.0, 480.0);
                    vt.select(Select::Release, 7, 0, 76.0, 5.0, 10.0, 480.0);
                    let (before, selected) = (texts(&vt, 0), format!("line {line}"));
                    assert!(before[0].starts_with(&selected), "{case}: {:?}", before[0]);
                    assert_eq!(vt.selection_text().as_ref(), Some(&selected), "{case}");
                    for &cols in widths {
                        vt.resize(cols, 24, 8, 16);
                    }
                    assert_eq!(vt.scrollbar().offset, u64::from(line), "{case}");
                    assert!(texts(&vt, 0) == before, "{case}: the text changed");
                    assert_eq!(vt.selection_text().as_ref(), Some(&selected), "{case}");
                    vt.scroll_to_bottom();
                    vt.write(b"\r\nend");
                    assert_eq!(vt.row_text(23).unwrap().trim_end(), "end", "{case}");
                }
            }
        }
    }

    /// Ghostty refuses terminals with zero rows or columns since 1.4
    /// (GHSA-hp9c-qp4q-cpw3): a zero size from the app never reaches it.
    #[test]
    fn a_zero_size_never_reaches_ghostty() {
        let shape = |vt: &mut Vt| {
            let f = vt.frame();
            (f.rows.len(), f.rows[0].len(), f.rows[0][0].text.clone())
        };
        let mut vt = Vt::new(0, 0);
        vt.write(b"x");
        assert_eq!(shape(&mut vt), (1, 1, "x".to_owned()));
        vt.resize(0, 5, 8, 16);
        vt.resize(5, 0, 8, 16);
        assert_eq!(shape(&mut vt), (1, 1, "x".to_owned()), "a zero resize is ignored");
        vt.resize(3, 2, 0, 0);
        let f = vt.frame();
        assert_eq!((f.rows.len(), f.rows[0].len()), (2, 3), "zero cell pixels still resize");
    }

    /// Kitty graphics keep the 128 MB store and take image data only from the
    /// output itself: a program (maybe on another machine) cannot make the app
    /// load a local file, a temporary file or shared memory.
    #[test]
    fn kitty_graphics_keep_their_limit_and_never_load_local_files() {
        use base64::Engine;
        let mut vt = Vt::new(20, 5);
        vt.resize(20, 5, 8, 16);
        let (mut limit, mut file, mut shared) = (0u64, true, true);
        unsafe {
            ok(ghostty_terminal_get(vt.term, GHOSTTY_TERMINAL_DATA_KITTY_IMAGE_STORAGE_LIMIT, &mut limit as *mut _ as *mut c_void), "get kitty storage limit");
            ok(ghostty_terminal_get(vt.term, GHOSTTY_TERMINAL_DATA_KITTY_IMAGE_MEDIUM_FILE, &mut file as *mut _ as *mut c_void), "get kitty file medium");
            ok(ghostty_terminal_get(vt.term, GHOSTTY_TERMINAL_DATA_KITTY_IMAGE_MEDIUM_SHARED_MEM, &mut shared as *mut _ as *mut c_void), "get kitty shared memory medium");
        }
        assert_eq!(limit, 128 << 20);
        assert!(!file && !shared);
        let icon = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/icons/h0x-ade-icon.png");
        let mut id = 20;
        for medium in ["f", "t", "s"] {
            for path in [icon, r"C:\Windows\System32\drivers\etc\hosts", r"\\server\share\image.png", "/etc/passwd", ""] {
                id += 1;
                let payload = base64::engine::general_purpose::STANDARD.encode(path);
                vt.write(format!("\x1b_Ga=T,t={medium},f=100,i={id};{payload}\x1b\\").as_bytes());
                assert!(vt.placements().is_empty(), "t={medium} {path:?}");
                assert!(vt.image_bgra(id, [0, 0, 1, 1]).is_none(), "t={medium} {path:?}");
                let reply = String::from_utf8_lossy(&vt.take_replies()).into_owned();
                assert!(!reply.contains("OK"), "t={medium} {path:?}: {reply:?}");
            }
        }
        // Direct data still works after the refusals.
        vt.write(b"\x1b_Ga=T,f=100,i=7,q=2;iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==\x1b\\");
        assert_eq!(vt.placements().len(), 1);
    }

    /// A black 1-bit PNG; without its rows it is only a header and an empty data chunk.
    fn black_png(width: u32, height: u32, rows: bool) -> Vec<u8> {
        use std::io::Write;
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(&mut bytes, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::One);
        let mut writer = encoder.write_header().unwrap();
        if rows {
            let mut stream = writer.stream_writer().unwrap();
            let row = vec![0; width.div_ceil(8) as usize];
            for _ in 0..height {
                stream.write_all(&row).unwrap();
            }
            stream.finish().unwrap();
        } else {
            writer.write_chunk(png::chunk::IDAT, &[]).unwrap();
        }
        drop(writer);
        bytes
    }

    /// The size and pixels `decode_png` gives; None if it refuses.
    fn decoded(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
        let mut out = GhosttySysImage { width: 0, height: 0, data: std::ptr::null_mut(), data_len: 0 };
        unsafe {
            if !decode_png(std::ptr::null_mut(), std::ptr::null(), png.as_ptr(), png.len(), &mut out) {
                assert!(out.data.is_null(), "a refused image leaves nothing behind");
                return None;
            }
            let pixels = std::slice::from_raw_parts(out.data, out.data_len).to_vec();
            ghostty_free(std::ptr::null(), out.data, out.data_len);
            Some((out.width, out.height, pixels))
        }
    }

    #[test]
    fn a_png_is_decoded_up_to_the_side_limit_and_refused_past_it() {
        for (width, height) in [(1, 1), (10_000, 1), (1, 10_000)] {
            let (w, h, pixels) = decoded(&black_png(width, height, true)).unwrap_or_else(|| panic!("{width}x{height} refused"));
            assert_eq!((w, h), (width, height));
            assert!(pixels == [0, 0, 0, 255].repeat(10_000.min(width as usize * height as usize)), "{width}x{height}");
        }
        // Whole pictures: only their size can refuse them.
        for (width, height) in [(10_001, 1), (1, 10_001)] {
            assert!(decoded(&black_png(width, height, true)).is_none(), "{width}x{height}");
        }
        for (width, height) in [(u32::MAX, 1), (1, u32::MAX), (u32::MAX, u32::MAX), (i32::MAX as u32, i32::MAX as u32)] {
            assert!(decoded(&black_png(width, height, false)).is_none(), "{width}x{height}");
        }
    }

    /// Each picture is whole, so only the storage limit can refuse it; its 4 MB of rows pack into a few KB.
    #[test]
    fn a_png_past_the_image_storage_limit_is_refused_within_the_side_limit() {
        // One pixel too many, one row too many, and the largest side.
        for (width, height) in [(8_283, 4_051), (8_192, 4_097), (10_000, 3_356)] {
            assert!(width <= MAX_PNG_SIDE && height <= MAX_PNG_SIDE);
            assert!(u64::from(width) * u64::from(height) * 4 > IMAGE_STORAGE_LIMIT);
            assert!(decoded(&black_png(width, height, true)).is_none(), "{width}x{height}");
        }
        assert_eq!(8_283 * 4_051 * 4, IMAGE_STORAGE_LIMIT + 4);
    }

    #[test]
    fn an_empty_broken_or_truncated_png_is_refused() {
        let whole = black_png(64, 64, true);
        assert!(decoded(&whole).is_some());
        // Up to the end of the picture data: what is after it (the end chunk) is not needed.
        let data_end = whole.len() - 12;
        for end in [0, 1, 8, 20, 33, 40, data_end - 5] {
            assert!(decoded(&whole[..end]).is_none(), "the first {end} bytes");
        }
        let mut broken = whole.clone();
        broken[16] ^= 1;
        assert!(decoded(&broken).is_none(), "a header that does not match its checksum");
        assert!(decoded(b"GIF89a").is_none());
        assert!(decoded(&black_png(64, 64, false)).is_none(), "no picture data");
    }

    #[test]
    fn a_refused_png_draws_nothing_and_the_next_small_image_still_draws() {
        use base64::Engine;
        let mut vt = Vt::new(20, 5);
        vt.resize(20, 5, 8, 16);
        let mut show = |id: u32, png: &[u8]| {
            let data = base64::engine::general_purpose::STANDARD.encode(png);
            vt.write(format!("\x1b_Ga=T,f=100,i={id};{data}\x1b\\").as_bytes());
            let drawn = vt.placements().iter().any(|p| p.image == id);
            (drawn, String::from_utf8(vt.take_replies()).unwrap().contains("OK"))
        };
        for (id, png) in [(1, black_png(10_001, 1, true)), (2, black_png(u32::MAX, u32::MAX, false)), (3, b"not a png".to_vec()), (4, Vec::new())] {
            assert_eq!(show(id, &png), (false, false), "image {id}");
        }
        assert_eq!(show(5, &black_png(8, 8, true)), (true, true));
    }

    /// Core reads 7501 reports and answers `7501;?` itself. Should one reach the
    /// app's screen it shows nothing, and the app never answers a second time.
    #[test]
    fn osc_7501_reports_and_questions_leave_no_text_and_no_reply() {
        let mut vt = Vt::new(20, 2);
        vt.write(b"a\x1b]7501;state=working\x1b\\b\x1b]7501;?\x1b\\c\x1b]7501;?\x07d\x1b]7501;\x07e\x1b]7501;state=\xff\xfe\x1b\\f");
        let first: String = vt.frame().rows[0].iter().map(|c| c.text.as_str()).collect();
        assert_eq!(first.trim_end(), "abcdef");
        assert!(vt.take_replies().is_empty());
        assert_eq!(vt.take_title(), None);
    }

    #[test]
    fn logical_line_joins_soft_wrapped_rows_and_names_the_last_row() {
        let mut vt = Vt::new(10, 4);
        vt.write(b"abcdefghijklmnopqrstuvw\r\nnext");
        assert_eq!(vt.logical_line(0), Some(("abcdefghijklmnopqrstuvw".to_owned(), 2)));
        assert_eq!(vt.logical_line(1), Some(("abcdefghijklmnopqrstuvw".to_owned(), 2)), "any row of the line");
        assert_eq!(vt.logical_line(2), Some(("abcdefghijklmnopqrstuvw".to_owned(), 2)));
        assert_eq!(vt.logical_line(3), Some(("next".to_owned(), 3)));
        assert!(vt.row_wraps(0) && vt.row_wraps(1) && !vt.row_wraps(2) && !vt.row_wraps(3));
        assert_eq!(vt.logical_line(4), None);
        assert!(!vt.row_wraps(9));
    }

    #[test]
    fn a_key_selection_follows_the_cursor_and_ends_when_its_row_changes() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"> ab  ");
        assert!(vt.key_select(-1) && vt.key_select(-1) && vt.key_select(-1));
        assert_eq!(vt.selection_text(), None, "nothing is highlighted before the cursor moves");
        vt.write(b"\x1b[3D");
        vt.follow_key_selection();
        assert_eq!(vt.selection_text().as_deref(), Some("b  "), "spaces stay");
        assert_eq!(vt.keyed.as_ref().map(|k| k.presses), Some(-3));
        vt.write(b"\x1b[3C");
        vt.follow_key_selection();
        assert_eq!(vt.selection_text(), None, "back where it began");
        vt.write(b"\x1b[2D");
        vt.follow_key_selection();
        assert_eq!(vt.selection_text().as_deref(), Some("  "));
        vt.write(b"x");
        vt.follow_key_selection();
        assert!(vt.key_strayed() && vt.selection_text().is_none(), "the row changed");
        vt.drop_strayed_selection();
        assert!(vt.keyed.is_none());

        // Another row, a resize and the scrollback end it too.
        let ends: [fn(&mut Vt); 3] = [|vt| vt.write(b"\r\n"), |vt| vt.resize(30, 3, 9, 18), |vt| vt.scroll_viewport(-1)];
        for end in ends {
            let mut vt = Vt::new(20, 3);
            vt.write(b"1\r\n2\r\n3\r\n4\r\nabc");
            assert!(vt.key_select(-1));
            vt.write(b"\x1b[D");
            vt.follow_key_selection();
            assert_eq!(vt.selection_text().as_deref(), Some("c"));
            end(&mut vt);
            vt.follow_key_selection();
            assert!(vt.selection_text().is_none());
            vt.drop_strayed_selection();
            assert!(vt.keyed.is_none());
        }
    }

    #[test]
    fn a_key_selection_is_the_text_between_the_cursors_in_every_script_and_at_the_edges() {
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        // (columns, screen, presses, the program's answer, what is highlighted, whether that is one character a press)
        let cases: &[(u16, &str, i32, &str, Option<&str>, bool)] = &[
            (12, "", -1, "", None, false),
            (12, "", 1, "", None, false),
            (12, "hello\r", -1, "", None, false),
            (12, "hello\r", 2, "\x1b[2C", Some("he"), true),
            (12, "ab\x1b[1;6H", -3, "\x1b[3D", Some("   "), true),
            (6, "hello", -1, "\x1b[D", Some("o"), true),
            (6, "hello!\x1b[1;1H", 5, "\x1b[5C", Some("hello"), true),
            (6, "hello world", -2, "\x1b[2D", Some("ld"), true),
            (12, "a\u{4f60}\u{597d}b", -3, "\x1b[5D", Some("\u{4f60}\u{597d}b"), true),
            (12, "ae\u{301}x", -2, "\x1b[2D", Some("e\u{301}x"), true),
            (12, "\u{5e9}\u{5dc}\u{5d5}\u{5dd}", -2, "\x1b[2D", Some("\u{5d5}\u{5dd}"), true),
            (12, "a\tb", -2, "\x1b[8D", Some("       b"), false),
            (12, &format!("\x1b[?2027ha{family}b"), -2, "\x1b[3D", Some(&format!("{family}b")), true),
        ];
        for (cols, screen, presses, answer, text, answered) in cases {
            let mut vt = Vt::new(*cols, 3);
            vt.write(screen.as_bytes());
            for _ in 0..presses.abs() {
                assert!(vt.key_select(presses.signum()), "{screen:?}");
            }
            vt.write(answer.as_bytes());
            vt.follow_key_selection();
            assert_eq!((vt.selection_text().as_deref(), vt.key_answered()), (*text, *answered), "{screen:?} {presses}");
        }
    }

    /// The cursor stands on a full row's last character until another one is typed.
    #[test]
    fn a_key_selection_from_the_end_of_a_full_row_takes_its_last_character() {
        let mut vt = Vt::new(5, 3);
        vt.write(b"hello");
        assert!(vt.key_select(-1));
        vt.write(b"\x1b[1;5H");
        vt.follow_key_selection();
        assert_eq!(vt.selection_text().as_deref(), Some("o"));
    }

    #[test]
    fn row_text_reads_the_viewport_rows_and_nothing_past_them() {
        let mut vt = Vt::new(10, 3);
        assert_eq!(vt.row_text(0).as_deref(), Some(" ".repeat(10).as_str()), "a blank row is spaces");
        for row in [3, 4, u16::MAX] {
            assert_eq!(vt.row_text(row), None, "{row}");
        }
        vt.write("ab\r\n\u{4f60}x\r\ne\u{301}\tz".as_bytes());
        assert_eq!(vt.row_text(0).as_deref(), Some("ab        "));
        let wide = vt.row_text(1).unwrap();
        assert!(wide.starts_with("\u{4f60}x"), "a wide character is one character: {wide:?}");
        assert_eq!(wide.chars().count(), 9, "its spacer cell adds nothing: {wide:?}");
        let marks = vt.row_text(2).unwrap();
        assert!(marks.starts_with("e\u{301}"), "{marks:?}");
        assert!(marks.trim_end().ends_with('z') && !marks.contains('\t'), "a tab is blank cells: {marks:?}");
    }

    #[test]
    fn row_text_follows_the_viewport_through_the_scrollback() {
        let mut vt = Vt::new(20, 5);
        for line in 1..=50 {
            vt.write(format!("{line:04}\r\n").as_bytes());
        }
        let rows = |vt: &Vt| (0..vt.rows).filter_map(|r| vt.row_text(r)).collect::<Vec<_>>();
        assert!(rows(&vt).iter().any(|r| r.starts_with("0050")), "{:?}", rows(&vt));
        vt.scroll_to_top();
        assert!(vt.row_text(0).unwrap().starts_with("0001"), "{:?}", rows(&vt));
        assert!(vt.row_text(4).unwrap().starts_with("0005"), "{:?}", rows(&vt));
        vt.scroll_viewport(1);
        assert!(vt.row_text(0).unwrap().starts_with("0002"), "{:?}", rows(&vt));
        vt.scroll_viewport(-100);
        assert!(vt.row_text(0).unwrap().starts_with("0001"), "never above the oldest line");
        vt.scroll_to_bottom();
        assert!(rows(&vt).iter().any(|r| r.starts_with("0050")), "{:?}", rows(&vt));
        assert_eq!(rows(&vt).len(), 5);
    }

    #[test]
    fn visible_lines_join_wrapped_rows_and_leave_out_concealed_lines() {
        let texts = |vt: &Vt| vt.visible_lines().iter().map(|l| l.text.trim_end().to_owned()).collect::<Vec<_>>();
        assert_eq!(texts(&Vt::new(10, 3)), ["", "", ""]);
        let mut vt = Vt::new(10, 5);
        vt.write("abcdefghijklm\r\n\x1b[8mno\x1b[0m pe\r\n\u{65e5}x".as_bytes());
        assert_eq!(texts(&vt), ["abcdefghijklm", "\u{65e5}x", ""]);
        let lines = vt.visible_lines();
        let spot = |line: usize, i: usize| {
            let s = &lines[line].spots[i];
            (s.y, s.x, s.width, s.byte)
        };
        assert_eq!((spot(0, 9), spot(0, 10)), ((0, 9, 1, 9), (1, 0, 1, 10)));
        assert_eq!((spot(1, 0), spot(1, 1)), ((3, 0, 2, 0), (3, 2, 1, 3)));
        // One concealed cell on the second row takes the whole line.
        let mut vt = Vt::new(10, 3);
        vt.write(b"abcdefghijkl\x1b[8mm");
        assert_eq!(texts(&vt), [""]);
    }

    #[test]
    fn visible_lines_count_rows_from_the_top_of_a_scrolled_back_viewport() {
        let mut vt = Vt::new(10, 3);
        for line in 1..=20 {
            vt.write(format!("{line:04}\r\n").as_bytes());
        }
        vt.scroll_to_top();
        vt.scroll_viewport(1);
        let lines = vt.visible_lines();
        assert_eq!(lines.iter().map(|l| (l.text.trim_end(), l.spots[0].y)).collect::<Vec<_>>(), [("0002", 0), ("0003", 1), ("0004", 2)]);
    }
}
