//! A pane showing one core terminal: bytes in from the core, frames drawn
//! with GPUI, keys and mouse encoded by libghostty-vt and sent back.

use crate::core_link::{Core, Stream};
use crate::hints::{self, Hint, Typed};
use crate::vt::{self, CursorShape, Rgb, Select, Vt};
use ghostty_sys::*;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_base::input::{Input, InputEditorStyle, InputEvent, InputState};
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::collections::HashMap;
use std::future::Future;
use std::task::Poll;
use crate::links;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

const OUTPUT_TIME_PER_TURN: Duration = Duration::from_millis(6);

fn output_turn(
    first: Stream,
    rx: &async_channel::Receiver<Stream>,
    budget: Duration,
) -> impl Iterator<Item = Stream> + '_ {
    let deadline = Instant::now() + budget;
    let mut first = Some(first);
    let mut ended = false;
    std::iter::from_fn(move || {
        let item = if let Some(first) = first.take() {
            first
        } else {
            // Released cores send frames of at most 16 KiB; a turn can overshoot by one frame.
            if ended || Instant::now() >= deadline { return None; }
            rx.try_recv().ok()?
        };
        ended = !matches!(item, Stream::Data(_));
        Some(item)
    })
}

fn pad() -> (f32, f32) {
    let p = crate::settings::get().terminal_padding;
    let zoom = crate::settings::zoom();
    (p[0] * zoom, p[1] * zoom)
}

pub(crate) fn grid_size(bounds: Size<Pixels>, cell: Size<Pixels>) -> (u16, u16) {
    let (px_, py_) = pad();
    let cols = ((f32::from(bounds.width) - 2.0 * px_) / f32::from(cell.width)).floor().max(2.0) as u16;
    let rows = ((f32::from(bounds.height) - 2.0 * py_) / f32::from(cell.height)).floor().max(1.0) as u16;
    (cols, rows)
}

pub fn hsla(c: Rgb) -> Hsla {
    Rgba { r: c.0 as f32 / 255.0, g: c.1 as f32 / 255.0, b: c.2 as f32 / 255.0, a: 1.0 }.into()
}

#[derive(Clone, Debug, PartialEq)]
enum LinkTarget {
    External(links::Target),
    Terminal(String),
}

pub enum TerminalEvent {
    Peek(String),
    /// A text file clicked: HyperOx's editor shows it.
    OpenFile(std::path::PathBuf, Option<u32>),
    TitleChanged,
    /// The program ended.
    Ended,
    /// The person asks for the sleeping terminal.
    Wake,
    /// Right-click where the program doesn't take the mouse: the pane menu.
    ContextMenu(Point<Pixels>),
    /// Something the person asked for failed: an error toast.
    Notice { title: String, body: String },
}

/// What the canvas closures need, shared outside the entity so prepaint can resize.
struct Grid {
    vt: Vt,
    core: Arc<Core>,
    channel: Option<u32>,
    attach_ready: bool,
    fit_ready: Option<async_channel::Sender<()>>,
    cell: Size<Pixels>,
    /// The window's scale factor, from the last prepaint. Programs see cells,
    /// images and pixel mouse reports in device pixels, as in Ghostty.
    scale: f32,
    /// The cell in device pixels the local screen was sized with.
    vt_cell: (u32, u32),
    /// The colors and device-pixel cell size the core was last told.
    told_display: Option<DisplayFacts>,
    /// Top-left of the cell grid in window coordinates, from the last paint.
    origin: Point<Pixels>,
    buttons_down: Vec<MouseButton>,
    /// Kitty images uploaded for drawing, by (image, generation, source rect).
    images: HashMap<(u32, u64, [u32; 4]), Arc<RenderImage>>,
    /// Where the pointer is over the pane.
    hover: Option<Point<Pixels>>,
    /// When the view last scrolled by wheel, page click or command: the scrollbar shows plainly for a while after.
    scrolled_at: Option<Instant>,
    /// The copy chip drawn on the hovered command line last paint, and its row.
    chip: Option<(Bounds<Pixels>, u16)>,
    /// The link under the pointer to underline: (row, first column, last column).
    link_spans: vt::Spans,
    /// Hint labels to draw: how many letters are typed, and each (row, column, label).
    labels: (usize, Vec<(u16, u16, String)>),
    /// Text an input method is still composing ("nihao" before "\u{4f60}\u{597d}"),
    /// drawn at the cursor; the program sees only the finished text.
    marked: Option<String>,
    /// The cursor's cell in window coordinates, from the last paint: where the
    /// input method puts its candidate window.
    cursor_at: Option<Bounds<Pixels>>,
    /// The scroll thumb's grabbable lane from the last paint, in window
    /// coordinates (wider than the few px drawn).
    thumb: Option<Bounds<Pixels>>,
    track: Option<Bounds<Pixels>>,
    /// Each row's drawing by position, kept while the row is the same (`Rc`).
    painted: Vec<(Rc<Vec<vt::Cell>>, Vec<RowOp>, Option<usize>)>,
    /// Font size, cell size, font, loaded fonts and ligature setting used to draw.
    painted_with: (u32, Size<Pixels>, String, u64, bool),
}

/// Open hints: they hold the keyboard until one is chosen or they close.
struct Hinting {
    hints: Vec<Hint>,
    /// The first letter typed of a two-letter label.
    first: Option<char>,
    /// Shift chose a marked link: `hints` holds it alone, its real address shows, and Enter opens it.
    confirm: bool,
    /// Labels whose text output has removed.
    gone: Vec<String>,
    /// Output came since the places were last checked.
    stale: bool,
    /// The grid and cell they were found on: another one closes them.
    size: (u16, u16, Size<Pixels>),
    /// Losing the focus or the window closes them.
    _closes: [Subscription; 2],
}

/// What a sleeping terminal shows in place of its screen.
#[derive(Clone, PartialEq)]
pub struct Asleep {
    pub name: String,
    pub folder: String,
    pub comes_back: String,
    pub error: Option<String>,
    pub waking: bool,
}

/// Typed while a copy waits for the program: it goes on after the copy, in this order.
enum Held {
    Bytes(Vec<u8>),
    Paste,
    PasteImage,
    Hints(AnyWindowHandle),
}

pub struct TerminalView {
    asleep: Option<Asleep>,
    pub address: String,
    pub title: String,
    pub ended: Option<String>,
    /// The core connection dropped; waiting to reattach.
    pub lost: bool,
    /// A left-button selection drag is in progress.
    selecting: bool,
    /// A scroll thumb drag is: the px into the thumb it was grabbed at.
    scrollbar_grab: Option<f32>,
    selection_pointer: Point<Pixels>,
    selection_scroll: Option<Task<()>>,
    /// The terminal's folder, for links to relative paths.
    pub cwd: Option<PathBuf>,
    /// How the program in this pane reads a dropped path.
    pub quoting: Quoting,
    /// The pane runs Claude Code, whose full-screen view keeps the cursor on its caret.
    pub claude: bool,
    /// When the last select key went to the program.
    selected_at: Option<Instant>,
    /// A select key was the last thing typed: the next copy key is not the program's.
    armed: bool,
    /// The copy key was taken and may still be down: its repeats are not the program's either.
    taken: bool,
    /// A copy key pressed during the wait is on its way to the program, behind the copy.
    after_copy: bool,
    /// A copy key waiting for the program to answer the select keys.
    copying: Option<Task<()>>,
    held: RefCell<Vec<Held>>,
    /// Ends a key selection once output has been quiet with the cursor elsewhere.
    settling: Option<Task<()>>,
    /// The link under the pointer while the link modifier is held.
    link: Option<LinkTarget>,
    /// The line the link `link_at` last found names in its file (`file.rs:12`).
    link_line: Cell<Option<u32>>,
    /// The "Ctrl+click to open" hint, while the pointer rests on a link without the modifier.
    link_hint: Option<String>,
    /// The cell the hint was last armed for: it resolves again only when the pointer enters another.
    hint_cell: Option<(u16, u16)>,
    hint_task: Option<Task<()>>,
    /// Right-clicks go to the program when it takes the mouse (Shift: the menu).
    pub right_click_to_program: bool,
    /// Files on their way to this terminal's machine for over a second: what
    /// the pane says meanwhile, by send.
    sending: Vec<(u64, &'static str)>,
    grid: Rc<RefCell<Grid>>,
    focus: FocusHandle,
    was_focused: bool,
    /// The window frame this terminal was last put on screen in (`FRAME`).
    shown_in: Cell<u64>,
    /// When the person last typed here: output right after is shown at once.
    typed_at: Cell<Option<Instant>>,
    /// What the person last put in by hand (keys, an input method, a paste,
    /// dropped files): when, and whether it ended in a space or a line end.
    pub(crate) by_hand: Cell<Option<(Instant, bool)>>,
    /// What went to the program, one entry a send.
    #[cfg(test)]
    pub(crate) sent: RefCell<Vec<Vec<u8>>>,
    /// Scrolled this gesture, in lines, toward the next whole one.
    scrolled: Point<f32>,
    /// Wheel lines still to scroll, one line at a time (see `ScrollAnim`).
    scroll_anim: RefCell<ScrollAnim>,
    scroll_task: Option<Task<()>>,
    hinting: Option<Hinting>,
    /// The key that closed the hints, and when it was last seen: its repeats are not the program's.
    done_key: Option<(String, Instant)>,
    /// Linux only: forgets `done_key` once its release proves not to be a repeat's.
    done_release: Option<Task<()>>,
    /// When a paste or `send:` key that closed the hints last ran: nor are its repeats.
    done_action: Option<Instant>,
    /// The last wheel event of a gesture that closed hints.
    wheel_held: Option<Instant>,
    /// When output took the last label: keys on their way to it are not the program's.
    gone_at: Option<Instant>,
    /// When the chip last showed (`COPIED_SHOWN`), and the timer that hides it.
    copied_at: Option<Instant>,
    /// What the chip says instead of "Copied".
    chip_says: Option<String>,
    copied_task: Option<Task<()>>,
    scrollbar_task: Option<Task<()>>,
    /// Search UI and query belong to this terminal view, not the window. Each
    /// terminal in a tab therefore keeps its own query and match position.
    search_open: bool,
    /// Restore the last keyboard target when returning to this pane.
    search_keys: bool,
    search_query: String,
    search_input: Option<Entity<InputState>>,
    pending_search_nav: Option<bool>,
    search_task: Option<Task<()>>,
    attach_deadline: Instant,
    _render_hold: Option<(Instant, Task<()>)>,
    _reader: Option<Task<()>>,
}

thread_local! {
    /// Terminals with output waiting for the next tick of the output clock.
    static OUTPUT_CLOCK: RefCell<Vec<WeakEntity<TerminalView>>> = const { RefCell::new(Vec::new()) };
}

/// The window's frame number, counted where the window renders.
static FRAME: AtomicU64 = AtomicU64::new(0);

pub fn next_frame() {
    FRAME.fetch_add(1, Ordering::Relaxed);
}

pub fn flush_output_clock(cx: &mut gpui::App) {
    for view in OUTPUT_CLOCK.with(|c| std::mem::take(&mut *c.borrow_mut())) {
        let _ = view.update(cx, |_, cx| cx.notify());
    }
}

impl EventEmitter<TerminalEvent> for TerminalView {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DisplayFacts {
    fg: Rgb,
    bg: Rgb,
    cursor: Rgb,
    /// In device pixels, what the core reports to programs (CSI 14t, 16t).
    cell: (u32, u32),
}

/// Only send changed facts; a theme switch need not change the cell size.
fn display_update(told: &mut Option<DisplayFacts>, theme: &vt::Theme, cell: (u32, u32)) -> Option<serde_json::Value> {
    let facts = DisplayFacts { fg: theme.fg, bg: theme.bg, cursor: theme.cursor, cell };
    if *told == Some(facts) {
        return None;
    }
    *told = Some(facts);
    let hex = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
    Some(json!({"fg": hex(facts.fg), "bg": hex(facts.bg), "cursor": hex(facts.cursor), "cell": [cell.0, cell.1]}))
}

pub fn initial_display(window: &Window) -> serde_json::Value {
    display_update(&mut None, &vt::theme(), device_cell(cell_size(window), window.scale_factor())).unwrap()
}

impl Grid {
    fn ready_to_attach(&mut self) {
        self.attach_ready = true;
        if let Some(ready) = self.fit_ready.take() {
            let _ = ready.try_send(());
        }
    }

    fn refresh_theme(&mut self, theme: &vt::Theme, cell: (u32, u32)) {
        self.vt.set_theme(theme.clone());
        if let Some(chan) = self.channel
            && let Some(facts) = display_update(&mut self.told_display, theme, cell)
        {
            self.core.facts(chan, &facts);
        }
    }

    /// Sizes the screen to `cols` x `rows` of `cell` at `scale`; the program hears of a change.
    fn fit(&mut self, cols: u16, rows: u16, cell: Size<Pixels>, scale: f32) {
        self.cell = cell;
        self.scale = scale;
        let dev = device_cell(cell, scale);
        // Before the size, so a program woken by it asks for the new cell.
        self.refresh_theme(&vt::theme(), dev);
        self.ready_to_attach();
        if (cols, rows) == (self.vt.cols, self.vt.rows) && dev == self.vt_cell {
            return;
        }
        self.vt.resize(cols, rows, dev.0, dev.1);
        self.vt_cell = dev;
        if let Some(chan) = self.channel {
            self.core.resize(chan, cols, rows);
            // Mode 2048 programs wait for this report, not SIGWINCH.
            let replies = self.vt.take_replies();
            self.core.automatic_input(chan, &replies);
        }
    }
}

/// A cell in device pixels.
fn device_cell(cell: Size<Pixels>, scale: f32) -> (u32, u32) {
    let px = |v: Pixels| (f32::from(v) * scale).round().max(1.0) as u32;
    (px(cell.width), px(cell.height))
}

// Held-button events belong to the pane that received the press.
fn track_mouse_button(buttons: &mut Vec<MouseButton>, action: GhosttyMouseAction, button: Option<MouseButton>) -> bool {
    if let Some(button) = button {
        if action == GHOSTTY_MOUSE_ACTION_PRESS {
            if !buttons.contains(&button) {
                buttons.push(button);
            }
        } else if !buttons.contains(&button) {
            return false;
        } else if action == GHOSTTY_MOUSE_ACTION_RELEASE {
            buttons.retain(|b| *b != button);
        }
    }
    true
}

impl TerminalView {
    /// Waits for pane layout before replay, bounded so an unpainted view still attaches.
    pub fn attach(core: Arc<Core>, address: String, size_hint: (u16, u16), cx: &mut Context<Self>) -> Self {
        let attach_deadline = cx.background_executor().now() + Duration::from_millis(100);
        let mut view = TerminalView {
            asleep: None,
            address: address.clone(),
            title: address.clone(),
            ended: None,
            lost: false,
            selecting: false,
            scrollbar_grab: None,
            selection_pointer: Point::default(),
            selection_scroll: None,
            cwd: None,
            quoting: Quoting::default(),
            claude: false,
            selected_at: None,
            armed: false,
            taken: false,
            after_copy: false,
            copying: None,
            held: RefCell::default(),
            settling: None,
            link: None,
            link_line: Cell::new(None),
            link_hint: None,
            hint_cell: None,
            hint_task: None,
            right_click_to_program: false,
            sending: Vec::new(),
            grid: Rc::new(RefCell::new(Grid {
                vt: Vt::new(size_hint.0.max(2), size_hint.1.max(1)),
                core: core.clone(),
                channel: None,
                attach_ready: false,
                fit_ready: None,
                cell: size(px(9.0), px(18.0)),
                scale: 1.0,
                vt_cell: (9, 18),
                told_display: None,
                origin: Point::default(),
                buttons_down: Vec::new(),
                images: HashMap::new(),
                hover: None,
                scrolled_at: None,
                chip: None,
                link_spans: Vec::new(),
                labels: Default::default(),
                marked: None,
                cursor_at: None,
                thumb: None,
                track: None,
                painted: Vec::new(),
                painted_with: (0, Size::default(), String::new(), 0, false),
            })),
            focus: cx.focus_handle(),
            was_focused: false,
            shown_in: Cell::new(0),
            typed_at: Cell::new(None),
            by_hand: Cell::new(None),
            #[cfg(test)]
            sent: Default::default(),
            scrolled: point(0.0, 0.0),
            scroll_anim: RefCell::new(ScrollAnim::default()),
            scroll_task: None,
            hinting: None,
            done_key: None,
            done_release: None,
            done_action: None,
            wheel_held: None,
            gone_at: None,
            copied_at: None,
            chip_says: None,
            copied_task: None,
            scrollbar_task: None,
            search_open: false,
            search_keys: false,
            search_query: String::new(),
            search_input: None,
            pending_search_nav: None,
            search_task: None,
            attach_deadline,
            _render_hold: None,
            _reader: None,
        };
        view.connect(core, cx);
        view
    }

    /// Attaches to the same terminal on a (new) core connection.
    pub fn reattach(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        if matches!(self.ended.as_deref(), Some("exited" | "killed" | "finished")) {
            return;
        }
        self.ended = None;
        self.lost = false;
        self.close_hints(cx);
        self.connect(core, cx);
        cx.notify();
    }

    /// Waking attaches it again.
    pub fn set_asleep(&mut self, asleep: Option<Asleep>, core: Arc<Core>, cx: &mut Context<Self>) {
        if self.asleep == asleep {
            return;
        }
        let woke = asleep.is_none();
        self.close_hints(cx);
        self.asleep = asleep;
        self.ended = None;
        if woke {
            self.reattach(core, cx);
        }
        cx.notify();
    }

    /// A kept terminal can restart without its core connection changing.
    pub fn reattach_if_needed(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        if self.lost || self.ended.is_some() { self.reattach(core, cx); }
    }

    /// Attaches off the UI thread: a terminal on a machine still dialing can
    /// take seconds, and the window must keep drawing meanwhile.
    fn connect(&mut self, core: Arc<Core>, cx: &mut Context<Self>) {
        self._render_hold = None;
        let fit_ready = {
            let mut g = self.grid.borrow_mut();
            let (cols, rows) = (g.vt.cols, g.vt.rows);
            // The core repaints the whole screen (and history) on attach.
            let cell = device_cell(g.cell, g.scale);
            g.vt = Vt::new(cols, rows);
            g.vt.resize(cols, rows, cell.0, cell.1);
            if self.search_open {
                g.vt.start_search(&self.search_query);
            }
            g.vt_cell = cell;
            g.told_display = None;
            g.core = core.clone();
            g.channel = None;
            if g.attach_ready {
                None
            } else {
                let (ready, wait) = async_channel::bounded(1);
                g.fit_ready = Some(ready);
                Some(wait)
            }
        };
        let address = self.address.clone();
        let deadline = cx.background_executor().timer(self.attach_deadline.saturating_duration_since(cx.background_executor().now()));
        // Replacing the task drops an attach still in flight for an older connection.
        self._reader = Some(cx.spawn(async move |this, cx| {
            if let Some(ready) = fit_ready {
                let mut ready = std::pin::pin!(ready.recv());
                let mut deadline = std::pin::pin!(deadline);
                std::future::poll_fn(|cx| {
                    if ready.as_mut().poll(cx).is_ready() || deadline.as_mut().poll(cx).is_ready() {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                }).await;
            }
            let Ok((cols, rows, facts)) = this.update(cx, |this, _| {
                let mut g = this.grid.borrow_mut();
                g.ready_to_attach();
                let cell = device_cell(g.cell, g.scale);
                let facts = display_update(&mut g.told_display, &vt::theme(), cell).unwrap();
                (g.vt.cols, g.vt.rows, facts)
            }) else { return };
            let attached = cx.background_executor().spawn(async move { core.attach(&address, cols, rows, facts) }).await;
            let Ok(Some(rx)) = this.update(cx, |this, cx| this.attached(attached, (cols, rows), cx)) else {
                return;
            };
            // Keep the first history paint together; live output gets the shorter budget.
            let mut budget = Duration::from_millis(250);
            while let Ok(first) = rx.recv().await {
                let alive = this.update(cx, |this, cx| this.ingest(output_turn(first, &rx, budget), cx));
                budget = OUTPUT_TIME_PER_TURN;
                if !matches!(alive, Ok(true)) {
                    break;
                }
                if !rx.is_empty() {
                    // A ready receiver does not yield to input and painting.
                    let mut yielded = false;
                    std::future::poll_fn(|cx| {
                        if std::mem::replace(&mut yielded, true) {
                            Poll::Ready(())
                        } else {
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                    }).await;
                }
            }
        }));
    }

    fn attached(
        &mut self,
        attached: anyhow::Result<crate::core_link::Attached>,
        attached_size: (u16, u16),
        cx: &mut Context<Self>,
    ) -> Option<async_channel::Receiver<Stream>> {
        cx.notify();
        match attached {
            Ok(attached) => {
                self.lost = false;
                let mut g = self.grid.borrow_mut();
                // Replay uses the size requested by attach, not a newer pane layout.
                if (g.vt.cols, g.vt.rows) != attached_size {
                    g.core.detach(attached.channel);
                    let core = g.core.clone();
                    drop(g);
                    self.connect(core, cx);
                    return None;
                }
                g.channel = Some(attached.channel);
                // The theme or cell may have changed while the attach was in flight.
                let cell = device_cell(g.cell, g.scale);
                g.refresh_theme(&vt::theme(), cell);
                drop(g);
                if let Some(t) = attached.terminal.get("title").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    self.set_title(t, cx);
                }
                Some(attached.stream)
            }
            // Gone for good (removed, finished, unknown) versus a connection problem.
            Err(e) if crate::core_link::error_kind(&e) == Some("unavailable") || format!("{e:#}").contains("lost the core") || format!("{e:#}").contains("no reply") => {
                self.lost = true;
                None
            }
            // Its card shows instead of a screen.
            Err(e) if crate::core_link::error_kind(&e) == Some("asleep") => None,
            // It ended between being listed and being attached: its pane goes,
            // like one whose program exits while shown.
            Err(e) if crate::core_link::error_kind(&e) == Some("finished") => {
                self.ended = Some("finished".into());
                cx.emit(TerminalEvent::Ended);
                None
            }
            Err(e) => {
                // A failed lookup or reconnect is not evidence the program exited.
                self.ended = Some(format!("{e:#}"));
                None
            }
        }
    }

    /// Attached tabs follow the window's theme even when they are not drawn.
    pub fn refresh_theme(&self) {
        let mut g = self.grid.borrow_mut();
        let cell = device_cell(g.cell, g.scale);
        g.refresh_theme(&vt::theme(), cell);
    }

    /// Its title as shown (see `shown_title`); news only when that changed.
    fn set_title(&mut self, title: &str, cx: &mut Context<Self>) {
        let shown = shown_title(title);
        if shown != self.title {
            self.title = shown.into_owned();
            cx.emit(TerminalEvent::TitleChanged);
        }
    }

    #[cfg(test)]
    pub(crate) fn dimensions(&self) -> (u16, u16) {
        let grid = self.grid.borrow();
        (grid.vt.cols, grid.vt.rows)
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// The focused terminal remains the action target while its local find
    /// input owns keyboard focus (notably for search, copy and paste commands).
    pub fn owns_keyboard_focus(&self, window: &Window, cx: &App) -> bool {
        self.focus.is_focused(window) || self.find_field_focused(window, cx)
    }

    pub fn focus_target(&self, cx: &App) -> FocusHandle {
        if self.search_open && self.search_keys
            && let Some(input) = &self.search_input
        {
            return input.read(cx).focus_handle(cx);
        }
        self.focus.clone()
    }

    fn find_field_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_open
            && self.search_input.as_ref().is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    pub fn detach(&self) {
        let g = self.grid.borrow();
        if let Some(ch) = g.channel {
            g.core.detach(ch);
        }
    }

    /// Feeds relayed bytes in; returns false once the stream is over.
    fn ingest(&mut self, batch: impl IntoIterator<Item = Stream>, cx: &mut Context<Self>) -> bool {
        let mut open = true;
        let title = {
            let mut g = self.grid.borrow_mut();
            for item in batch {
                match item {
                    Stream::Data(bytes) => {
                        g.vt.allow_clipboard_write(crate::settings::get().clipboard_write);
                        g.vt.write(&bytes);
                        let [clipboard, primary] = g.vt.take_clipboard();
                        if let Some(text) = clipboard {
                            cx.write_to_clipboard(ClipboardItem::new_string(text));
                        }
                        #[cfg(target_os = "linux")]
                        if let Some(text) = primary {
                            cx.write_to_primary(ClipboardItem::new_string(text));
                        }
                        #[cfg(not(target_os = "linux"))]
                        let _ = primary;
                        if let Some(ch) = g.channel {
                            g.core.credit(ch, bytes.len());
                            // What the core leaves to viewers (e.g. kitty graphics replies).
                            let replies = g.vt.take_replies();
                            g.core.automatic_input(ch, &replies);
                        }
                    }
                    Stream::Closed(why) => {
                        open = false;
                        g.channel = None;
                        self.hinting = None;
                        g.labels.1.clear();
                        self.ended = Some(why.get("reason").and_then(|r| r.as_str()).unwrap_or("ended").to_owned());
                    }
                    Stream::Lost => {
                        g.channel = None;
                        self.hinting = None;
                        g.labels.1.clear();
                        self.lost = true;
                        cx.notify();
                        return false;
                    }
                }
            }
            g.vt.follow_key_selection();
            g.vt.take_title()
        };
        self.settle_key_selection(cx);
        if let Some(hinting) = &mut self.hinting {
            hinting.stale = true;
        }
        if let Some(title) = title {
            let title = if title.is_empty() { self.address.clone() } else { title };
            self.set_title(&title, cx);
        }
        if !open {
            cx.emit(TerminalEvent::Ended);
        }
        // GPUI can retain this pane's drawing while other panes paint.
        // Wake it at the sync deadline even if the program sends no more bytes.
        let deadline = self.grid.borrow().vt.render_hold_deadline();
        if self._render_hold.as_ref().map(|(deadline, _)| *deadline) != deadline {
            self._render_hold = deadline.map(|deadline| (deadline, cx.spawn(async move |this, cx| {
                cx.background_executor().timer(deadline.saturating_duration_since(Instant::now())).await;
                let _ = this.update(cx, |this, cx| {
                    if this.shown_in.get() == FRAME.load(Ordering::Relaxed) {
                        cx.notify();
                    }
                });
            })));
        }
        // Output in a terminal nobody sees doesn't redraw the window; it's
        // drawn fresh when shown again. Nor does output that changed nothing
        // on screen (an agent spinning its title).
        if self.shown_in.get() == FRAME.load(Ordering::Relaxed) && self.grid.borrow_mut().vt.shows_change() {
            self.redraw_soon(cx);
        }
        open
    }

    /// Output is drawn on a shared clock (~30 a second), so panes printing
    /// out of step share window frames; right after typing, at once.
    fn redraw_soon(&self, cx: &mut Context<Self>) {
        if self.typed_at.get().is_some_and(|t| t.elapsed() < Duration::from_millis(200)) {
            cx.notify();
            return;
        }
        let me = cx.entity().downgrade();
        let start = OUTPUT_CLOCK.with(|c| {
            let mut c = c.borrow_mut();
            if !c.iter().any(|w| w.entity_id() == me.entity_id()) {
                c.push(me);
            }
            c.len() == 1
        });
        if start {
            cx.spawn(async |_, cx| {
                cx.background_executor().timer(Duration::from_millis(33)).await;
                cx.update(flush_output_clock);
            })
            .detach();
        }
    }

    /// The window puts this terminal on screen in the frame it's building.
    pub fn mark_shown(&self) {
        self.shown_in.set(FRAME.load(Ordering::Relaxed));
    }

    /// A hidden pane cannot render its focus loss.
    pub fn blur(&mut self) {
        self.hinting = None;
        self.done_key = None;
        self.grid.borrow_mut().labels.1.clear();
        if self.was_focused {
            self.was_focused = false;
            let g = self.grid.borrow();
            if let Some(ch) = g.channel {
                g.core.focus(ch, false);
            }
        }
    }

    /// Sizes a terminal that isn't on screen as its pane would be (`AppWindow::fit_hidden_tabs`).
    pub fn fit(&self, cols: u16, rows: u16, cell: Size<Pixels>, scale: f32) {
        self.grid.borrow_mut().fit(cols, rows, cell, scale);
    }

    pub fn on_screen_this_frame(&self) -> bool {
        self.shown_in.get() == FRAME.load(Ordering::Relaxed)
    }

    /// Everything put in goes through here: nothing does while hints are open.
    fn send(&self, bytes: &[u8]) {
        if self.hinting.is_some() {
            return;
        }
        if self.copying.is_some() {
            self.held.borrow_mut().push(Held::Bytes(bytes.to_vec()));
            return;
        }
        self.typed_at.set(Some(Instant::now()));
        #[cfg(test)]
        self.sent.borrow_mut().push(bytes.to_vec());
        self.scroll_anim.borrow_mut().cancel();
        let mut g = self.grid.borrow_mut();
        if let Some(ch) = g.channel
            && !bytes.is_empty()
        {
            g.vt.scroll_to_bottom();
            g.core.input(ch, bytes);
        }
    }

    /// `send` for what the person puts in; `text` is what it says.
    fn send_by_hand(&mut self, bytes: &[u8], text: &str) {
        self.by_hand.set(Some((Instant::now(), text.ends_with([' ', '\r', '\n']))));
        if self.copying.is_none() {
            self.grid.borrow_mut().vt.end_key_selection();
        }
        self.armed = false;
        self.send(bytes);
    }

    /// Shift+Left (`step` -1) or Shift+Right (1) selecting on the cursor's row: the program gets the
    /// plain arrow. False when the key is the program's as it is.
    pub fn select_step(&mut self, step: i32, window: &Window, cx: &mut Context<Self>) -> bool {
        if self.asleep.is_some() || self.hinting.is_some() || !self.takes_input() || self.find_field_focused(window, cx) {
            return false;
        }
        let bytes = {
            let mut g = self.grid.borrow_mut();
            // A copy still waiting takes the selection as it is: this arrow only follows it.
            if self.copying.is_none() && ((g.vt.alt_screen() && !self.claude) || !g.vt.key_select(step)) {
                return false;
            }
            let Ok(keystroke) = Keystroke::parse(if step < 0 { "left" } else { "right" }) else { return false };
            key_bytes(&mut g.vt, &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false })
        };
        self.hide_hint(cx);
        if let Some(bytes) = bytes {
            self.by_hand.set(Some((Instant::now(), false)));
            self.send(&bytes);
        }
        self.selected_at = Some(cx.background_executor().now());
        self.armed = true;
        cx.notify();
        true
    }

    /// The copy key; `repeat`: still down from the last press. False: it goes on to the program.
    /// After a select key one press is ours whatever became of the highlight, so that a copy that
    /// came to nothing is never an interrupt.
    pub fn copy_key(&mut self, repeat: bool, cx: &mut Context<Self>) -> bool {
        if repeat && self.taken {
            return true;
        }
        let armed = std::mem::take(&mut self.armed);
        if self.copying.is_some() {
            // Without a select key since, it goes after the copy, like any key.
            self.taken = armed;
            self.after_copy = !armed;
            return armed;
        }
        self.taken = armed || self.grid.borrow().vt.selection_text().is_some();
        if !self.taken {
            return false;
        }
        let wait = if armed { self.answer_wait(cx) } else { Duration::ZERO };
        if wait.is_zero() {
            self.take_copy(cx);
        } else {
            self.copying = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| this.finish_copy(cx));
            }));
        }
        true
    }

    /// How much longer the program has to answer the select keys.
    fn answer_wait(&self, cx: &App) -> Duration {
        let now = cx.background_executor().now();
        let left = self.selected_at.map_or(Duration::ZERO, |at| ANSWER_WAIT.saturating_sub(now.saturating_duration_since(at)));
        let g = self.grid.borrow();
        if g.vt.key_strayed() {
            left.max(REDRAW_QUIET)
        } else if !g.vt.key_selecting() || g.vt.key_complete() {
            Duration::ZERO
        } else {
            left
        }
    }

    /// Copies what is highlighted by now, or says that nothing was. The highlight ends either way,
    /// so that the next press is the program's also when the clipboard does not take the text.
    fn take_copy(&mut self, cx: &mut Context<Self>) {
        let text = self.grid.borrow().vt.selection_text();
        self.clear_selection(cx);
        match text {
            Some(text) => {
                self.put_on_clipboard(text, cx);
            }
            None => self.show_chip(Some(NOTHING_COPIED.into()), cx),
        }
    }

    /// Ends the wait for the program, then lets the held input through.
    fn finish_copy(&mut self, cx: &mut Context<Self>) {
        if self.copying.take().is_none() {
            return;
        }
        self.take_copy(cx);
        for held in self.held.take() {
            match held {
                Held::Bytes(bytes) => self.send(&bytes),
                Held::Paste => self.paste(cx),
                Held::PasteImage => self.paste_image(cx),
                // Once the input above has gone: open hints take every key.
                Held::Hints(window) => {
                    let view = cx.entity();
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| view.update(cx, |this, cx| this.toggle_hints(window, cx)));
                    });
                }
            }
        }
    }

    /// After output: a waiting copy goes ahead once answered, and a selection the cursor left gets
    /// until the output is quiet to have it back.
    fn settle_key_selection(&mut self, cx: &mut Context<Self>) {
        let (over, strayed) = {
            let g = self.grid.borrow();
            (!g.vt.key_selecting() || g.vt.key_complete(), g.vt.key_strayed())
        };
        if over {
            self.finish_copy(cx);
        }
        self.settling = strayed.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REDRAW_QUIET).await;
                let _ = this.update(cx, |this, cx| {
                    this.grid.borrow_mut().vt.drop_strayed_selection();
                    cx.notify();
                });
            })
        });
    }

    /// Pastes dictated text; false when no running program is there to take it, or hints are open.
    pub(crate) fn type_text(&mut self, text: &str) -> bool {
        if !self.takes_input() || self.hinting.is_some() {
            return false;
        }
        let bytes = self.grid.borrow().vt.paste_bytes(text);
        self.armed = false;
        self.send(&bytes);
        true
    }

    pub(crate) fn takes_input(&self) -> bool {
        self.ended.is_none() && !self.lost && self.grid.borrow().channel.is_some()
    }

    /// Enter as a typed one; false when no running program is there to take it, or hints are open.
    pub(crate) fn press_enter(&mut self) -> bool {
        if !self.takes_input() || self.hinting.is_some() {
            return false;
        }
        let Ok(keystroke) = Keystroke::parse("enter") else { return false };
        let bytes = key_bytes(&mut self.grid.borrow_mut().vt, &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false });
        self.armed = false;
        if let Some(bytes) = bytes {
            self.send(&bytes);
        }
        true
    }

    /// Whether an input method is composing here.
    pub(crate) fn composing(&self) -> bool {
        self.grid.borrow().marked.is_some()
    }

    /// Stands in for an attach, which no test core answers.
    #[cfg(test)]
    pub(crate) fn plug_in(&mut self) {
        self.grid.borrow_mut().channel = Some(1);
        (self.ended, self.lost, self._reader) = (None, false, None);
    }

    /// Whether anything was put in here: keys, a paste, a drop, dictation.
    pub(crate) fn was_typed_into(&self) -> bool {
        self.typed_at.get().is_some()
    }

    /// Files dropped on the terminal: their paths typed in, quoted, as a paste
    /// (agents read a dropped image that way). A terminal on another machine
    /// gets each file copied there first (`h0x-core put`), and its path there.
    fn dropped(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if self.close_hints(cx) {
            return;
        }
        if !self.address.contains('/') {
            let paths = stage_temporary_screenshot(&paths).unwrap_or(paths);
            let names: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            if let Some((title, body)) = left_out_notice(&names) {
                cx.emit(TerminalEvent::Notice { title, body });
            }
            let text = quote_paths(names, self.quoting);
            if text.is_empty() {
                return;
            }
            let bytes = self.grid.borrow().vt.paste_bytes(&text);
            return self.send_by_hand(&bytes, &text);
        }
        self.put_there(paths, false, cx);
    }

    /// Copies files to this terminal's machine (`h0x-core put`) and pastes their
    /// paths there; `copies`: the local files were only for sending.
    fn put_there(&self, paths: Vec<std::path::PathBuf>, copies: bool, cx: &mut Context<Self>) {
        // By hand from now: the paths follow once copied, each with a space after it.
        self.by_hand.set(Some((Instant::now(), true)));
        let addr = self.address.clone();
        let shell = self.quoting;
        static SENDS: AtomicU64 = AtomicU64::new(0);
        let send = SENDS.fetch_add(1, Ordering::Relaxed);
        let label = match (copies, paths.len()) {
            (true, _) => "Sending image…",
            (false, 1) => "Sending file…",
            _ => "Sending files…",
        };
        let done = Rc::new(Cell::new(false));
        let shown = done.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if !shown.get() {
                let _ = this.update(cx, |this, cx| {
                    this.sending.push((send, label));
                    cx.notify();
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (there, refused) = cx
                .background_executor()
                .spawn(async move {
                    let (mut there, mut refused) = (Vec::new(), Vec::new());
                    for p in &paths {
                        let out = crate::spawn::command(crate::core_bin::path()).args(["put", "--json", &addr]).arg(p).output();
                        if copies {
                            let _ = std::fs::remove_file(p);
                        }
                        match out.map_err(|e| e.to_string()).and_then(|o| put_answer(&o.stdout, &o.stderr)) {
                            Ok(path) => there.push(path),
                            Err(why) => {
                                let name = if copies { "the pasted image".to_owned() } else { p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned() };
                                refused.push((name, why));
                            }
                        }
                    }
                    (there, refused)
                })
                .await;
            // A closed pane is gone here: its paths go nowhere.
            let _ = this.update(cx, |this, cx| {
                done.set(true);
                this.sending.retain(|(s, _)| *s != send);
                cx.notify();
                if let Some((title, body)) = left_out_notice(&there) {
                    cx.emit(TerminalEvent::Notice { title, body });
                }
                if !there.is_empty() {
                    let text = quote_paths(there, shell);
                    if !text.is_empty() {
                        // Put in before hints were opened: it closes them and goes on.
                        this.close_hints(cx);
                        let bytes = this.grid.borrow().vt.paste_bytes(&text);
                        this.send(&bytes);
                    }
                }
                if let Some((title, body)) = refusal_notice(&refused) {
                    cx.emit(TerminalEvent::Notice { title, body });
                }
            });
        })
        .detach();
    }

    /// Text as a paste; copied files (Finder, a clipboard manager's image) as
    /// if dropped; an image alone (a screenshot) as Ctrl+V pastes it.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if self.close_hints(cx) {
            return;
        }
        self.armed = false;
        // The clipboard does not have the waiting copy yet.
        if self.copying.is_some() {
            self.held.borrow_mut().push(Held::Paste);
            return;
        }
        let Some(item) = cx.read_from_clipboard() else { return };
        if let Some(paths) = copied_files(&item) {
            self.dropped(paths, cx);
        } else if let Some(text) = item.text() {
            let bytes = self.grid.borrow().vt.paste_bytes(&text);
            self.send_by_hand(&bytes, &text);
        } else if item.entries().iter().any(|e| matches!(e, ClipboardEntry::Image(_))) {
            self.paste_image(cx);
        }
    }

    /// Ctrl+V: a remote image, a local image's file path or clipboard text on
    /// Windows, or the key itself.
    pub fn paste_image(&mut self, cx: &mut Context<Self>) {
        if self.close_hints(cx) {
            return;
        }
        self.armed = false;
        if self.copying.is_some() {
            self.held.borrow_mut().push(Held::PasteImage);
            return;
        }
        if self.send_image(cx) {
            return;
        }
        let item = if cfg!(windows) { cx.read_from_clipboard() } else { None };
        // Claude Code on Windows does not read the clipboard on Ctrl+V: the
        // image goes in as a file path, as a dropped file does.
        if let Some(item) = &item
            && item.text().is_none()
            && let Some(path) = image_file(item)
        {
            self.dropped(vec![path], cx);
            return;
        }
        let text = item.and_then(|c| c.text());
        let bytes = paste_image_fallback(&mut self.grid.borrow_mut().vt, text.as_deref());
        if let Some(bytes) = bytes {
            self.send_by_hand(&bytes, text.as_deref().unwrap_or_default());
        }
    }

    /// An agent on another machine reads that machine's clipboard, so this
    /// one's image goes there as a file, and its path is pasted. A local
    /// program reads the clipboard itself: nothing to do.
    fn send_image(&self, cx: &mut Context<Self>) -> bool {
        if !self.address.contains('/') {
            return false;
        }
        let Some(path) = cx.read_from_clipboard().and_then(|item| image_file(&item)) else { return false };
        self.put_there(vec![path], true, cx);
        true
    }

    /// Copies the selection to the clipboard (and the primary selection on Linux).
    /// Returns whether anything was copied. Does not clear the selection: mouse
    /// copy-on-select uses this and keeps the highlight.
    pub fn copy(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.grid.borrow().vt.selection_text() else {
            return false;
        };
        self.put_on_clipboard(text, cx);
        true
    }

    /// `terminal.copy_screen`: the selection if there is one, else the visible screen.
    /// Returns whether anything was copied.
    pub fn copy_screen(&mut self, cx: &mut Context<Self>) -> bool {
        if self.copy(cx) {
            return true;
        }
        let text = {
            let g = self.grid.borrow();
            let rows: Vec<(String, bool)> = (0..g.vt.rows).filter_map(|row| Some((g.vt.row_text(row)?, g.vt.row_wraps(row)))).collect();
            screen_text(&join_wrapped(&rows))
        };
        if text.is_empty() {
            return false;
        }
        self.put_on_clipboard(text, cx);
        true
    }

    /// Writes the clipboard (on Linux the primary selection too) and shows "Copied" for `COPIED_SHOWN`.
    /// False, and the chip says so, when the clipboard does not hold the text afterwards.
    fn put_on_clipboard(&mut self, text: String, cx: &mut Context<Self>) -> bool {
        let wanted = clipboard_text(&text, cfg!(windows));
        cx.write_to_clipboard(ClipboardItem::new_string(wanted.clone()));
        let kept = cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|held| held.replace('\r', "") == wanted.replace('\r', ""));
        #[cfg(target_os = "linux")]
        cx.write_to_primary(ClipboardItem::new_string(text));
        self.show_chip((!kept).then(|| "Couldn't copy".to_owned()), cx);
        kept
    }

    fn show_chip(&mut self, says: Option<String>, cx: &mut Context<Self>) {
        self.chip_says = says;
        self.copied_at = Some(Instant::now());
        self.copied_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_SHOWN + Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        cx.notify();
    }

    /// `terminal.hints`: labels the links, paths and commit ids on screen, or closes the labels.
    pub fn toggle_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_hints(cx) || self.asleep.is_some() || self.ended.is_some() || self.lost {
            return;
        }
        if self.copying.is_some() {
            self.held.borrow_mut().push(Held::Hints(window.window_handle()));
            return;
        }
        if self.search_open {
            self.close_search(window, cx);
        } else {
            self.focus.focus(window, cx);
        }
        self.hide_hint(cx);
        let (hints, size) = {
            let mut g = self.grid.borrow_mut();
            g.marked = None;
            // The cursor's cell as last drawn; before any drawing, the bottom left.
            let cursor = g.cursor_at.map_or((g.vt.rows - 1, 0), |at| {
                let row = f32::from(at.origin.y - g.origin.y) / f32::from(g.cell.height);
                let col = f32::from(at.origin.x - g.origin.x) / f32::from(g.cell.width);
                (row.round() as u16, col.round() as u16)
            });
            (hints::scan(&g.vt.visible_lines(), cursor), (g.vt.cols, g.vt.rows, g.cell))
        };
        if hints.is_empty() {
            return self.show_chip(Some("Nothing to label".into()), cx);
        }
        let blurred = cx.on_blur(&self.focus, window, |this, _, cx| {
            this.close_hints(cx);
        });
        let left = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.close_hints(cx);
            }
        });
        self.gone_at = None;
        self.hinting = Some(Hinting { hints, first: None, confirm: false, gone: Vec::new(), stale: false, size, _closes: [blurred, left] });
        cx.notify();
    }

    /// Just after output took the last label.
    fn hints_just_gone(&self, cx: &App) -> bool {
        self.gone_at.is_some_and(|at| cx.background_executor().now().saturating_duration_since(at) < GONE_KEYS)
    }

    /// False when none were open.
    pub(crate) fn close_hints(&mut self, cx: &mut Context<Self>) -> bool {
        if self.hinting.take().is_none() {
            return false;
        }
        self.grid.borrow_mut().labels.1.clear();
        cx.notify();
        true
    }

    /// Closes hints before a command a key runs; true when the command must not run.
    fn hints_take_command(&mut self, name: &str, window: &Window, cx: &mut Context<Self>) -> bool {
        // With nothing selected the copy key would go on to the program.
        let types = matches!(name, "terminal.paste" | "terminal.paste_image" | "terminal.select_left" | "terminal.select_right")
            || name.starts_with("send:")
            || (name == "terminal.copy" && self.grid.borrow().vt.selection_text().is_none());
        // A held key repeats its command after the first press closed the hints.
        let now = cx.background_executor().now();
        if types && window.key_is_held() && self.done_action.is_some_and(|last| now.saturating_duration_since(last) < REPEAT_GAP) {
            self.done_action = Some(now);
            return true;
        }
        self.done_action = None;
        if name == "terminal.hints" || !self.close_hints(cx) {
            return false;
        }
        self.done_action = types.then_some(now);
        types
    }

    /// Drops the places output has taken away; closes when none is left.
    fn refresh_hints(&mut self, cx: &mut Context<Self>) {
        let Some(hinting) = &mut self.hinting else { return };
        if !std::mem::take(&mut hinting.stale) {
            return;
        }
        let lines = self.grid.borrow().vt.visible_lines();
        let before: Vec<String> = hinting.hints.iter().map(|h| h.label.clone()).collect();
        hints::keep_present(&mut hinting.hints, &lines);
        hinting.gone.extend(before.into_iter().filter(|label| !hinting.hints.iter().any(|h| h.label == *label)));
        if hinting.hints.is_empty() {
            self.close_hints(cx);
            self.gone_at = Some(cx.background_executor().now());
            self.show_chip(Some(GONE.to_owned()), cx);
        }
    }

    /// A key while hints are open. None of them reaches the program.
    fn hint_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if matches!(k.key.as_str(), "shift" | "control" | "alt" | "platform" | "function" | "capslock") {
            return;
        }
        let m = k.modifiers;
        let chord = m.control || m.alt || m.platform || m.function;
        // `key` is the Latin letter of the key on other layouts too, as shortcuts see it.
        let letter = k.key.chars().next().filter(|c| k.key.len() == 1 && c.is_ascii_alphabetic() && !chord);
        match letter {
            _ if self.confirming() => {
                if k.key == "enter" && !chord {
                    self.open_confirmed(cx);
                } else {
                    self.close_hints(cx);
                }
            }
            // Shift opens; Caps Lock alone does not.
            Some(letter) => self.type_hint(letter, m.shift, cx),
            None if k.key == "backspace" && !chord => {
                if let Some(hinting) = &mut self.hinting {
                    hinting.first = None;
                }
                cx.notify();
            }
            None => {
                self.close_hints(cx);
            }
        }
        // The key that closed the hints, or asked to confirm: its repeats mean nothing.
        if self.hinting.as_ref().is_none_or(|h| h.confirm) {
            self.done_key = Some((k.key.clone(), cx.background_executor().now()));
            self.done_release = None;
        }
    }

    fn confirming(&self) -> bool {
        self.hinting.as_ref().is_some_and(|h| h.confirm)
    }

    /// A letter of a label; `open`: with Shift.
    fn type_hint(&mut self, letter: char, open: bool, cx: &mut Context<Self>) {
        let remote = self.address.contains('/');
        let Some(hinting) = &mut self.hinting else { return };
        // What is under the label is checked again before it is copied.
        hinting.stale = true;
        self.refresh_hints(cx);
        let typed = self.hinting.as_ref().map(|h| hints::type_letter(&h.hints, h.first, letter));
        match (typed, &mut self.hinting) {
            (Some(Typed::More(first)), Some(hinting)) => hinting.first = Some(first),
            (Some(Typed::Copy(at)), Some(hinting)) => {
                let hint = hinting.hints.swap_remove(at);
                // The screen does not say where a marked link goes: show that first.
                if open && hint.shown.is_some() && hints::may_open(hint.kind, &hint.text, remote) {
                    hinting.hints = vec![hint];
                    hinting.confirm = true;
                } else {
                    self.close_hints(cx);
                    if open {
                        self.open_hint(hint, cx);
                    } else {
                        self.copy_hint(hint, cx);
                    }
                }
            }
            _ => {
                let gone = self.hinting.as_ref().is_some_and(|h| {
                    let typed: String = h.first.into_iter().chain([letter.to_ascii_lowercase()]).collect();
                    h.gone.iter().any(|label| label.starts_with(&typed))
                });
                self.close_hints(cx);
                if gone {
                    self.show_chip(Some(GONE.to_owned()), cx);
                }
            }
        }
        cx.notify();
    }

    /// Enter on a shown address, if it is still on screen.
    fn open_confirmed(&mut self, cx: &mut Context<Self>) {
        if let Some(hinting) = &mut self.hinting {
            hinting.stale = true;
        }
        self.refresh_hints(cx);
        // Gone: the check above has closed them and said so.
        if let Some(hint) = self.hinting.as_mut().and_then(|h| h.hints.pop()) {
            self.close_hints(cx);
            self.open_hint(hint, cx);
        }
    }

    fn copy_hint(&mut self, hint: Hint, cx: &mut Context<Self>) {
        let says = hint.shown.is_some().then(|| format!("Copied {}", shown_address(&hint.text)));
        if self.put_on_clipboard(hint.text, cx) && says.is_some() {
            self.chip_says = says;
        }
    }

    /// Opens a hint as Ctrl (Cmd) + click would, or copies what names nothing to open.
    fn open_hint(&mut self, hint: Hint, cx: &mut Context<Self>) {
        let remote = self.address.contains('/');
        if hints::may_open(hint.kind, &hint.text, remote) {
            let cwd = self.cwd.as_deref().filter(|_| !remote);
            match links::resolve_with_line(&hint.text, cwd) {
                Some((target, line)) if !(remote && matches!(target, links::Target::File(_))) => {
                    return self.follow(LinkTarget::External(target), line, cx);
                }
                _ if !remote => {
                    if let Some(address) = crate::mods::terminal_address(&hint.text, &self.address) {
                        return self.follow(LinkTarget::Terminal(address), None, cx);
                    }
                }
                _ => {}
            }
        }
        self.copy_hint(hint, cx);
    }

    /// Follows a link, for Ctrl (Cmd) + click and for Shift + a hint's letter.
    fn follow(&mut self, target: LinkTarget, line: Option<u32>, cx: &mut Context<Self>) {
        let (target, default_app) = match target {
            // A file on another machine is not ours to open: it is shown in its folder as before.
            LinkTarget::External(links::Target::File(path)) if !self.address.contains('/') => match links::kind(&path) {
                links::Kind::Text => return cx.emit(TerminalEvent::OpenFile(path, line)),
                links::Kind::System => (links::Target::File(path), true),
                links::Kind::Reveal => (links::Target::File(path), false),
            },
            LinkTarget::External(target) => (target, false),
            LinkTarget::Terminal(address) => return cx.emit(TerminalEvent::Peek(address)),
        };
        // Its own thread: the system can take long, and what it could not open is said.
        let (done, answer) = async_channel::bounded(1);
        std::thread::spawn(move || done.send_blocking(links::try_open(&target, default_app)));
        cx.spawn(async move |this, cx| {
            if let Ok(Err(body)) = answer.recv().await {
                let _ = this.update(cx, |_, cx| cx.emit(TerminalEvent::Notice { title: "Couldn't open it".into(), body }));
            }
        })
        .detach();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.grid.borrow_mut().vt.clear_selection();
        cx.notify();
    }

    /// Opens the find bar inside this terminal view. Keeping the input entity
    /// here means its query and selection survive tab switches independently.
    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reopening = !self.search_open;
        let input = if let Some(input) = self.search_input.clone() {
            input
        } else {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in terminal"));
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change => {
                    this.search_query = input.read(cx).value().to_string();
                    this.pending_search_nav = None;
                    this.grid.borrow_mut().vt.set_search_needle(&this.search_query);
                    this.ensure_search_task(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => this.queue_search_navigation(*shift, cx),
                InputEvent::Focus => this.search_keys = true,
                _ => {}
            })
            .detach();
            self.search_input = Some(input.clone());
            input
        };
        // Re-applied on every open, so a theme change while the bar was closed
        // doesn't leave the field with the old colors.
        input.update(cx, |state, _| state.set_editor_style(find_input_style()));

        self.search_open = true;
        self.search_keys = true;
        self.search_query = input.read(cx).value().to_string();
        self.grid.borrow_mut().vt.start_search(&self.search_query);
        self.focus_search_input(window, cx);
        if reopening && !self.search_query.is_empty() {
            if let Some(input) = &self.search_input {
                input.update(cx, |state, cx| state.select_all(window, cx));
            }
        }
        self.ensure_search_task(cx);
        cx.notify();
    }

    fn focus_search_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = &self.search_input {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        self.pending_search_nav = None;
        self.search_task.take();
        self.grid.borrow_mut().vt.clear_search();
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn queue_search_navigation(&mut self, previous: bool, cx: &mut Context<Self>) {
        if !self.search_open || self.search_query.is_empty() {
            return;
        }
        if self.grid.borrow().vt.search_progress().complete {
            self.pending_search_nav = None;
            if self.grid.borrow_mut().vt.search_navigate(previous) {
                cx.notify();
            }
        } else {
            self.pending_search_nav = Some(previous);
            self.ensure_search_task(cx);
        }
    }

    fn ensure_search_task(&mut self, cx: &mut Context<Self>) {
        if !self.search_open || self.search_query.is_empty() || self.search_task.is_some() {
            return;
        }
        self.search_task = Some(cx.spawn(async move |this, cx| loop {
            let delay = this.update(cx, |this, cx| {
                if !this.search_open {
                    return None;
                }
                if this.shown_in.get() != FRAME.load(Ordering::Relaxed) {
                    return Some(Duration::from_millis(250));
                }
                if this.search_query.is_empty() {
                    return Some(Duration::from_millis(200));
                }

                let mut grid = this.grid.borrow_mut();
                let mut changed = grid.vt.progress_search();
                if grid.vt.search_progress().complete
                    && let Some(previous) = this.pending_search_nav.take()
                {
                    changed |= grid.vt.search_navigate(previous);
                }
                let busy = !grid.vt.search_progress().complete || this.pending_search_nav.is_some();
                drop(grid);
                if changed {
                    cx.notify();
                }
                Some(if busy { Duration::from_millis(33) } else { Duration::from_millis(200) })
            }).unwrap_or(None);
            let Some(delay) = delay else { break };
            cx.background_executor().timer(delay).await;
        }));
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_field_focused(window, cx) && ev.keystroke.key == "escape" {
            self.close_search(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.find_field_focused(window, cx) {
            // The input entity owns text editing and Enter navigation; never
            // leak its keystrokes into the shell running in this terminal.
            return;
        }
        self.done_action = None;
        // Windows, macOS and Wayland mark a repeat. X11 does not: there the release ends it, or a
        // gap longer than any repeat's, should the release never arrive.
        let now = cx.background_executor().now();
        let unmarked = cfg!(any(target_os = "linux", target_os = "freebsd"));
        if let Some((key, last)) = &mut self.done_key
            && *key == ev.keystroke.key
            && (ev.is_held || (unmarked && now.saturating_duration_since(*last) < REPEAT_GAP))
        {
            *last = now;
            self.done_release = None;
            cx.stop_propagation();
            return;
        }
        self.done_key = None;
        if self.hinting.is_some() {
            self.hint_key(ev, cx);
            cx.stop_propagation();
            return;
        }
        let m = ev.keystroke.modifiers;
        if self.hints_just_gone(cx) && !(m.control || m.alt || m.platform) {
            self.done_key = Some((ev.keystroke.key.clone(), now));
            cx.stop_propagation();
            return;
        }
        if self.asleep.is_some() {
            if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.modified() {
                cx.emit(TerminalEvent::Wake);
                cx.stop_propagation();
            }
            return;
        }
        self.hide_hint(cx);
        let k = &ev.keystroke;
        // Where Ctrl+C is no copy key (the Mac) it is the interrupt at once: a waiting copy takes what
        // there is.
        if !std::mem::take(&mut self.after_copy) && k.key == "c" && m.control && !m.alt && !m.shift && !m.platform {
            self.finish_copy(cx);
        }
        // Typing clears a selection, as in HyperOx.
        if self.copying.is_none() && !k.key.starts_with("shift") && !k.key.starts_with("control") && !k.key.starts_with("alt") {
            self.grid.borrow_mut().vt.clear_selection();
        }
        let bytes = key_bytes(&mut self.grid.borrow_mut().vt, ev);
        if let Some(bytes) = bytes {
            let text = match k.key.as_str() {
                "space" => " ",
                "enter" => "\r",
                _ => "",
            };
            self.send_by_hand(&bytes, text);
            cx.stop_propagation();
        }
    }

    /// X11 may send a held key as release and press: the release counts once no press follows it.
    fn key_up(&mut self, ev: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !cfg!(any(target_os = "linux", target_os = "freebsd")) || self.done_key.as_ref().is_none_or(|(key, _)| *key != ev.keystroke.key) {
            return;
        }
        self.done_release = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(50)).await;
            let _ = this.update(cx, |this, _| this.done_key = None);
        }));
    }

    fn scroll(&mut self, ev: &ScrollWheelEvent, _w: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        // The wheel that closes hints does nothing else, nor does the rest of its gesture and
        // inertia: a full-screen program gets the wheel as arrow keys.
        let now = cx.background_executor().now();
        if self.close_hints(cx) || self.wheel_held.is_some_and(|last| now.saturating_duration_since(last) < WHEEL_HELD) {
            self.wheel_held = Some(now);
            return;
        }
        self.hide_hint(cx);
        let mut g = self.grid.borrow_mut();
        let steps = scroll_delta_steps(&mut self.scrolled, ev.delta, ev.touch_phase, g.cell, g.vt.cols, g.vt.rows);
        let n = steps.y.unsigned_abs() as usize;
        if steps.x == 0 && n == 0 {
            return;
        }
        // Also where the wheel is the program's: what it scrolls is no longer what was selected.
        self.armed = false;
        if self.copying.is_none() {
            g.vt.end_key_selection();
        }
        let up = steps.y > 0;
        if matches!(ev.delta, ScrollDelta::Lines(_)) && n > 0 && !g.vt.mouse_tracking() && !g.vt.alt_screen() {
            drop(g);
            let idle = !self.scroll_anim.borrow().active();
            self.scroll_anim.borrow_mut().add(-steps.y, Instant::now());
            self.touch_scrollbar(cx);
            if idle {
                self.scroll_task = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(16)).await;
                        let keep = this.update(cx, |this, cx| {
                            let mut g = this.grid.borrow_mut();
                            if g.vt.mouse_tracking() || g.vt.alt_screen() {
                                this.scroll_anim.borrow_mut().cancel();
                                return false;
                            }
                            let step = this.scroll_anim.borrow_mut().next(Instant::now(), g.vt.rows as i32);
                            if step != 0 {
                                g.vt.scroll_viewport(step as isize);
                                cx.notify();
                            }
                            this.scroll_anim.borrow().active()
                        });
                        if !keep.unwrap_or(false) {
                            break;
                        }
                    }
                }));
            }
            cx.notify();
            return;
        }
        self.scroll_anim.borrow_mut().cancel();
        if g.vt.mouse_tracking() {
            let ((x, y), size) = mouse_at(&g, ev.position);
            let out = scroll_mouse_bytes(&mut g.vt, steps, ev.modifiers, x, y, size);
            if let Some(ch) = g.channel {
                g.core.input(ch, &out);
            }
        } else if n == 0 {
            return;
        } else if g.vt.alt_screen() {
            let key = if up { GHOSTTY_KEY_ARROW_UP } else { GHOSTTY_KEY_ARROW_DOWN };
            let mut out = Vec::new();
            for _ in 0..n {
                out.extend(g.vt.encode_key(key, 0, 0, None, None));
            }
            if let Some(ch) = g.channel {
                g.core.input(ch, &out);
            }
        } else {
            g.vt.scroll_viewport(if up { -(n as isize) } else { n as isize });
            drop(g);
            self.touch_scrollbar(cx);
        }
        cx.notify();
    }

    /// Marks a scroll: the scrollbar shows plainly for `SCROLLBAR_SHOWN`, then repaints in its resting look.
    fn touch_scrollbar(&mut self, cx: &mut Context<Self>) {
        self.grid.borrow_mut().scrolled_at = Some(Instant::now());
        self.scrollbar_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SCROLLBAR_SHOWN + Duration::from_millis(50)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    pub fn scroll_history(&mut self, target: ScrollTarget, cx: &mut Context<Self>) {
        self.close_hints(cx);
        let mut g = self.grid.borrow_mut();
        let rows = g.vt.rows;

        match target {
            ScrollTarget::Lines(lines) => g.vt.scroll_viewport(lines),
            ScrollTarget::Pages(pages) => g.vt.scroll_viewport(pages_to_lines(pages, rows)),
            ScrollTarget::Top => g.vt.scroll_to_top(),
            ScrollTarget::Bottom => g.vt.scroll_to_bottom(),
        }
        drop(g);
        self.scroll_anim.borrow_mut().cancel();
        self.touch_scrollbar(cx);
        cx.notify();
    }

    /// The program tracks the mouse and Shift isn't held (Shift keeps the mouse HyperOx's).
    fn takes_mouse(&self, mods: Modifiers) -> bool {
        self.grid.borrow().vt.mouse_tracking() && !mods.shift
    }

    /// Sends a mouse event to a program that tracks the mouse. Returns whether it did
    /// (shift keeps the mouse for HyperOx: selecting, the menu).
    fn mouse(&mut self, action: GhosttyMouseAction, button: Option<MouseButton>, pos: Point<Pixels>, mods: Modifiers) -> bool {
        let mut g = self.grid.borrow_mut();
        if !track_mouse_button(&mut g.buttons_down, action, button) {
            return false;
        }
        if !g.vt.mouse_tracking() || mods.shift {
            return false;
        }
        let b = button.map(|b| match b {
            MouseButton::Left => GHOSTTY_MOUSE_BUTTON_LEFT,
            MouseButton::Right => GHOSTTY_MOUSE_BUTTON_RIGHT,
            MouseButton::Middle => GHOSTTY_MOUSE_BUTTON_MIDDLE,
            _ => GHOSTTY_MOUSE_BUTTON_UNKNOWN,
        });
        let ((x, y), size) = mouse_at(&g, pos);
        let any = !g.buttons_down.is_empty();
        let bytes = g.vt.encode_mouse(action, b, mouse_mods(mods), x, y, size, any);
        if let Some(ch) = g.channel {
            // A pointer only passing over must not take a shared terminal's size.
            if action == GHOSTTY_MOUSE_ACTION_MOTION && button.is_none() {
                g.core.automatic_input(ch, &bytes);
            } else {
                g.core.input(ch, &bytes);
            }
        }
        true
    }

    /// The pointer is over the pane: pressing or letting go of the link key redraws it.
    pub fn hovered(&self) -> bool {
        self.grid.borrow().hover.is_some()
    }

    /// The link at a window position, and where it shows.
    fn link_at(&self, pos: Point<Pixels>) -> Option<(LinkTarget, vt::Spans)> {
        let g = self.grid.borrow();
        let (x, y) = local(&g, pos);
        let (col, row) = (x / f32::from(g.cell.width), y / f32::from(g.cell.height));
        let mut target = None;
        let mut line = None;
        // A remote pane's files are not on this machine: no link, and never a stat here.
        let remote = self.address.contains('/');
        let cwd = self.cwd.as_deref().filter(|_| !remote);
        let hit = g.vt.link_at(col as u16, row as u16, |text, at, joined| {
            if !remote && let Some((range, link, l)) = links::drive_file(text, at, cwd) {
                target = Some(LinkTarget::External(link));
                line = l;
                return Some(range);
            }
            if !remote && let Some((range, link, l)) = links::quoted_file(text, at, cwd) {
                target = Some(LinkTarget::External(link));
                line = l;
                return Some(range);
            }
            // In lines joined back together only a file that exists proves the join right.
            if let Some(range) = links::find(text, at)
                && let Some((link, l)) = links::resolve_with_line(&text[range.clone()], cwd)
                && !(remote && matches!(link, links::Target::File(_)))
                && (!joined || matches!(link, links::Target::File(_)))
            {
                target = Some(LinkTarget::External(link));
                line = l;
                return Some(range);
            }
            if joined {
                return None;
            }
            if !remote
                && let Some((range, link, l)) = links::bare_file_line(text, at, cwd)
            {
                target = Some(LinkTarget::External(link));
                line = l;
                return Some(range);
            }
            let range = links::word(text, at)?;
            let address = crate::mods::terminal_address(&text[range.clone()], &self.address)?;
            target = Some(LinkTarget::Terminal(address));
            Some(range)
        })?;
        // OSC 8 links bypass text detection.
        let target = target.or_else(|| {
            let (link, l) = links::resolve_with_line(&hit.target, cwd)?;
            line = l;
            Some(LinkTarget::External(link))
        })?;
        if remote && matches!(target, LinkTarget::External(links::Target::File(_))) {
            return None;
        }
        self.link_line.set(line);
        Some((target, hit.spans))
    }

    fn hide_hint(&mut self, cx: &mut Context<Self>) {
        self.hint_cell = None;
        self.hint_task = None;
        if self.link_hint.take().is_some() {
            cx.notify();
        }
    }

    /// After the pointer rests on a cell for `HINT_DELAY`, shows the hint if a link is there.
    fn arm_hint(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let cell = {
            let g = self.grid.borrow();
            let (x, y) = local(&g, pos);
            ((x / f32::from(g.cell.width)) as u16, (y / f32::from(g.cell.height)) as u16)
        };
        if self.hint_cell == Some(cell) {
            return;
        }
        self.hide_hint(cx);
        self.hint_cell = Some(cell);
        self.hint_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HINT_DELAY).await;
            let _ = this.update(cx, |this, cx| {
                if let Some((target, _)) = this.link_at(pos) {
                    this.link_hint = Some(hint_text(&target, cfg!(target_os = "macos")));
                    cx.notify();
                }
            });
        }));
    }

    fn start_selection(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.selecting = true;
        self.selection_pointer = pos;
        self.select(Select::Press, pos, cx);
        self.selection_scroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let keep = this.update(cx, |this, cx| {
                    if !this.selecting { return false; }
                    if this.shown_in.get() != FRAME.load(Ordering::Relaxed) {
                        this.finish_selection(None, cx);
                        return false;
                    }
                    let mut g = this.grid.borrow_mut();
                    let y = f32::from(this.selection_pointer.y - g.origin.y);
                    let lines = selection_scroll_lines(y, f32::from(g.cell.height), g.vt.rows);
                    if lines != 0 {
                        g.vt.scroll_viewport(lines);
                        drop(g);
                        this.select(Select::Drag, this.selection_pointer, cx);
                    }
                    true
                }).unwrap_or(false);
                if !keep { break; }
            }
        }));
    }

    fn finish_selection(&mut self, pos: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        self.selecting = false;
        let mut g = self.grid.borrow_mut();
        g.buttons_down.retain(|b| *b != MouseButton::Left);
        if let Some(pos) = pos {
            drop(g);
            self.select(Select::Release, pos, cx);
        } else {
            g.vt.clear_selection();
            cx.notify();
        }
    }

    /// Selecting with the mouse (when the program doesn't take it).
    fn select(&mut self, step: Select, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let mut g = self.grid.borrow_mut();
        let (x, y) = local(&g, pos);
        let (cw, ch) = (f32::from(g.cell.width), f32::from(g.cell.height));
        let (col, row) = ((x / cw) as u16, (y / ch) as u16);
        let height = ch * g.vt.rows as f32;
        g.vt.select(step, col, row, x, y, cw, height);
        drop(g);
        if matches!(step, Select::Release) {
            // Copy on select, as in HyperOx.
            self.copy(cx);
        }
        cx.notify();
    }
}

#[derive(Debug, PartialEq)]
pub enum ScrollTarget {
    Lines(isize),
    Pages(f64),
    Top,
    Bottom,
}

pub fn scroll_target(args: &Value) -> Result<ScrollTarget, String> {
    let given: Vec<&str> = ["lines", "pages", "to"].into_iter().filter(|key| is_given(args, key)).collect();
    match given.as_slice() {
        [] => Err("terminal.scroll needs one of lines, pages, to".into()),
        ["lines"] => whole_lines_arg(args).map(ScrollTarget::Lines),
        ["pages"] => pages_arg(args).map(ScrollTarget::Pages),
        ["to"] => edge_arg(args),
        _ => Err(format!("terminal.scroll takes one of lines, pages, to, not {}", given.join(" and "))),
    }
}

fn is_given(args: &Value, key: &str) -> bool {
    args.get(key).is_some_and(|value| !value.is_null())
}

fn whole_lines_arg(args: &Value) -> Result<isize, String> {
    let value = &args["lines"];
    value.as_i64().and_then(|lines| isize::try_from(lines).ok()).ok_or_else(|| format!("terminal.scroll lines is not a whole number: {value}"))
}

fn pages_arg(args: &Value) -> Result<f64, String> {
    let value = &args["pages"];
    value.as_f64().filter(|pages| pages.is_finite()).ok_or_else(|| format!("terminal.scroll pages is not a finite number: {value}"))
}

fn edge_arg(args: &Value) -> Result<ScrollTarget, String> {
    let value = &args["to"];
    match value.as_str() {
        Some("top") => Ok(ScrollTarget::Top),
        Some("bottom") => Ok(ScrollTarget::Bottom),
        _ => Err(format!("terminal.scroll to is \"top\" or \"bottom\", not {value}")),
    }
}

fn pages_to_lines(pages: f64, rows: u16) -> isize {
    (pages * f64::from(rows)).round() as isize
}

fn selection_scroll_lines(y: f32, cell_height: f32, rows: u16) -> isize {
    let height = cell_height * rows as f32;
    let outside = if y < 0.0 { y } else if y >= height { y - height + 1.0 } else { return 0 };
    (outside / cell_height).abs().ceil().clamp(1.0, 5.0) as isize * if outside < 0.0 { -1 } else { 1 }
}

/// A scroll thumb's top and length in px inside a `track` px lane: the
/// scrollable area is `total` rows, the `len`-row viewport sits `offset` rows
/// from its top. None when nothing scrolls; `min` keeps a huge scrollback
/// grabbable. The proportions are HyperOx's scrollbar's.
fn scrollbar_thumb(total: u64, offset: u64, len: u64, track: f32, min: f32) -> Option<(f32, f32)> {
    if total <= len || len == 0 || track <= 0.0 {
        return None;
    }
    let thumb = (track * len as f32 / total as f32).clamp(min.min(track), track);
    let travel = track - thumb;
    let top = if travel <= 0.0 { 0.0 } else { offset.min(total - len) as f32 / (total - len) as f32 * travel };
    Some((top, thumb))
}

// Use existing padding when possible, otherwise overlay the last few pixels.
// Scrollback appearing must not resize the terminal or reflow its output.
fn scrollbar_lane(bounds: Bounds<Pixels>, origin: Point<Pixels>, text_width: Pixels, height: Pixels) -> Bounds<Pixels> {
    let edge = bounds.origin.x + bounds.size.width;
    let left = (origin.x + text_width).min(edge - px(8.0)).max(bounds.origin.x);
    Bounds::new(point(left, origin.y), size(edge - left, height))
}

/// The scrollbar is 8 px wide while the pointer is over it, else 4.
fn scrollbar_width(hovered: bool) -> f32 {
    if hovered { 8.0 } else { 4.0 }
}

/// How long the scrollbar keeps its strong look after a scroll.
const SCROLLBAR_SHOWN: Duration = Duration::from_secs(1);

/// Whether the scrollbar draws strong: under the pointer, or `since_scroll` after a scroll is within `SCROLLBAR_SHOWN`.
fn scrollbar_strong(hovered: bool, since_scroll: Option<Duration>) -> bool {
    hovered || since_scroll.is_some_and(|d| d < SCROLLBAR_SHOWN)
}

/// A click on the rail at `y` pages toward it: -1 up (above the thumb at `thumb_top`), 1 down.
fn scrollbar_page(thumb_top: f32, y: f32) -> isize {
    if y < thumb_top { -1 } else { 1 }
}

/// Wheel lines still to scroll, one line per step over `SCROLL_ANIM`, easing out.
/// New wheel lines join what is left. `now` is passed in so tests need no clock.
#[derive(Default)]
struct ScrollAnim {
    /// Lines this burst (signed), lines already given, and when it began.
    total: i32,
    done: i32,
    start: Option<Instant>,
}

const SCROLL_ANIM: Duration = Duration::from_millis(120);

impl ScrollAnim {
    fn active(&self) -> bool {
        self.start.is_some()
    }

    fn cancel(&mut self) {
        *self = Self::default();
    }

    /// Adds `lines` to what is left; the curve starts again over the sum.
    fn add(&mut self, lines: i32, now: Instant) {
        if lines == 0 {
            return;
        }
        self.total = self.total - self.done + lines;
        self.done = 0;
        self.start = if self.total == 0 { None } else { Some(now) };
    }

    /// The lines to scroll now, at most `cap` (a screen) either way.
    fn next(&mut self, now: Instant, cap: i32) -> i32 {
        let Some(start) = self.start else { return 0 };
        let t = (now.saturating_duration_since(start).as_secs_f32() / SCROLL_ANIM.as_secs_f32()).clamp(0.0, 1.0);
        let due = if t >= 1.0 { self.total } else { (self.total as f32 * (1.0 - (1.0 - t) * (1.0 - t))).round() as i32 };
        let cap = cap.max(1);
        let step = (due - self.done).clamp(-cap, cap);
        self.done += step;
        if self.done == self.total {
            self.cancel();
        }
        step
    }
}

fn scrollbar_grab_at(top: f32, len: f32, y: f32) -> f32 {
    if y >= top && y < top + len { y - top } else { len / 2.0 }
}

/// The scroll position a thumb dragged to `top` px lands on, as a row offset
/// from the scrollback's top (`Vt::scroll_to_row`'s).
fn scrollbar_row_at(total: u64, len: u64, track: f32, min: f32, top: f32) -> usize {
    let Some((_, thumb)) = scrollbar_thumb(total, 0, len, track, min) else { return 0 };
    let travel = track - thumb;
    if travel <= 0.0 {
        return 0;
    }
    (top.clamp(0.0, travel) / travel * (total - len) as f32).round() as usize
}

/// A title as it's shown: an agent's spinner in front of it (`\u{2733} Fix the
/// tests`, braille dots) is no part of it, nor braille dots after a short
/// prefix (`\u{03c0} \u{2839} task`). HyperOx draws its own, and a title that
/// spins would redraw every mod that shows titles, 10 times a second.
pub(crate) fn shown_title(title: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    // Frames agents spin, not status icons (\u{2713} build stays): braille dots,
    // Claude Code's stars and its half circles.
    let spinner = |c: char| {
        matches!(c, '\u{2800}'..='\u{28ff}' | '\u{00b7}' | '\u{2722}' | '\u{2733}' | '\u{2736}' | '\u{273b}' | '\u{273d}' | '\u{25d0}'..='\u{25d3}')
    };
    let rest = title.trim_start_matches(|c: char| spinner(c) || c.is_whitespace());
    let led = title.len() - rest.len();
    if !rest.is_empty() && title[..led].chars().any(spinner) && title[..led].ends_with(char::is_whitespace) {
        return Cow::Borrowed(rest);
    }
    let braille = |w: &str| !w.is_empty() && w.chars().all(|c| matches!(c, '\u{2800}'..='\u{28ff}'));
    let mut words = title.splitn(3, ' ');
    match (words.next(), words.next()) {
        (Some(prefix), Some(frame)) if !prefix.is_empty() && prefix.chars().count() <= 3 && !braille(prefix) && braille(frame) => {
            match words.next().map(str::trim_start).filter(|r| !r.is_empty()) {
                Some(rest) => Cow::Owned(format!("{prefix} {rest}")),
                None => Cow::Borrowed(prefix),
            }
        }
        _ => Cow::Borrowed(title),
    }
}

/// How the program a pane runs reads a dropped or pasted path.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Quoting {
    Posix,
    Fish,
    Cmd,
    PowerShell,
    /// A program HyperOx can't quote for: only paths with no metacharacter are typed.
    #[default]
    Unknown,
}

impl Quoting {
    /// From `programs::of`: a known shell by its name, a known agent or tool as a
    /// POSIX shell (it reads pasted paths itself), anything else unknown. A pane
    /// running ssh, tmux (zellij, screen), mosh or wsl has an unknown shell behind it.
    pub fn of(program: &serde_json::Value) -> Self {
        let key = program["key"].as_str().unwrap_or_default();
        if key.is_empty() || key == "ssh" || key == "tmux" {
            return Self::Unknown;
        }
        if key != "shell" && key != "program" {
            return Self::Posix;
        }
        match program["name"].as_str().unwrap_or_default().to_ascii_lowercase().as_str() {
            "zsh" | "bash" | "sh" | "dash" | "ksh" => Self::Posix,
            "fish" => Self::Fish,
            "cmd" => Self::Cmd,
            "pwsh" | "powershell" => Self::PowerShell,
            _ => Self::Unknown,
        }
    }
}

/// Paths as the pane's shell reads them, space-separated with a trailing space:
/// bare when plain, else quoted its way. A path the shell can't take literally,
/// or one with a control character, is left out; with none left the text is empty.
fn quote_paths(paths: impl IntoIterator<Item = String>, shell: Quoting) -> String {
    let quote = |p: String| -> Option<String> {
        if p.is_empty() || p.chars().any(char::is_control) {
            return None;
        }
        let plain = |extra: &str| p.chars().all(|c| c.is_ascii_alphanumeric() || extra.contains(c));
        // Shells expand a leading `~` (home) and, in zsh, `=` (a command's path).
        let expands = p.starts_with(['~', '=']);
        match shell {
            Quoting::Unknown => (plain("/._-+:") && !p.starts_with('-')).then_some(p),
            Quoting::Cmd => {
                if p.contains(['&', '|', '<', '>', '^', '%', '"', '!']) {
                    return None;
                }
                // A `\` right before the closing quote would read as an escaped quote.
                let slashes = p.len() - p.trim_end_matches('\\').len();
                Some(if plain("/\\._-+:~") { p } else { format!("\"{p}{}\"", "\\".repeat(slashes)) })
            }
            Quoting::PowerShell => {
                // PowerShell reads a leading `-` as a parameter, `@` as a splat and `,` as an array.
                let syntax = p.starts_with(['-', '@']) || p.contains(',');
                Some(if plain("/._-+=,:@%~") && !syntax && !expands { p } else { crate::programs::powershell_quote(&p) })
            }
            Quoting::Fish => Some(if plain("/._-+=,:@%~") && !expands { p } else { format!("'{}'", p.replace('\\', "\\\\").replace('\'', "\\'")) }),
            Quoting::Posix => Some(if plain("/._-+=,:@%~") && !expands { p } else { format!("'{}'", p.replace('\'', "'\\''")) }),
        }
    };
    paths.into_iter().filter_map(quote).map(|p| p + " ").collect()
}

/// The toast for paths `quote_paths` leaves out for a control character.
fn left_out_notice(paths: &[String]) -> Option<(String, String)> {
    let title = match paths.iter().filter(|p| p.chars().any(char::is_control)).count() {
        0 => return None,
        1 => "Left out 1 file".to_owned(),
        n => format!("Left out {n} files"),
    };
    Some((title, "A file name with a control character can't be typed into a terminal.".to_owned()))
}

/// A live macOS screenshot thumbnail, dropped before it saved.
///
/// macOS writes such an image into a private `NSIRD_*` directory under
/// `TemporaryItems` and grants read access to it only to the app that received
/// the drop, and only until the thumbnail saves.
fn is_temporary_screenshot(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    path.ancestors().skip(1).any(|directory| {
        directory
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("NSIRD_"))
            && directory
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|name| name == "TemporaryItems")
    })
}

/// Whether these bytes are an image the pane can open.
fn is_image_bytes(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xff, 0xd8, 0xff])
}

/// Copies a live screenshot thumbnail somewhere a pane can read, and pastes
/// that path instead.
///
/// macOS gives read access to the thumbnail's temporary file only to the app
/// that received the drop; a pane's processes are children of the HyperOx
/// daemon, not of this app, so they cannot open it, and the file is gone
/// within seconds. This app can read it now, so it copies the bytes into the
/// temp directory and the pane gets a path that stays readable.
fn stage_temporary_screenshot(paths: &[PathBuf]) -> Option<Vec<PathBuf>> {
    let [path] = paths else {
        return None;
    };
    if !is_temporary_screenshot(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if !is_image_bytes(&bytes) {
        return None;
    }
    let directory = std::env::temp_dir().join("h0x-drops");
    std::fs::create_dir_all(&directory).ok()?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    let name = path.file_name()?.to_str()?;
    let staged = directory.join(format!("{stamp}-{name}"));
    std::fs::write(&staged, &bytes).ok()?;
    Some(vec![staged])
}

/// Files on the clipboard: their text is only the bare path, which an agent
/// reads as words, not as an image to attach.
fn copied_files(item: &ClipboardItem) -> Option<Vec<std::path::PathBuf>> {
    item.entries().iter().find_map(|e| match e {
        ClipboardEntry::ExternalPaths(p) if !p.paths().is_empty() => Some(p.paths().to_vec()),
        _ => None,
    })
}

/// `h0x-core put --json`'s answer: the path there, or why it refused (on stderr).
fn put_answer(stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    let json = |b: &[u8]| serde_json::from_slice::<serde_json::Value>(b).unwrap_or_default();
    if let Some(path) = json(stdout)["path"].as_str() {
        return Ok(path.to_owned());
    }
    if let Some(why) = json(stderr)["error"]["message"].as_str() {
        return Err(why.to_owned());
    }
    let text = String::from_utf8_lossy(stderr).trim().to_owned();
    Err(if text.is_empty() { "h0x-core put gave no path".to_owned() } else { text })
}

/// The one error toast for files the core refused to send.
fn refusal_notice(refused: &[(String, String)]) -> Option<(String, String)> {
    match refused {
        [] => None,
        [(name, why)] => Some((format!("Couldn't send {name}"), why.clone())),
        many => {
            let mut why: Vec<&str> = many.iter().map(|(_, w)| w.as_str()).collect();
            let mut seen = std::collections::HashSet::new();
            why.retain(|w| seen.insert(*w));
            Some((format!("Couldn't send {} files", many.len()), why.join("; ")))
        }
    }
}

/// The clipboard's image saved to a file of its own, for its path to be pasted.
fn image_file(item: &ClipboardItem) -> Option<std::path::PathBuf> {
    let image = item.entries().iter().find_map(|e| match e {
        ClipboardEntry::Image(i) => Some(i),
        _ => None,
    })?;
    let (format, bytes) = paste_image_bytes(image.format, &image.bytes)?;
    let ext = match format {
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Gif => "gif",
        ImageFormat::Webp => "webp",
        ImageFormat::Svg => "svg",
        _ => "png",
    };
    static DIR: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| private_dir(&std::env::temp_dir())).as_ref()?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    // Two pastes in the same clock tick (coarse clocks, or at once) still get their own file.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    write_new(&dir.join(format!("paste-{stamp}{n:06}.{ext}")), &bytes)
}

/// A directory only this user can enter, new in `parent`, with a name no one can predict.
fn private_dir(parent: &std::path::Path) -> Option<std::path::PathBuf> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let dir = parent.join(format!("h0x-paste-{}-{stamp}", std::process::id()));
    let make = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let make = {
        let mut make = make;
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make
    };
    make.create(&dir).ok()?;
    Some(dir)
}

/// The bytes in a file that must not exist yet (no truncating someone else's file or link).
fn write_new(path: &std::path::Path, bytes: &[u8]) -> Option<std::path::PathBuf> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path).ok()?;
    file.write_all(bytes).ok()?;
    Some(path.to_owned())
}

fn paste_image_bytes(format: ImageFormat, bytes: &[u8]) -> Option<(ImageFormat, std::borrow::Cow<'_, [u8]>)> {
    let source = match format {
        ImageFormat::Tiff => image::ImageFormat::Tiff,
        ImageFormat::Bmp => image::ImageFormat::Bmp,
        _ => return Some((format, std::borrow::Cow::Borrowed(bytes))),
    };
    let image = image::load_from_memory_with_format(bytes, source).ok()?;
    let mut png = std::io::Cursor::new(Vec::new());
    image.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some((ImageFormat::Png, std::borrow::Cow::Owned(png.into_inner())))
}

const HINT_DELAY: Duration = Duration::from_millis(400);

/// Text for the clipboard: Windows apps expect CRLF line ends.
fn clipboard_text(text: &str, windows: bool) -> String {
    if windows { text.replace("\r\n", "\n").replace('\n', "\r\n") } else { text.to_owned() }
}

/// Longer than the wait before a held key repeats.
const REPEAT_GAP: Duration = Duration::from_secs(2);

/// How long keys are still taken for labels that output has just removed.
const GONE_KEYS: Duration = Duration::from_millis(500);

/// Said when the text under a chosen label has left the screen.
const GONE: &str = "Nothing copied: the text is gone";

/// A wheel gesture that closed hints is over after this long without an event.
const WHEEL_HELD: Duration = Duration::from_millis(300);

/// How long after a select key the copy key waits for the program's answer, at most. Claude Code
/// takes 50 to 60 ms.
const ANSWER_WAIT: Duration = Duration::from_millis(250);

/// Said when the copy key taken after a select key found nothing highlighted.
const NOTHING_COPIED: &str = if cfg!(target_os = "macos") { "Nothing copied" } else { "Nothing copied. Press Ctrl+C again to stop the program." };

/// A redraw that has the cursor elsewhere for longer than this is not half of one.
const REDRAW_QUIET: Duration = Duration::from_millis(40);

/// How long the "Copied" chip shows.
const COPIED_SHOWN: Duration = Duration::from_millis(1200);

fn copied_chip_live(since: Duration) -> bool {
    since < COPIED_SHOWN
}

/// Rows with the soft-wrapped ones joined to the row after them: a line the terminal broke is one line.
fn join_wrapped(rows: &[(String, bool)]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut open = false;
    for (text, wraps) in rows {
        match lines.last_mut() {
            Some(last) if open => last.push_str(text),
            _ => lines.push(text.clone()),
        }
        open = *wraps;
    }
    lines
}

/// The text of the visible `rows`: each without trailing blanks, no empty lines at the end, `\n` between.
fn screen_text(rows: &[String]) -> String {
    let mut lines: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// Prompts a bare `> ` counts for only before one of these: elsewhere it is a markdown quote.
const PROMPT_COMMANDS: &[&str] = &[
    "git", "npm", "npx", "pnpm", "yarn", "bun", "node", "cargo", "rustup", "rustc", "python", "python3", "pip", "cd", "ls", "dir", "cat", "echo", "make", "docker", "kubectl", "curl", "ssh", "sudo", "mkdir", "rm", "cp", "mv",
    "go", "dotnet", "winget", "choco", "code", "claude", "gh", "tsc", "deno", "brew", "apt", "cmake",
];

/// The command on a terminal line, without its prompt and trailing blanks: after a well-known
/// prompt (`PS C:\x> `, `C:\x>`, `$ `, `% `, `❯ `, `user@host:~$ `, `> ` before a common command)
/// or inside an agent's `Bash(...)` header. None for anything else, and for a prompt alone.
fn command_on_line(text: &str) -> Option<String> {
    let line = text.trim_end();
    // A copy must hold nothing the pane does not show.
    if line.chars().any(|c| (c.is_control() && c != '\t') || links::hidden(c)) {
        return None;
    }
    let t = line.trim_start();
    let indent = line.len() - t.len();
    let looks_like_command = |c: &str| c.chars().next().is_some_and(|ch| ch.is_alphabetic() || matches!(ch, '.' | '/' | '~' | '_' | '\\'));
    let found = (|| {
        // An agent's tool header: `Bash(git status)`, maybe after a bullet.
        let header = t.trim_start_matches(['●', '⏺', '•', '*', '-']).trim_start();
        if let Some(inner) = header.strip_prefix("Bash(").and_then(|r| r.strip_suffix(')')) {
            return Some(inner);
        }
        // PowerShell: `PS C:\x> cmd`.
        if let Some(rest) = t.strip_prefix("PS") {
            if let Some(cmd) = rest.strip_prefix("> ") {
                return Some(cmd);
            }
            if let Some(path) = rest.strip_prefix(' ')
                && let Some(i) = path.find("> ")
                && !path[..i].contains(char::is_whitespace)
                && path[..i].contains([':', '\\', '/', '~'])
            {
                return Some(&path[i + 2..]);
            }
        }
        // cmd.exe: `C:\x>cmd`.
        let b = t.as_bytes();
        if b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
            && let Some(i) = t.find('>')
            && !t[..i].ends_with(' ')
            && !t[3..i].contains([':', '<', '|', '"', '?', '*'])
        {
            return Some(&t[i + 1..]);
        }
        if let Some(cmd) = t.strip_prefix("$ ") {
            return Some(cmd).filter(|c| looks_like_command(c.trim_start()));
        }
        if indent == 0 {
            if let Some(cmd) = t.strip_prefix("% ").or_else(|| t.strip_prefix("❯ ")) {
                return Some(cmd).filter(|c| looks_like_command(c.trim_start()));
            }
            if let Some(cmd) = t.strip_prefix("> ") {
                let word = cmd.trim_start().split_whitespace().next().unwrap_or("");
                return Some(cmd).filter(|_| PROMPT_COMMANDS.contains(&word));
            }
            // `user@host:~/x$ cmd` and `[user@host x]$ cmd`.
            if let Some(i) = t.find("$ ") {
                let prefix = &t[..i];
                let plain = !prefix.contains(char::is_whitespace)
                    && prefix.contains('@')
                    && prefix.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '@' | ':' | '~' | '/' | '\\' | '-'));
                let bracketed = prefix.starts_with('[') && prefix.ends_with(']') && prefix.contains('@');
                if plain || bracketed {
                    return Some(&t[i + 2..]).filter(|c| looks_like_command(c.trim_start()));
                }
            }
        }
        None
    })()?;
    Some(found.trim().to_owned()).filter(|c| !c.is_empty())
}

fn hint_text(target: &LinkTarget, mac: bool) -> String {
    let key = if mac { "⌘" } else { "Ctrl" };
    match target {
        LinkTarget::External(links::Target::File(path)) => match path.file_name() {
            Some(name) => format!("{key}+click to open {}", name.to_string_lossy()),
            None => format!("{key}+click to open"),
        },
        LinkTarget::Terminal(_) => format!("{key}+click to peek"),
        LinkTarget::External(links::Target::Url(url)) => format!("{key}+click to open {}", shown_address(url)),
    }
}

/// A link's address for the hint: nothing invisible, and a long one cut in the middle.
fn shown_address(url: &str) -> String {
    let all: Vec<char> = url.chars().filter(|&c| !c.is_control() && !links::hidden(c)).collect();
    if all.len() <= 80 {
        return all.into_iter().collect();
    }
    all[..50].iter().chain(&['…']).chain(&all[all.len() - 29..]).collect()
}

fn mouse_mods(m: Modifiers) -> GhosttyMods {
    let mut mods = 0;
    if m.shift {
        mods |= GHOSTTY_MODS_SHIFT as GhosttyMods;
    }
    if m.alt {
        mods |= GHOSTTY_MODS_ALT as GhosttyMods;
    }
    if m.control {
        mods |= GHOSTTY_MODS_CTRL as GhosttyMods;
    }
    mods
}

fn link_mods(m: &Modifiers) -> bool {
    let key = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
    key && !m.alt && !m.shift
}

fn local(g: &Grid, p: Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x - g.origin.x).max(0.0), f32::from(p.y - g.origin.y).max(0.0))
}

fn scroll_delta_steps(scrolled: &mut Point<f32>, delta: ScrollDelta, phase: TouchPhase, cell: Size<Pixels>, cols: u16, rows: u16) -> Point<i32> {
    let lines = match delta {
        // As in Ghostty, a sideways notch moves one column; a vertical one, three lines.
        ScrollDelta::Lines(p) if cfg!(target_os = "macos") => return point(macos_wheel_steps(p.x) / 3, macos_wheel_steps(p.y)),
        ScrollDelta::Lines(p) => point(wheel_lines(p.x, cols), wheel_lines(p.y, rows)),
        ScrollDelta::Pixels(p) => point(p.x / cell.width, p.y / cell.height),
    };
    point(scroll_steps(&mut scrolled.x, phase, lines.x, cols as f32), scroll_steps(&mut scrolled.y, phase, lines.y, rows as f32))
}

/// The most one scroll event moves, so no input makes the step loops run long.
const MAX_SCROLL: f32 = u16::MAX as f32;

/// Lines of a wheel event. Set to "one screen at a time", Windows reports
/// u32::MAX lines per notch: such a value counts screens of `screen` lines.
fn wheel_lines(lines: f32, screen: u16) -> f32 {
    if lines.abs() > MAX_SCROLL { lines / u32::MAX as f32 * f32::from(screen) } else { lines }
}

fn scroll_mouse_bytes(vt: &mut Vt, steps: Point<i32>, mods: Modifiers, x: f32, y: f32, size: (u32, u32, f32, f32)) -> Vec<u8> {
    let mut out = Vec::new();
    for (steps, positive, negative) in [
        (steps.y, GHOSTTY_MOUSE_BUTTON_FOUR, GHOSTTY_MOUSE_BUTTON_FIVE),
        (steps.x, GHOSTTY_MOUSE_BUTTON_SIX, GHOSTTY_MOUSE_BUTTON_SEVEN),
    ] {
        let button = if steps > 0 { positive } else { negative };
        for _ in 0..steps.unsigned_abs() {
            out.extend(vt.encode_mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(button), mouse_mods(mods), x, y, size, false));
        }
    }
    out
}

/// Whole lines to scroll for one scroll event. A touchpad sends many small
/// moves: they add up to a line before one scrolls (as in Zed), and each
/// gesture starts from nothing. Kept under a screen, so turning back is quick.
fn scroll_steps(scrolled: &mut f32, phase: TouchPhase, lines: f32, rows: f32) -> i32 {
    match phase {
        TouchPhase::Started => {
            *scrolled = 0.0;
            0
        }
        TouchPhase::Moved => {
            let before = scrolled.trunc() as i32;
            *scrolled += lines.clamp(-MAX_SCROLL, MAX_SCROLL);
            let after = scrolled.trunc() as i32;
            *scrolled %= rows.max(1.0);
            after - before
        }
        _ => 0,
    }
}

/// Lines for a macOS mouse wheel event, as Ghostty scrolls them. macOS reports
/// wheel ticks, a slow notch as a fraction of one (often 0.1), so an event counts
/// as at least one tick, times Ghostty's default wheel multiplier of 3, with the
/// fraction dropped.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_wheel_steps(ticks: f32) -> i32 {
    if ticks == 0.0 {
        return 0;
    }
    (ticks.signum() * ticks.abs().max(1.0) * 3.0).clamp(-MAX_SCROLL, MAX_SCROLL).trunc() as i32
}

/// A pointer position and the grid for mouse reports, in device pixels
/// (SGR-pixels mode reports pixels, as in Ghostty).
fn mouse_at(g: &Grid, p: Point<Pixels>) -> ((f32, f32), (u32, u32, f32, f32)) {
    let ((x, y), s) = (local(g, p), g.scale);
    ((x * s, y * s), (g.vt.cols as u32, g.vt.rows as u32, f32::from(g.cell.width) * s, f32::from(g.cell.height) * s))
}

/// An icon's glyph in the bundled symbols font, with its outline's bounds in
/// font units (y up).
struct IconGlyph {
    id: u32,
    units_per_em: f32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

/// Read from the font file itself, not through text shaping: shaping may
/// take the character from another installed font (old Nerd Fonts put a
/// squirrel where the markdown icon is now).
fn icon_glyph(c: char) -> Option<IconGlyph> {
    thread_local! {
        static FACE: Option<ttf_parser::Face<'static>> = ttf_parser::Face::parse(crate::settings::SYMBOLS_FONT_FILE, 0).ok();
    }
    FACE.with(|face| {
        let face = face.as_ref()?;
        let id = face.glyph_index(c)?;
        let b = face.glyph_bounding_box(id)?;
        Some(IconGlyph { id: id.0 as u32, units_per_em: face.units_per_em() as f32, x0: b.x_min as f32, y0: b.y_min as f32, x1: b.x_max as f32, y1: b.y_max as f32 })
    })
}

/// A Nerd Font icon (Unicode private use areas).
fn is_icon(text: &str) -> bool {
    let mut chars = text.chars();
    matches!((chars.next(), chars.next()), (Some(c), None) if matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFD))
}

/// Keep the configured font’s icon proportions; only fit bundled fallback glyphs.
fn fallback_icon(text: &str, font: &Font, ts: &gpui::TextSystem) -> Option<IconGlyph> {
    let c = text.chars().next().filter(|_| is_icon(text))?;
    let id = ts.resolve_font(font);
    if ts.advance(id, px(crate::settings::font_size()), c).is_ok() {
        return None;
    }
    icon_glyph(c)
}

fn paste_image_fallback(vt: &mut vt::Vt, text: Option<&str>) -> Option<Vec<u8>> {
    // Windows console programs expect the terminal to paste clipboard text.
    if cfg!(windows) && let Some(text) = text {
        return Some(vt.paste_bytes(text));
    }
    let keystroke = Keystroke::parse("ctrl-v").ok()?;
    key_bytes(vt, &KeyDownEvent { keystroke, is_held: false, prefer_character_input: false })
}

/// What a key press sends to the program: the key described to libghostty,
/// which encodes it once, in the mode the program asked for (as Ghostty does).
fn key_bytes(vt: &mut vt::Vt, ev: &KeyDownEvent) -> Option<Vec<u8>> {
    // GPUI sets this preference on replayed shortcut prefixes too; only
    // Windows' native composition previews defer to the text input handler.
    #[cfg(windows)]
    if ev.prefer_character_input && gpui_windows::is_native_character_input(ev) {
        return None;
    }
    let k = &ev.keystroke;
    let m = k.modifiers;
    // libghostty leaves these aliases to fixterms, but GPUI drops their
    // control text. Legacy needs explicit aliases; negotiated modes keep the chord.
    if !vt.win32.on && vt.kitty_keyboard_flags() == 0 && m.control && !m.alt && !m.platform && !m.function {
        let alias = match k.key.as_str() {
            "[" if !m.shift => Some((GHOSTTY_KEY_BRACKET_LEFT, GHOSTTY_KEY_ESCAPE)),
            "i" if !m.shift => Some((GHOSTTY_KEY_I, GHOSTTY_KEY_TAB)),
            "m" if !m.shift => Some((GHOSTTY_KEY_M, GHOSTTY_KEY_ENTER)),
            _ => None,
        };
        if let Some((key, alias)) = alias {
            let legacy = vt.encode_key(alias, 0, 0, None, None);
            return Some(control_alias_bytes(vt, key, &k.key, false, legacy));
        }
        if matches!(k.key.as_str(), "-" | "_") {
            let shifted = m.shift || k.key == "_";
            let text = if shifted { "_" } else { "-" };
            return Some(control_alias_bytes(vt, GHOSTTY_KEY_MINUS, text, shifted, vec![0x1f]));
        }
    }
    if vt.win32.on && vt.kitty_keyboard_flags() == 0 {
        if k.key == "enter" && (m.shift || m.control || m.alt) {
            return Some(crate::win32_keys::enter(m.shift, m.control, m.alt));
        }
        // As a plain LF, ConPTY hands console programs Ctrl+Enter, so Ctrl+J goes as its key events.
        if k.key == "j" && m.control && !m.shift && !m.alt && !m.platform {
            return Some(b"\x1b[74;36;10;1;8;1_\x1b[74;36;10;0;8;1_".to_vec());
        }
        // ConPTY combines a bare Escape with the next key as an Alt chord.
        if k.key == "escape" {
            return Some(crate::win32_keys::escape(m.shift, m.control, m.alt));
        }
    }
    let Some((key, shifted, unshifted)) = map_key(&k.key) else {
        return k.key_char.as_ref().map(|text| text.as_bytes().to_vec());
    };
    let mut mods: GhosttyMods = 0;
    if m.shift || shifted {
        mods |= GHOSTTY_MODS_SHIFT as GhosttyMods;
    }
    if m.control {
        mods |= GHOSTTY_MODS_CTRL as GhosttyMods;
    }
    if m.alt {
        mods |= GHOSTTY_MODS_ALT as GhosttyMods;
        #[cfg(target_os = "macos")]
        if k.option_side == Some(gpui::OptionSide::Right)
            || (k.option_side == Some(gpui::OptionSide::Both) && gpui_macos::option_as_alt() == gpui_macos::OptionAsAlt::Right)
        {
            mods |= GHOSTTY_MODS_ALT_SIDE as GhosttyMods;
        }
    }
    if m.platform {
        mods |= GHOSTTY_MODS_SUPER as GhosttyMods;
    }
    let text = match k.key.as_str() {
        "space" => Some(" ".to_owned()),
        _ => k.key_char.clone(),
    };
    // macOS translates Option into text unless it is configured as Alt.
    // That text can be ASCII too (Slovenian Shift-Option-2 -> "@").
    // Other platforms keep Alt shortcuts unless they produced non-ASCII text.
    let mut consumed = mods & GHOSTTY_MODS_SHIFT as GhosttyMods;
    let option_as_alt = {
        #[cfg(target_os = "macos")]
        { gpui_macos::option_as_alt().uses_alt(k.option_side) }
        #[cfg(not(target_os = "macos"))]
        { false }
    };
    if m.alt && !option_as_alt && text.as_deref().is_some_and(|t| !t.is_empty() && (cfg!(target_os = "macos") || !t.is_ascii())) {
        consumed |= GHOSTTY_MODS_ALT as GhosttyMods;
    }
    Some(vt.encode_key(key, mods, consumed, text.as_deref(), unshifted))
}

fn control_alias_bytes(vt: &mut vt::Vt, key: GhosttyKey, text: &str, shifted: bool, legacy: Vec<u8>) -> Vec<u8> {
    // libghostty has no mode-2 getter. Probe with printable base text so its
    // encoder can preserve the chord when modifyOtherKeys requests CSI 27.
    let mods = GHOSTTY_MODS_CTRL as GhosttyMods | if shifted { GHOSTTY_MODS_SHIFT as GhosttyMods } else { 0 };
    let encoded = vt.encode_key(key, mods, 0, Some(text), text.chars().next());
    if encoded.starts_with(b"\x1b[27;") { encoded } else { legacy }
}

fn map_key(key: &str) -> Option<(GhosttyKey, bool, Option<char>)> {
    let named = match key {
        "enter" => GHOSTTY_KEY_ENTER,
        "tab" => GHOSTTY_KEY_TAB,
        "escape" => GHOSTTY_KEY_ESCAPE,
        "backspace" => GHOSTTY_KEY_BACKSPACE,
        "space" => return Some((GHOSTTY_KEY_SPACE, false, Some(' '))),
        "delete" => GHOSTTY_KEY_DELETE,
        "insert" => GHOSTTY_KEY_INSERT,
        "home" => GHOSTTY_KEY_HOME,
        "end" => GHOSTTY_KEY_END,
        "pageup" => GHOSTTY_KEY_PAGE_UP,
        "pagedown" => GHOSTTY_KEY_PAGE_DOWN,
        "up" => GHOSTTY_KEY_ARROW_UP,
        "down" => GHOSTTY_KEY_ARROW_DOWN,
        "left" => GHOSTTY_KEY_ARROW_LEFT,
        "right" => GHOSTTY_KEY_ARROW_RIGHT,
        _ => GHOSTTY_KEY_UNIDENTIFIED,
    };
    if named != GHOSTTY_KEY_UNIDENTIFIED {
        return Some((named, false, None));
    }
    // C enums are int on Linux and unsigned on macOS, so offsets take the constants' own type.
    if let Some(n) = key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=12).contains(&n)
    {
        return Some((GHOSTTY_KEY_F1 + (n - 1) as GhosttyKey, false, None));
    }
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    const SHIFTED: &[(char, char)] = &[
        ('~', '`'), ('!', '1'), ('@', '2'), ('#', '3'), ('$', '4'), ('%', '5'), ('^', '6'), ('&', '7'),
        ('*', '8'), ('(', '9'), (')', '0'), ('_', '-'), ('+', '='), ('{', '['), ('}', ']'), ('|', '\\'),
        (':', ';'), ('"', '\''), ('<', ','), ('>', '.'), ('?', '/'),
    ];
    let (base, shifted) = match SHIFTED.iter().find(|(s, _)| *s == c) {
        Some((_, b)) => (*b, true),
        None => (c, false),
    };
    let code = match base {
        'a'..='z' => GHOSTTY_KEY_A + (base as u8 - b'a') as GhosttyKey,
        '0'..='9' => GHOSTTY_KEY_DIGIT_0 + (base as u8 - b'0') as GhosttyKey,
        '`' => GHOSTTY_KEY_BACKQUOTE,
        '\\' => GHOSTTY_KEY_BACKSLASH,
        '[' => GHOSTTY_KEY_BRACKET_LEFT,
        ']' => GHOSTTY_KEY_BRACKET_RIGHT,
        ',' => GHOSTTY_KEY_COMMA,
        '=' => GHOSTTY_KEY_EQUAL,
        '-' => GHOSTTY_KEY_MINUS,
        '.' => GHOSTTY_KEY_PERIOD,
        '\'' => GHOSTTY_KEY_QUOTE,
        ';' => GHOSTTY_KEY_SEMICOLON,
        '/' => GHOSTTY_KEY_SLASH,
        _ => GHOSTTY_KEY_UNIDENTIFIED,
    };
    Some((code, shifted, Some(base)))
}

fn ligature_features(enabled: bool) -> FontFeatures {
    static FEATURES: std::sync::LazyLock<[FontFeatures; 2]> = std::sync::LazyLock::new(|| {
        [0, 1].map(|value| FontFeatures(Arc::new(vec![("calt".into(), value), ("liga".into(), value), ("dlig".into(), 0)])))
    });
    FEATURES[usize::from(enabled)].clone()
}

fn cell_font(bold: bool, italic: bool) -> Font {
    let mut f = font(crate::settings::terminal_font());
    f.features = ligature_features(false);
    f.weight = if bold { FontWeight::BOLD } else { FontWeight::MEDIUM };
    f.style = if italic { FontStyle::Italic } else { FontStyle::Normal };
    f
}

// JetBrains Mono joins punctuation, so ordinary ASCII output can keep using
// the ligatures-off font even when the setting is enabled.
fn needs_ligatures(text: &str, font: &Font) -> bool {
    font.family.as_ref() != crate::settings::DEFAULT_FONT
        || !text.is_ascii()
        || text.as_bytes().windows(2).any(|pair| pair[0].is_ascii_punctuation() && pair[1].is_ascii_punctuation())
}

#[derive(Clone, Copy, Debug)]
struct CellMetrics {
    size: Size<Pixels>,
    /// How far every glyph moves right in its cell, as Ghostty's `renderGlyph` (`glyph_x`).
    glyph_x: Pixels,
    baseline: Pixels,
    underline: Pixels,
    underline_thickness: Pixels,
    strike: Pixels,
    strike_thickness: Pixels,
}

fn cell_metrics(window: &Window) -> CellMetrics {
    let ts = window.text_system();
    let id = ts.resolve_font(&cell_font(false, false));
    let (fs, scale) = (crate::settings::font_size(), window.scale_factor());
    // Asked for on every frame of every terminal; the answer only changes with the font, size or scale.
    thread_local!(static LAST: Cell<Option<((FontId, u32, u32), CellMetrics)>> = const { Cell::new(None) });
    let key = (id, fs.to_bits(), scale.to_bits());
    if let Some((_, metrics)) = LAST.get().filter(|(last, _)| *last == key) {
        return metrics;
    }
    let metrics = font_cell_metrics(ts, id, fs, scale);
    LAST.set(Some((key, metrics)));
    metrics
}

fn font_cell_metrics(ts: &WindowTextSystem, id: FontId, fs: f32, scale: f32) -> CellMetrics {
    // FreeType uses integer y_ppem for metrics; CoreText uses the requested size.
    let em = if cfg!(target_os = "macos") { fs * scale } else { (fs * scale).round().max(1.0) };
    let metrics = ts.font_metrics(id);
    let unit = em / metrics.units_per_em.max(1) as f32;
    let hhea_data = ts.font_table(id, *b"hhea");
    let os2_data = ts.font_table(id, *b"OS/2");
    let post_data = ts.font_table(id, *b"post");
    let hhea = hhea_data.as_deref().and_then(ttf_parser::hhea::Table::parse);
    let os2 = os2_data.as_deref().and_then(ttf_parser::os2::Table::parse);
    let post = post_data.as_deref().and_then(ttf_parser::post::Table::parse);
    // Match Ghostty's hhea / USE_TYPO_METRICS / typo / Windows fallback order.
    let (ascent, descent, gap) = if let Some(hhea) = hhea {
        if let Some(os2) = os2 {
            if os2.use_typographic_metrics() {
                (os2.typographic_ascender() as f32, os2.typographic_descender() as f32, os2.typographic_line_gap() as f32)
            } else if hhea.ascender != 0 || hhea.descender != 0 {
                (hhea.ascender as f32, hhea.descender as f32, hhea.line_gap as f32)
            } else if os2.typographic_ascender() != 0 || os2.typographic_descender() != 0 {
                (os2.typographic_ascender() as f32, os2.typographic_descender() as f32, os2.typographic_line_gap() as f32)
            } else {
                (os2.windows_ascender() as f32, -(os2.windows_descender() as f32), 0.0)
            }
        } else {
            (hhea.ascender as f32, hhea.descender as f32, hhea.line_gap as f32)
        }
    } else {
        (metrics.ascent, metrics.descent, metrics.line_gap)
    };
    let face_height = (ascent - descent + gap) * unit;
    let height = face_height.round().max(1.0);
    let baseline_bottom = (gap * unit / 2.0 - descent * unit - (height - face_height) / 2.0).round();
    let baseline = height - baseline_bottom;
    let measured_height = |ch| ts.typographic_bounds(id, px(metrics.units_per_em as f32), ch).ok()
        .map(|b| f32::from(b.size.height)).filter(|h| *h > 0.0);
    let ex = os2.and_then(|o| o.x_height()).filter(|h| *h > 0).map(|h| h as f32)
        .or_else(|| measured_height('x')).unwrap_or_else(|| {
            let cap = os2.and_then(|o| o.capital_height()).filter(|h| *h > 0).map(|h| h as f32)
                .or_else(|| measured_height('H')).unwrap_or(ascent * 0.75);
            cap * 0.75
        });
    let ul = post.map(|p| p.underline_metrics);
    let st = os2.map(|o| o.strikeout_metrics());
    let ul_thick = ul.filter(|m| m.thickness > 0).map_or(ex * unit * 0.15, |m| m.thickness as f32 * unit);
    let st_thick = st.filter(|m| m.thickness > 0).map_or(ul_thick, |m| m.thickness as f32 * unit);
    let ul_pos = ul.filter(|m| m.thickness != 0 || m.position != 0).map_or(-ul_thick, |m| m.position as f32 * unit);
    let st_pos = st.filter(|m| m.thickness != 0 || m.position != 0).map_or((ex * unit + st_thick) * 0.5, |m| m.position as f32 * unit);
    let face_width = (' '..='~').filter_map(|c| ts.advance(id, px(fs * scale), c).ok())
        .map(|s| f32::from(s.width)).reduce(f32::max).unwrap_or(fs * scale * 0.6);
    let width = face_width.round().max(1.0);
    CellMetrics {
        size: size(px(width / scale), px(height / scale)),
        glyph_x: px(glyph_x(width, face_width) / scale),
        baseline: px(baseline / scale),
        underline: px((baseline - ul_pos).round() / scale),
        underline_thickness: px(ul_thick.ceil().max(1.0) / scale),
        strike: px((baseline - st_pos).round() / scale),
        strike_thickness: px(st_thick.ceil().max(1.0) / scale),
    }
}

pub fn cell_size(window: &Window) -> Size<Pixels> {
    cell_metrics(window).size
}

/// Ghostty's re-centring of glyphs in their cells (`renderGlyph`), in device
/// pixels: half the cell's difference from the face's unrounded advance.
/// CoreText (`font/face/coretext.zig`) keeps, when the cell is the narrower,
/// only the part under a whole pixel, so glyphs keep their subpixel phase
/// without sliding a pixel left; FreeType (`font/face/freetype.zig`) moves
/// only into a wider cell, by whole pixels, to keep hinting.
fn glyph_x(cell_width: f32, face_width: f32) -> f32 {
    let dx = (cell_width - face_width) / 2.0;
    if cfg!(target_os = "macos") {
        if dx < 0.0 { dx - dx.trunc() } else { dx }
    } else if dx > 0.0 {
        dx.round()
    } else {
        0.0
    }
}

/// Where a cell's shaped text paints from: its baseline on the cell's, moved across by `glyph_x`.
fn text_origin(line: &ShapedLine, origin: Point<Pixels>, metrics: CellMetrics) -> Point<Pixels> {
    let gpui_baseline = (metrics.size.height - line.ascent - line.descent) / 2.0 + line.ascent;
    origin + point(metrics.glyph_x, metrics.baseline - gpui_baseline)
}

fn paint_cell_text(line: &ShapedLine, origin: Point<Pixels>, metrics: CellMetrics, window: &mut Window, cx: &mut App) {
    let origin = text_origin(line, origin, metrics);
    let _ = line.paint(origin, metrics.size.height, TextAlign::Left, None, window, cx);
}

// Force-width shaping moves glyph origins, but does not resize fallback glyphs.
fn fallback_size(c: &vt::Cell, font: &Font, width: Pixels, ts: &gpui::WindowTextSystem) -> Option<Pixels> {
    if c.wide || c.text.is_ascii() {
        return None;
    }
    let first = c.text.chars().next()?;
    let size = px(crate::settings::font_size());
    let primary = ts.resolve_font(font);
    if ts.advance(primary, size, first).is_ok() {
        return None;
    }
    let run = TextRun { len: c.text.len(), font: font.clone(), ..Default::default() };
    let line = ts.shape_line(c.text.clone().into(), size, &[run], None);
    (line.width() > width).then(|| size * f32::from(width) / f32::from(line.width()))
}

/// One piece of a row's drawing, in cells from the row's start.
enum RowOp {
    Bg { from: usize, to: usize, color: Hsla },
    Sprite { x: usize, text: String, color: Hsla },
    Icon { x: usize, offset: Point<Pixels>, font: FontId, glyph: GlyphId, size: Pixels, color: Hsla },
    Text { x: usize, line: ShapedLine },
    /// An underline in its style and color, a strikethrough in the text's color.
    Decoration { from: usize, to: usize, underline: Option<(vt::Underline, Hsla)>, strike: Option<Hsla> },
}

/// A row's drawing: its backgrounds, merged into runs of one color, then its
/// text in runs of one style (wide characters, sprites and icons on their own),
/// then its underlines and strikethroughs.
fn row_ops(row: &[vt::Cell], cell: Size<Pixels>, cursor: Option<usize>, window: &mut Window) -> Vec<RowOp> {
    crate::bench::count(&crate::bench::ROWS);
    let ligatures = crate::settings::get().font_ligatures;
    let mut ops = Vec::new();
    let mut x = 0;
    while x < row.len() {
        let Some(bg) = row[x].bg else {
            x += 1;
            continue;
        };
        let start = x;
        while x < row.len() && row[x].bg == Some(bg) {
            x += 1;
        }
        ops.push(RowOp::Bg { from: start, to: x, color: hsla(bg) });
    }
    let mut x = 0;
    while x < row.len() {
        let start = x;
        let c = &row[start];
        // Consume the first cell before dispatch: every path must make progress,
        // even when a private-use character has no bundled icon glyph.
        x += 1;
        if c.text.is_empty() && c.underline.is_none() && !c.strike {
            continue;
        }
        let color = cell_color(c);
        if crate::sprites::is_sprite(&c.text) {
            ops.push(RowOp::Sprite { x: start, text: c.text.clone(), color });
            continue;
        }
        let mut text_font = cell_font(c.bold, c.italic);
        if let Some(icon) = fallback_icon(&c.text, &text_font, window.text_system()) {
            // Fit missing icons from the bundled font by their outlines:
            // centered, as tall as fits, two cells wide when a space
            // follows (prompts, statuslines, file trees).
            let room = if row.get(x).is_none_or(|d| d.text.trim().is_empty()) { 2.0 } else { 1.0 };
            let (w, h) = (f32::from(cell.width) * room, f32::from(cell.height));
            let (gw, gh) = ((icon.x1 - icon.x0).max(1.0), (icon.y1 - icon.y0).max(1.0));
            // Up to ~1.5 cells of two, so it doesn't touch the next word.
            let scale = (w * if room > 1.0 { 0.75 } else { 0.9 } / gw).min(h * 0.72 / gh);
            // Centered in its own cell; a wider icon starts at the cell
            // and spills into the space after it.
            let cw = f32::from(cell.width);
            let left = ((cw - gw * scale) / 2.0).max(0.0) - icon.x0 * scale;
            let baseline = (h - gh * scale) / 2.0 + icon.y1 * scale;
            let font = window.text_system().resolve_font(&font(crate::settings::SYMBOLS_FONT));
            let size = px(scale * icon.units_per_em);
            ops.push(RowOp::Icon { x: start, offset: point(px(left), px(baseline)), font, glyph: GlyphId(icon.id), size, color });
            continue;
        }
        let fitted_size = fallback_size(c, &text_font, cell.width, window.text_system());
        let mut text = if c.text.is_empty() { " ".to_owned() } else { c.text.clone() };
        let mut positions = vec![(0, px(0.0))];
        // Shape the cursor cell separately, so its plain glyph doesn't cover a ligature.
        if !c.wide && fitted_size.is_none() && cursor != Some(start) {
            while x < row.len() {
                let d = &row[x];
                let same = !d.wide
                    && (!ligatures || d.bg == c.bg)
                    && d.fg == c.fg
                    && d.bold == c.bold
                    && d.italic == c.italic
                    && d.faint == c.faint
                    && d.underline == c.underline
                    && d.strike == c.strike;
                // Bundled fallback icons are fitted separately from the text run.
                if !same || cursor == Some(x) || (d.text.is_empty() && d.underline.is_none() && !d.strike) || crate::sprites::is_sprite(&d.text) || fallback_icon(&d.text, &text_font, window.text_system()).is_some() || fallback_size(d, &text_font, cell.width, window.text_system()).is_some() {
                    break;
                }
                positions.push((text.len(), cell.width * (x - start) as f32));
                text.push_str(if d.text.is_empty() { " " } else { &d.text });
                x += 1;
            }
        }
        if text.trim_matches(' ').is_empty() && c.underline.is_none() && !c.strike {
            continue;
        }
        if ligatures && needs_ligatures(&text, &text_font) {
            text_font.features = ligature_features(true);
        }
        let run = TextRun {
            len: text.len(),
            font: text_font,
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let width = cell.width * if c.wide { 2.0 } else { (x - start) as f32 };
        let line = window.text_system().shape_line(text.into(), fitted_size.unwrap_or_else(|| px(crate::settings::font_size())), &[run], None)
            .with_cell_positions(&positions, width);
        ops.push(RowOp::Text { x: start, line });
    }
    row_decorations(row, &mut ops);
    ops
}

/// A cell's text color, dimmed when faint.
fn cell_color(c: &vt::Cell) -> Hsla {
    hsla(c.fg).opacity(if c.faint { 0.6 } else { 1.0 })
}

/// A row's underlines and strikethroughs, from its cells alone, so sprites,
/// icons and blanks get them too. Neighbours that look the same share one.
fn row_decorations(row: &[vt::Cell], ops: &mut Vec<RowOp>) {
    let mut x = 0;
    while x < row.len() {
        let c = &row[x];
        let start = x;
        x += if c.wide { 2 } else { 1 };
        if c.underline.is_none() && !c.strike {
            continue;
        }
        let color = cell_color(c);
        let underline = c.underline.map(|s| (s, c.underline_color.map_or(color, |u| hsla(u).opacity(color.a))));
        let strike = c.strike.then_some(color);
        match ops.last_mut() {
            Some(RowOp::Decoration { to, underline: u, strike: s, .. }) if *to == start && *u == underline && *s == strike => *to = x,
            _ => ops.push(RowOp::Decoration { from: start, to: x, underline, strike }),
        }
    }
}

/// Ink for a note on a `raised` chip over the terminal: the terminal's own, unless the theme keeps
/// terminals apart from the panels, whose ink it then takes.
fn chip_ink() -> Hsla {
    let theme = crate::settings::theme();
    if theme.get("terminal_background") == theme.get("background") { hsla(vt::theme().fg) } else { crate::settings::color("foreground") }
}

/// The find field's editor colors, following the theme at open time.
fn find_input_style() -> InputEditorStyle {
    // A theme may use `input` as a strong border (neo-brutalism's black) that no text reads on.
    let (popover, input) = (crate::settings::color("popover"), crate::settings::color("input"));
    let readable = crate::window::contrast(crate::settings::color("foreground"), popover.blend(input)) >= 4.5;
    InputEditorStyle {
        foreground: crate::settings::color("foreground"),
        muted_foreground: crate::settings::color("muted"),
        background: if readable { input } else { popover },
        border: crate::settings::color("border"),
        selection: crate::settings::color("selection"),
        caret: crate::settings::color("foreground"),
        ..InputEditorStyle::default()
    }
}

fn paint_grid(bounds: Bounds<Pixels>, grid: &Rc<RefCell<Grid>>, focused: bool, window: &mut Window, cx: &mut App) {
    crate::bench::count(&crate::bench::GRID);
    let mut g = grid.borrow_mut();
    let cell = g.cell;
    let metrics = cell_metrics(window);
    let (pad_x, pad_y) = pad();
    // Rows rarely fill the height exactly: split what's left above and below.
    let spare = (f32::from(bounds.size.height) - 2.0 * pad_y - f32::from(cell.height) * g.vt.rows as f32).max(0.0);
    let scale = window.scale_factor();
    let snap = |v: Pixels| px((f32::from(v) * scale).round() / scale);
    let origin = bounds.origin + point(px(pad_x), px(pad_y + (spare / 2.0).floor()));
    let origin = point(snap(origin.x), snap(origin.y));
    g.origin = origin;
    let frame = g.vt.frame();
    let placements = g.vt.placements();
    let mut images: Vec<(bool, Bounds<Pixels>, Arc<RenderImage>)> = Vec::new();
    let mut keep = std::collections::HashSet::new();
    for p in &placements {
        let key = (p.image, p.generation, p.source);
        keep.insert(key);
        if !g.images.contains_key(&key)
            && let Some((w, h, bgra)) = g.vt.image_bgra(p.image, p.source)
            && let Some(buf) = image::RgbaImage::from_raw(w, h, bgra)
        {
            g.images.insert(key, Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(buf)])));
        }
        if let Some(img) = g.images.get(&key) {
            let [x, y, mut width, mut height] = p.pixel_geometry(f32::from(cell.width), f32::from(cell.height));
            if p.cell_pixels.is_none() {
                // Direct placements are in device pixels.
                width /= scale;
                height /= scale;
            }
            let pos = origin + point(px(x), px(y));
            // Placeholder runs contain no text and must cover explicit cell backgrounds.
            let below = p.z < 0 && p.cell_pixels.is_none();
            images.push((below, Bounds::new(pos, size(px(width), px(height))), img.clone()));
        }
    }
    g.images.retain(|k, _| keep.contains(k));
    let link_spans = g.link_spans.clone();
    let (typed, labels) = g.labels.clone();
    let marked = g.marked.clone();
    drop(g);

    window.paint_quad(fill(bounds, hsla(frame.bg).opacity(crate::settings::get().terminal_opacity)));
    let at = |x: usize, y: usize| origin + point(cell.width * x as f32, cell.height * y as f32);
    // Edges round to device pixels, so cells side by side meet without seams.
    let snap_box = |b: Bounds<Pixels>| {
        let (x0, x1) = (snap(b.origin.x), snap(b.origin.x + b.size.width));
        let (y0, y1) = (snap(b.origin.y), snap(b.origin.y + b.size.height));
        Bounds::new(point(x0, y0), size(x1 - x0, y1 - y0))
    };
    let paint_images = |below: bool, window: &mut Window| {
        for (image_below, b, img) in &images {
            if *image_below == below {
                let _ = window.paint_image(*b, *b, Corners::default(), img.clone(), 0, false);
            }
        }
    };
    paint_images(true, window);

    // Each row's drawing is built once and painted again while the row is the
    // same (`Vt::frame` keeps a row libghostty didn't change): an agent's spinner
    // line rebuilds one row, not the whole screen.
    let ligatures = crate::settings::get().font_ligatures;
    let cursor = frame.cursor_cell.filter(|_| ligatures);
    let with = (crate::settings::font_size().to_bits(), cell, crate::settings::terminal_font(), crate::settings::fonts_added(), ligatures);
    // When every row changed (output scrolling), nothing is kept: the next
    // frame would find none of them the same.
    let mut painted = std::mem::take(&mut grid.borrow_mut().painted);
    if grid.borrow().painted_with != with || frame.all {
        painted.clear();
    }
    painted.truncate(frame.rows.len());
    for (y, row) in frame.rows.iter().enumerate() {
        let column = cursor.filter(|(_, cy)| *cy as usize == y).map(|(x, _)| x as usize);
        if frame.all || painted.get(y).is_none_or(|(r, _, c)| !Rc::ptr_eq(r, row) || *c != column) {
            let ops = row_ops(row, cell, column, window);
            if y < painted.len() {
                painted[y] = (row.clone(), ops, column);
            } else {
                painted.push((row.clone(), ops, column));
            }
        }
    }

    // Paint all program backgrounds first, then search overlays, then text.
    // This lets a match highlight sit below glyphs without contaminating
    // cached RowOps or the terminal's own selection/copy state.
    for (y, (_, ops, _)) in painted.iter().enumerate() {
        for op in ops {
            match op {
                RowOp::Bg { from, to, color } => {
                    let b = Bounds::new(at(*from, y), size(cell.width * (to - from) as f32, cell.height));
                    window.paint_quad(fill(snap_box(b), *color));
                }
                _ => {}
            }
        }
    }
    for selected in [false, true] {
        for span in frame.search_spans.iter().filter(|span| span.selected == selected) {
            let y = span.row as usize;
            let Some(row) = frame.rows.get(y) else { continue };
            let start = span.start as usize;
            let end = (span.end as usize + 1).min(row.len());
            if start >= end {
                continue;
            }
            let opacity = if selected { 0.55 } else { 0.28 };
            let highlight = crate::settings::color("accent").opacity(opacity);
            let b = Bounds::new(at(start, y), size(cell.width * (end - start) as f32, cell.height));
            window.paint_quad(fill(snap_box(b), highlight));
        }
    }
    for (y, (_, ops, _)) in painted.iter().enumerate() {
        for op in ops {
            match op {
                RowOp::Bg { .. } => {}
                RowOp::Sprite { x, text, color } => crate::sprites::paint(text, Bounds::new(at(*x, y), cell), *color, window),
                RowOp::Icon { x, offset, font, glyph, size, color } => {
                    let _ = window.paint_glyph(at(*x, y) + *offset, *font, *glyph, *size, *color);
                }
                RowOp::Text { x, line } => {
                    paint_cell_text(line, at(*x, y), metrics, window, cx);
                }
                RowOp::Decoration { from, to, underline, strike } => {
                    let width = cell.width * (to - from) as f32;
                    let line = |offset: Pixels, thickness: Pixels| snap_box(Bounds::new(at(*from, y) + point(px(0.0), offset), size(width, thickness)));
                    let (top, thick) = (metrics.underline, metrics.underline_thickness);
                    match *underline {
                        None => {}
                        Some((vt::Underline::Single, color)) => window.paint_quad(fill(line(top, thick), color)),
                        Some((vt::Underline::Double, color)) => {
                            // A line above and a line below where the single one is, as Ghostty draws it.
                            let top = top.min(cell.height - thick * 2.0);
                            window.paint_quad(fill(line(top - thick, thick), color));
                            window.paint_quad(fill(line(top + thick, thick), color));
                        }
                        Some((vt::Underline::Curly, color)) => {
                            // GPUI's wave is three thicknesses tall, around its middle.
                            let offset = (top - thick).min(cell.height - thick * 3.0);
                            let style = UnderlineStyle { thickness: thick, color: Some(color), wavy: true };
                            window.paint_underline(at(*from, y) + point(px(0.0), offset), width, &style);
                        }
                        Some((vt::Underline::Dotted, color)) => {
                            // Dots wider than the line and about a dot apart, at least one a cell, as Ghostty draws them.
                            let (width, radius) = (f32::from(cell.width) * scale, std::f32::consts::FRAC_1_SQRT_2 * f32::from(thick) * scale);
                            let count = (width / (4.0 * radius)).ceil().min((width / (3.0 * radius)).floor()).min((width / (2.0 * radius + 1.0)).floor()).max(1.0);
                            let (step, dot) = (cell.width / count, px(2.0 * radius / scale));
                            let offset = (top + (thick - dot) / 2.0).min(cell.height - dot);
                            for i in 0..(to - from) * count as usize {
                                let b = Bounds::new(at(*from, y) + point(step * (i as f32 + 0.5) - dot / 2.0, offset), size(dot, dot));
                                window.paint_quad(fill(b, color).corner_radii(dot / 2.0));
                            }
                        }
                        Some((vt::Underline::Dashed, color)) => {
                            // In every cell a dash, a gap, and the start of the next dash, as Ghostty draws it.
                            let width = f32::from(cell.width) * scale;
                            let dash = (width / 3.0).floor() + 1.0;
                            for x in *from..*to {
                                for (start, len) in [(0.0, dash.min(width)), (2.0 * dash, (width - 2.0 * dash).max(0.0))] {
                                    let b = Bounds::new(at(x, y) + point(px(start / scale), top), size(px(len / scale), thick));
                                    window.paint_quad(fill(snap_box(b), color));
                                }
                            }
                        }
                    }
                    if let Some(color) = *strike {
                        window.paint_quad(fill(line(metrics.strike, metrics.strike_thickness), color));
                    }
                }
            }
        }
    }
    {
        let mut g = grid.borrow_mut();
        (g.painted, g.painted_with) = (painted, with);
    }

    for &(y, x0, x1) in &link_spans {
        let Some(row) = frame.rows.get(y as usize) else { continue };
        let color = row.get(x0 as usize).map_or(hsla(vt::theme().fg), |c| hsla(c.fg));
        let (x0, x1) = (x0 as usize, (x1 as usize + 1).min(row.len()));
        let line = Bounds::new(at(x0, y as usize) + point(px(0.0), metrics.underline), size(cell.width * (x1 - x0) as f32, metrics.underline_thickness));
        window.paint_quad(fill(snap_box(line), color));
    }

    paint_images(false, window);

    if let Some(cur) = frame.cursor {
        let (x, y) = (cur.x as usize, cur.y as usize);
        let wide = frame.rows.get(y).and_then(|r| r.get(x)).is_some_and(|c| c.wide);
        let w = cell.width * if wide { 2.0 } else { 1.0 };
        let color = hsla(cur.color);
        let p = at(x, y);
        match (focused, cur.shape) {
            (true, CursorShape::Block) => {
                window.paint_quad(fill(snap_box(Bounds::new(p, size(w, cell.height))), color));
                if let Some(c) = frame.rows.get(y).and_then(|r| r.get(x)).filter(|c| !c.text.is_empty()) {
                    let run = TextRun {
                        len: c.text.len(),
                        font: cell_font(c.bold, c.italic),
                        color: hsla(frame.bg),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(c.text.clone().into(), px(crate::settings::font_size()), &[run], None);
                    paint_cell_text(&line, p, metrics, window, cx);
                }
            }
            (true, CursorShape::Bar) => window.paint_quad(fill(snap_box(Bounds::new(p, size(px(2.0), cell.height))), color)),
            (true, CursorShape::Underline) => window.paint_quad(fill(
                snap_box(Bounds::new(p + point(px(0.0), cell.height - px(2.0)), size(w, px(2.0)))),
                color,
            )),
            _ => window.paint_quad(outline(snap_box(Bounds::new(p, size(w, cell.height))), color, BorderStyle::Solid)),
        }
    }
    // What an input method is composing, at the cursor (hidden or not):
    // underlined, on the terminal's background so the cells under it don't
    // show through.
    if let (Some((cx_, cy_)), Some(text)) = (frame.cursor_cell, marked.filter(|t| !t.is_empty())) {
        let p = at(cx_ as usize, cy_ as usize);
        let fg = hsla(vt::theme().fg);
        let run = TextRun {
            len: text.len(),
            font: cell_font(false, false),
            color: fg,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().shape_line(text.into(), px(crate::settings::font_size()), &[run], None);
        window.paint_quad(fill(snap_box(Bounds::new(p, size(line.width, cell.height))), hsla(frame.bg)));
        paint_cell_text(&line, p, metrics, window, cx);
        let underline = Bounds::new(p + point(px(0.0), metrics.underline), size(line.width, metrics.underline_thickness));
        window.paint_quad(fill(snap_box(underline), fg));
    }
    // Hint labels, over the text at each place and kept inside the pane.
    for (row, col, label) in labels {
        let ink = crate::settings::color("accent_foreground");
        let runs: Vec<TextRun> = [(typed, ink.opacity(0.45)), (label.len().saturating_sub(typed), ink)]
            .into_iter()
            .filter(|(len, _)| *len > 0)
            .map(|(len, color)| TextRun { len, font: cell_font(true, false), color, background_color: None, underline: None, strikethrough: None })
            .collect();
        let line = window.text_system().shape_line(label.into(), px(crate::settings::font_size()), &runs, None);
        let width = line.width + px(4.0);
        let p = at(col as usize, row as usize);
        let x = p.x.min(bounds.origin.x + bounds.size.width - width).max(bounds.origin.x);
        let y = p.y.min(bounds.origin.y + bounds.size.height - cell.height).max(bounds.origin.y);
        let mut back = crate::settings::color("accent");
        back.a = 1.0;
        window.paint_quad(fill(snap_box(Bounds::new(point(x, y), size(width, cell.height))), back).corner_radii(px(3.0)));
        let _ = line.paint(point(x + px(2.0), y), cell.height, TextAlign::Left, None, window, cx);
    }
    {
        let mut g = grid.borrow_mut();
        g.cursor_at = frame.cursor_cell.map(|(x, y)| Bounds::new(at(x as usize, y as usize), cell));
        // As in HyperOx, hide on the alternate screen and below five columns.
        g.thumb = None;
        g.track = None;
        let sb = g.vt.scrollbar();
        let track = f32::from(cell.height) * f32::from(g.vt.rows);
        if crate::settings::get().pane_scrollbars
            && !g.vt.alt_screen()
            && g.vt.cols > 4
            && let Some((top, len)) = scrollbar_thumb(sb.total, sb.offset, sb.len, track, f32::from(cell.height))
        {
            let lane = scrollbar_lane(bounds, origin, cell.width * f32::from(g.vt.cols), px(track));
            let hovered = g.hover.is_some_and(|p| lane.contains(&p));
            let strong = scrollbar_strong(hovered, g.scrolled_at.map(|t| t.elapsed()));
            let w = px(scrollbar_width(hovered));
            let x = lane.origin.x + lane.size.width - w - px(2.0);
            let color = crate::settings::color("muted");
            let rail = Bounds::new(point(x + w / 2.0 - px(0.5), origin.y), size(px(1.0), px(track)));
            window.paint_quad(fill(snap_box(rail), color.opacity(if strong { 0.6 } else { 0.5 })));
            let thumb = Bounds::new(point(x, origin.y + px(top)), size(w, px(len)));
            window.paint_quad(fill(snap_box(thumb), color.opacity(if strong { 1.0 } else { 0.75 })).corner_radii(w / 2.0));
            g.thumb = Some(Bounds::new(point(lane.origin.x, thumb.origin.y), size(lane.size.width, thumb.size.height)));
            g.track = Some(lane);
        }
        // A copy chip at the right end of a hovered command line (not on the alternate screen: its rows aren't stable text).
        g.chip = None;
        if !g.vt.alt_screen()
            && let Some(h) = g.hover.filter(|h| bounds.contains(h) && h.y >= origin.y)
        {
            let hovered = (f32::from(h.y - origin.y) / f32::from(cell.height)) as u16;
            // A command the terminal wrapped is one line: any of its rows shows the chip, on the last.
            if let Some((_, row)) = g.vt.logical_line(hovered).filter(|(t, _)| command_on_line(t).is_some()) {
                let font_size = px(crate::settings::font_size());
                let color = crate::settings::color("muted");
                let run = TextRun { len: 4, font: cell_font(false, false), color, background_color: None, underline: None, strikethrough: None };
                let line = window.text_system().shape_line("Copy".into(), font_size, &[run], None);
                let w = line.width + px(12.0);
                let right = origin.x + cell.width * f32::from(g.vt.cols) - px(12.0);
                let chip = Bounds::new(point((right - w).max(origin.x), origin.y + cell.height * row as f32), size(w, cell.height));
                let hot = chip.contains(&h);
                // Opaque at once: nothing of the line under it may show through.
                let mut back = crate::settings::color(if hot { "hover" } else { "popover" });
                back.a = 1.0;
                window.paint_quad(fill(snap_box(chip), back).corner_radii(px(4.0)));
                let _ = line.paint(chip.origin + point(px(6.0), px(0.0)), cell.height, TextAlign::Left, None, window, cx);
                g.chip = Some((chip, row));
            }
        }
    }
}

/// OS text input (AltGr, Pinyin, Japanese, Korean, dead keys) types here.
/// Native composition previews reach this handler; other keys go through
/// `key_bytes`. The program gets the finished text as it is.
impl EntityInputHandler for TerminalView {
    fn text_for_range(&mut self, range: std::ops::Range<usize>, adjusted: &mut Option<std::ops::Range<usize>>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<String> {
        let marked = self.grid.borrow().marked.clone().unwrap_or_default();
        let units: Vec<u16> = marked.encode_utf16().collect();
        let range = range.start.min(units.len())..range.end.min(units.len());
        *adjusted = Some(range.clone());
        Some(String::from_utf16_lossy(&units[range]))
    }

    fn selected_text_range(&mut self, _ignore_disabled: bool, _w: &mut Window, _cx: &mut Context<Self>) -> Option<UTF16Selection> {
        let len = self.grid.borrow().marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection { range: len..len, reversed: false })
    }

    fn marked_text_range(&self, _w: &mut Window, _cx: &mut Context<Self>) -> Option<std::ops::Range<usize>> {
        self.grid.borrow().marked.as_ref().filter(|m| !m.is_empty()).map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _w: &mut Window, cx: &mut Context<Self>) {
        self.grid.borrow_mut().marked = None;
        cx.notify();
    }

    fn replace_text_in_range(&mut self, _range: Option<std::ops::Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.grid.borrow_mut().marked = None;
        // While the find field holds the keys, the input-method path must not
        // be a way around that (see `key_down`); with the terminal focused,
        // input methods type into the program as usual.
        if self.hinting.is_some() {
            // Committed ASCII letters are typed letters; other text goes nowhere.
            if self.confirming() && !text.is_empty() {
                self.close_hints(cx);
            } else if text.chars().all(|c| c.is_ascii_alphabetic()) {
                text.chars().for_each(|letter| self.type_hint(letter, false, cx));
            }
        } else if !self.find_field_focused(window, cx) && !text.is_empty() && !(self.hints_just_gone(cx) && text.chars().all(|c| c.is_ascii_alphabetic())) {
            self.send_by_hand(text.as_bytes(), text);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<std::ops::Range<usize>>,
        text: &str,
        _selected: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Composition previews stay out of the terminal too while the find
        // field holds the keys; with the terminal focused they show as usual.
        if self.hinting.is_some() || self.find_field_focused(window, cx) {
            return;
        }
        self.grid.borrow_mut().marked = (!text.is_empty()).then(|| text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(&mut self, range: std::ops::Range<usize>, _element: Bounds<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        let g = self.grid.borrow();
        let at = g.cursor_at?;
        Some(Bounds::new(at.origin + point(g.cell.width * range.start as f32, px(0.0)), at.size))
    }

    fn character_index_for_point(&mut self, _point: Point<Pixels>, _w: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        None
    }
}

fn asleep_card(a: Asleep, cx: &mut Context<TerminalView>) -> Div {
    let color = crate::settings::color;
    let line = |text: String| div().max_w_full().truncate().text_color(color("muted")).child(text);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .p_4()
        .bg(hsla(vt::theme().bg))
        .text_sm()
        .child(div().max_w_full().truncate().text_color(hsla(vt::theme().fg)).child(a.name))
        .child(line(a.folder))
        .child(line(a.comes_back))
        .when_some(a.error, |d, error| d.child(div().max_w_full().text_color(color("blocked")).child(error)))
        .child(
            div()
                .id("continue")
                .role(Role::Button)
                .aria_label("Continue")
                .px_4()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .bg(color("accent"))
                .text_color(color("accent_foreground"))
                .hover(|s| s.opacity(0.9))
                .child(if a.waking { "Starting…" } else { "Continue" })
                .on_click(cx.listener(|_, _, _, cx| cx.emit(TerminalEvent::Wake))),
        )
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::bench::count(&crate::bench::TERMINAL);
        let terminal_focused = self.focus.is_focused(window);
        if terminal_focused {
            self.search_keys = false;
        }
        let search_focused = self.find_field_focused(window, cx);
        // The find input is part of this terminal's interaction, not a loss of
        // attention to the terminal itself. Keep core focus/cursor state, while
        // only installing the terminal's IME handler when its own focus handle
        // owns keyboard input.
        let focused = terminal_focused || search_focused;
        if focused != self.was_focused {
            self.was_focused = focused;
            let g = self.grid.borrow();
            if let Some(ch) = g.channel {
                g.core.focus(ch, focused);
            }
        }
        let cell = cell_size(window);
        let hover = self.grid.borrow().hover;
        let found = hover.filter(|_| link_mods(&window.modifiers())).and_then(|pos| self.link_at(pos));
        let (link, spans) = found.unzip();
        self.link = link;
        // With the link key held, where the link goes is shown at once.
        if link_mods(&window.modifiers()) {
            self.link_hint = self.link.as_ref().map(|l| hint_text(l, cfg!(target_os = "macos")));
        }
        self.grid.borrow_mut().link_spans = spans.unwrap_or_default();
        self.refresh_hints(cx);
        let mut labels = Vec::new();
        // A link's real address, while its label is still a candidate after the first letter.
        let mut addresses = Vec::new();
        let mut typed = 0;
        if let Some(hinting) = self.hinting.as_ref().filter(|h| h.confirm) {
            addresses.push("Enter opens, Esc closes".to_owned());
            addresses.extend(hinting.hints.iter().map(|h| h.text.clone()));
        } else if let Some(hinting) = &self.hinting {
            typed = usize::from(hinting.first.is_some());
            for hint in hinting.hints.iter().filter(|h| hinting.first.is_none_or(|c| h.label.starts_with(c))) {
                labels.extend(hint.places.iter().filter_map(|place| place.first()).map(|&(row, col, _)| (row, col, hint.label.clone())));
                if hinting.first.is_some() && hint.shown.is_some() {
                    addresses.push(format!("{}  {}", hint.label, hint.text));
                }
            }
        }
        self.grid.borrow_mut().labels = (typed, labels);
        let hinted = self.hinting.as_ref().map(|h| h.size);
        let fit_view = cx.entity().downgrade();
        let grid = self.grid.clone();
        let grid_paint = self.grid.clone();
        let selection_view = cx.entity().downgrade();
        let (input_focus, input_view) = (self.focus.clone(), cx.entity());
        let ended = self.ended.clone().or_else(|| self.lost.then(|| "reconnecting to core…".to_owned()));
        let search_input = self.search_open.then(|| self.search_input.clone()).flatten();
        let search_progress = self.grid.borrow().vt.search_progress();
        let search_label = if self.search_query.is_empty() {
            String::new()
        } else if !search_progress.complete {
            if search_progress.total == 0 { "Searching…".to_owned() } else { format!("{}+", search_progress.total) }
        } else if search_progress.total == 0 {
            "No matches".to_owned()
        } else if let Some(selected) = search_progress.selected {
            format!("{} / {}", selected + 1, search_progress.total)
        } else {
            format!("{} matches", search_progress.total)
        };
        let address = self.address.clone();

        div()
            .id(SharedString::from(format!("term-{}", self.address)))
            .track_focus(&self.focus)
            .key_context("Terminal")
            .size_full()
            .relative()
            // Below 1, the layout's background shows through (cells a program colors stay solid).
            .bg(hsla(vt::theme().bg).opacity(crate::settings::get().terminal_opacity))
            .on_action(cx.listener(|this, a: &gpui_shell::action::ShellAction, window, cx| {
                if this.hints_take_command(a.id(), window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if this.find_field_focused(window, cx) {
                    let action: Option<Box<dyn gpui::Action>> = match a.id() {
                        "terminal.copy" => Some(Box::new(gpui_base::input::Copy)),
                        "terminal.paste" => Some(Box::new(gpui_base::input::Paste)),
                        _ => None,
                    };
                    if let Some(action) = action {
                        window.dispatch_action(action, cx);
                        cx.stop_propagation();
                        return;
                    }
                }
                // `send:<text>` bindings from keys.json type into this terminal.
                match a.id().strip_prefix("send:") {
                    Some(_) if this.find_field_focused(window, cx) => cx.stop_propagation(),
                    Some(text) => this.send_by_hand(text.as_bytes(), text),
                    None => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, a: &crate::keys::CommandBinding, window, cx| {
                if a.command().is_ok_and(|(name, _)| this.hints_take_command(&name, window, cx)) {
                    cx.stop_propagation();
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            // A click that closes hints does nothing else.
            .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                this.armed = false;
                if this.close_hints(cx) {
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.dropped(paths.paths().to_vec(), cx)))
            .on_scroll_wheel(cx.listener(Self::scroll))
            .when(self.link.is_some(), |d| d.cursor_pointer())
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.grid.borrow_mut().hover = None;
                    this.hide_hint(cx);
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                this.focus.focus(window, cx);
                let g = this.grid.borrow();
                if let Some(ch) = g.channel {
                    g.core.resize(ch, g.vt.cols, g.vt.rows);
                }
                drop(g);
                // A click that only brings the window forward is not the program's. Not on Linux:
                // Wayland also flags the first click after keyboard focus came back.
                if ev.first_mouse && !cfg!(target_os = "linux") {
                    return;
                }
                if link_mods(&ev.modifiers)
                    && let Some((target, _)) = this.link_at(ev.position)
                {
                    this.follow(target, this.link_line.get(), cx);
                    return;
                }
                let mut g = this.grid.borrow_mut();
                if let Some((chip, row)) = g.chip
                    && chip.contains(&ev.position)
                {
                    let command = g.vt.logical_line(row).and_then(|(t, _)| command_on_line(&t));
                    drop(g);
                    if let Some(command) = command {
                        this.put_on_clipboard(command, cx);
                    }
                    cx.stop_propagation();
                    return;
                }
                if let (Some(track), Some(thumb)) = (g.track, g.thumb)
                    && track.contains(&ev.position)
                {
                    let grab = scrollbar_grab_at(f32::from(thumb.origin.y), f32::from(thumb.size.height), f32::from(ev.position.y));
                    if thumb.contains(&ev.position) {
                        this.scrollbar_grab = Some(grab);
                    } else {
                        let page = scrollbar_page(f32::from(thumb.origin.y), f32::from(ev.position.y)) * g.vt.rows as isize;
                        g.vt.scroll_viewport(page);
                    }
                    drop(g);
                    if this.scrollbar_grab.is_none() {
                        this.scroll_anim.borrow_mut().cancel();
                        this.touch_scrollbar(cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                drop(g);
                if this.mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(ev.button), ev.position, ev.modifiers) {
                    // The program took the click: HyperOx's old selection ends, so a copy can't repeat it.
                    this.clear_selection(cx);
                } else {
                    this.start_selection(ev.position, cx);
                }
            }))
            // Right-click is HyperOx's menu, even when the program tracks the mouse
            // (agent TUIs do, and then a pane had no menu at all), unless the pane
            // sends right-clicks to its program.
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if this.right_click_to_program && this.takes_mouse(ev.modifiers) {
                    this.mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(ev.button), ev.position, ev.modifiers);
                } else {
                    cx.emit(TerminalEvent::ContextMenu(ev.position));
                }
            }))
            .on_mouse_down(MouseButton::Middle, cx.listener(|this, ev: &MouseDownEvent, _, _cx| {
                if !this.mouse(GHOSTTY_MOUSE_ACTION_PRESS, Some(ev.button), ev.position, ev.modifiers) {
                    // macOS has no PRIMARY selection, so an unclaimed middle-click does nothing.
                    #[cfg(target_os = "linux")]
                    if let Some(text) = _cx.read_from_primary().and_then(|item| item.text()).filter(|text| !text.is_empty()) {
                        let bytes = this.grid.borrow().vt.paste_bytes(&text);
                        this.send_by_hand(&bytes, &text);
                    }
                    #[cfg(target_os = "windows")]
                    this.paste(_cx);
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                let changed = {
                    let mut g = this.grid.borrow_mut();
                    let was = g.track.zip(g.hover).is_some_and(|(t, h)| t.contains(&h));
                    // The command chip follows the hovered row.
                    let row_of = |g: &Grid, p: Point<Pixels>| (f32::from(p.y - g.origin.y) / f32::from(g.cell.height)).floor() as i32;
                    let moved = g.hover.is_none_or(|h| row_of(&g, h) != row_of(&g, ev.position));
                    g.hover = Some(ev.position);
                    moved || was != g.track.is_some_and(|t| t.contains(&ev.position))
                };
                if changed {
                    cx.notify();
                }
                if link_mods(&ev.modifiers) || this.link.is_some() {
                    cx.notify();
                }
                if link_mods(&ev.modifiers) || this.selecting || ev.pressed_button.is_some() {
                    this.hide_hint(cx);
                } else {
                    this.arm_hint(ev.position, cx);
                }
                if !this.selecting && ev.pressed_button.is_none() {
                    this.mouse(GHOSTTY_MOUSE_ACTION_MOTION, None, ev.position, ev.modifiers);
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let (cols, rows) = grid_size(bounds.size, cell);
                        grid.borrow_mut().fit(cols, rows, cell, window.scale_factor());
                        let now = {
                            let g = grid.borrow();
                            (g.vt.cols, g.vt.rows, cell)
                        };
                        // A resize or zoom closes hints before they are drawn out of place.
                        if hinted.is_some_and(|size| size != now) {
                            let _ = fit_view.update(cx, |this, cx| this.close_hints(cx));
                        }
                    },
                    move |bounds, _, window, cx| {
                        paint_grid(bounds, &grid_paint, focused, window, cx);
                        let view = selection_view.clone();
                        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = view.update(cx, |this, cx| {
                                    if this.scrollbar_grab.is_some() {
                                        if ev.pressed_button != Some(MouseButton::Left) {
                                            this.scrollbar_grab = None;
                                            return;
                                        }
                                        let mut g = this.grid.borrow_mut();
                                        let sb = g.vt.scrollbar();
                                        let (track, min) = (f32::from(g.cell.height) * f32::from(g.vt.rows), f32::from(g.cell.height));
                                        let top = f32::from(ev.position.y - g.origin.y) - this.scrollbar_grab.unwrap_or(0.0);
                                        g.vt.scroll_to_row(scrollbar_row_at(sb.total, sb.len, track, min, top));
                                        drop(g);
                                        cx.notify();
                                        return;
                                    }
                                    if !this.selecting && ev.pressed_button.is_some() && !this.grid.borrow().buttons_down.is_empty() {
                                        this.mouse(GHOSTTY_MOUSE_ACTION_MOTION, ev.pressed_button, ev.position, ev.modifiers);
                                    }
                                    if this.selecting {
                                        this.selection_pointer = ev.position;
                                        if ev.pressed_button == Some(MouseButton::Left) {
                                            this.select(Select::Drag, ev.position, cx);
                                        } else {
                                            this.selection_scroll = None;
                                            this.finish_selection(Some(ev.position), cx);
                                        }
                                    }
                                });
                            }
                        });
                        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = selection_view.update(cx, |this, cx| {
                                    if this.scrollbar_grab.is_some() {
                                        if ev.button == MouseButton::Left {
                                            this.scrollbar_grab = None;
                                            cx.stop_propagation();
                                        }
                                        return;
                                    }
                                    if (!this.selecting || ev.button != MouseButton::Left) && this.grid.borrow().buttons_down.contains(&ev.button) {
                                        this.mouse(GHOSTTY_MOUSE_ACTION_RELEASE, Some(ev.button), ev.position, ev.modifiers);
                                    }
                                    if this.selecting && ev.button == MouseButton::Left {
                                        this.selection_scroll = None;
                                        this.finish_selection(Some(ev.position), cx);
                                        cx.stop_propagation();
                                    }
                                });
                            }
                        });
                        // While focused, the OS input methods (Pinyin, Japanese,
                        // dead keys) type into this terminal.
                        if terminal_focused {
                            window.handle_input(&input_focus, ElementInputHandler::new(bounds, input_view), cx);
                        }
                    },
                )
                .size_full(),
            )
            .when_some(search_input, |d, input| {
                d.child(
                    div()
                        .flex()
                        .id(SharedString::from(format!("find-bar-{address}")))
                        .debug_selector(|| "find-bar".to_owned())
                        .absolute()
                        .top_2()
                        .right_2()
                        .w_full()
                        .max_w(px(460.0))
                        .h(px(38.0))
                        .gap_1()
                        .items_center()
                        .px_1()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::settings::color("border"))
                        .bg(crate::settings::color("popover"))
                        .shadow_md()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().flex_1().min_w(px(48.0)).h_full().child(Input::new(&input)))
                        .child(div().w(px(58.0)).text_xs().text_color(crate::settings::color("muted")).child(search_label))
                        .child(
                            div()
                                .id(SharedString::from(format!("find-next-{address}")))
                                .debug_selector(|| "find-up".to_owned())
                                .w(px(26.0))
                                .h(px(26.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .hover(|d| d.bg(crate::settings::color("hover")))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.queue_search_navigation(false, cx);
                                    this.focus_search_input(window, cx);
                                }))
                                .child("↑"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("find-prev-{address}")))
                                .debug_selector(|| "find-down".to_owned())
                                .w(px(26.0))
                                .h(px(26.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .hover(|d| d.bg(crate::settings::color("hover")))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.queue_search_navigation(true, cx);
                                    this.focus_search_input(window, cx);
                                }))
                                .child("↓"),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("find-close-{address}")))
                                .w(px(26.0))
                                .h(px(26.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_sm()
                                .hover(|d| d.bg(crate::settings::color("hover")))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx)))
                                .child("×"),
                        ),
                )
            })
            .when_some(self.link_hint.clone(), |d, hint| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .left_2()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::settings::color("border"))
                        .bg(crate::settings::color("popover"))
                        .text_color(crate::settings::color("muted"))
                        .text_xs()
                        .child(hint),
                )
            })
            .when(self.copied_at.is_some_and(|t| copied_chip_live(t.elapsed())), |d| {
                d.child(
                    div()
                        .absolute()
                        .top_2()
                        .right_4()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::settings::color("border"))
                        .bg(crate::settings::color("popover"))
                        .text_color(crate::settings::color("foreground"))
                        .text_xs()
                        .max_w(relative(0.9))
                        .truncate()
                        .child(self.chip_says.clone().unwrap_or_else(|| "Copied ✓".to_owned())),
                )
            })
            .when(!addresses.is_empty(), |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .left_2()
                        .right_2()
                        .max_h(relative(0.5))
                        .overflow_hidden()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(crate::settings::color("border"))
                        .bg(crate::settings::color("popover"))
                        .text_color(crate::settings::color("foreground"))
                        .text_xs()
                        .children(addresses),
                )
            })
            .when_some(self.asleep.clone(), |d, a| d.child(asleep_card(a, cx)))
            .when_some(ended.filter(|_| self.asleep.is_none()), |d, why| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .right_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(crate::settings::color("raised"))
                        .text_color(chip_ink())
                        .text_xs()
                        .child(format!("[{why}]")),
                )
            })
            .when_some(self.sending.last(), |d, (_, label)| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .left_3()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(crate::settings::color("raised"))
                        .text_color(chip_ink())
                        .text_xs()
                        .child(*label),
                )
            })
    }
}

impl Focusable for TerminalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkTarget, ScrollTarget, hint_text, pages_to_lines, scroll_target, shown_address};
    use serde_json::{Value, json};

    #[test]
    fn link_hint_names_the_key_and_the_file() {
        let url = LinkTarget::External(crate::links::Target::Url("https://example.com".into()));
        assert_eq!(hint_text(&url, false), "Ctrl+click to open https://example.com");
        assert_eq!(hint_text(&url, true), "⌘+click to open https://example.com");
        let file = LinkTarget::External(crate::links::Target::File(std::path::PathBuf::from("src").join("main.rs")));
        assert_eq!(hint_text(&file, false), "Ctrl+click to open main.rs");
        assert_eq!(hint_text(&file, true), "⌘+click to open main.rs");
        let root = LinkTarget::External(crate::links::Target::File(std::path::PathBuf::from("/")));
        assert_eq!(hint_text(&root, false), "Ctrl+click to open");
        assert_eq!(hint_text(&LinkTarget::Terminal("t1".into()), false), "Ctrl+click to peek");
        assert_eq!(hint_text(&LinkTarget::Terminal("t1".into()), true), "⌘+click to peek");
    }

    #[test]
    fn a_link_hint_shows_the_address_without_what_cannot_be_seen_and_a_long_one_cut() {
        assert_eq!(shown_address(""), "");
        assert_eq!(shown_address("mailto:me@example.com?subject=a%20b"), "mailto:me@example.com?subject=a%20b");
        assert_eq!(shown_address("https://b\u{fc}cher.example/\u{65e5}\u{1f600}"), "https://b\u{fc}cher.example/\u{65e5}\u{1f600}");
        for c in [
            '\0', '\t', '\n', '\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{200b}', '\u{200d}', '\u{200f}', '\u{2028}', '\u{2029}', '\u{202a}', '\u{202e}', '\u{2060}',
            '\u{2064}', '\u{2065}', '\u{2066}', '\u{2069}', '\u{206a}', '\u{206f}', '\u{feff}', '\u{ad}', '\u{34f}', '\u{61c}', '\u{180e}', '\u{e0000}', '\u{e0001}', '\u{e007f}',
        ] {
            assert_eq!(shown_address(&format!("{c}https://a{c}{c}.com/x{c}")), "https://a.com/x", "U+{:04X}", c as u32);
            assert_eq!(shown_address(&c.to_string()), "", "U+{:04X}", c as u32);
        }
        // Characters are counted, not bytes: 80 are shown whole, of 81 the first 50 and the last 29.
        for wide in ['a', '\u{e9}', '\u{65e5}', '\u{1f600}'] {
            let long = |n: usize| format!("https://{}{}", "0123456789".repeat(4), wide.to_string().repeat(n - 48));
            for whole in [79, 80] {
                assert_eq!(shown_address(&long(whole)), long(whole), "{wide} {whole}");
            }
            for cut in [81, 5000] {
                let end = "z".repeat(28);
                let url = format!("{}/{end}", long(cut - 29));
                assert_eq!(url.chars().count(), cut);
                let shown = shown_address(&url);
                assert_eq!(shown, format!("https://{}{wide}{wide}\u{2026}/{end}", "0123456789".repeat(4)), "{cut}");
                assert_eq!(shown.chars().count(), 80);
            }
            // What is not shown is not counted.
            assert_eq!(shown_address(&format!("{}\u{200b}\n", long(80))), long(80), "{wide}");
        }
        let url = LinkTarget::External(crate::links::Target::Url(format!("https://example.com/{}", "x".repeat(100))));
        assert_eq!(hint_text(&url, false), format!("Ctrl+click to open https://example.com/{}\u{2026}{}", "x".repeat(30), "x".repeat(29)));
    }

    /// "see plan.md gone.md ./plan.md" on the first row: `plan.md` exists in the pane's folder, `gone.md` not.
    #[gpui::test]
    fn a_bare_file_link_and_its_hint_need_an_existing_local_file(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let dir = std::env::temp_dir().join(format!("h0x-hint-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plan.md"), "").unwrap();
        let pane = |address: &str, cx: &mut TestAppContext| {
            let view = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), address.into(), (40, 4), cx));
            view.update(cx, |view, _| {
                view.cwd = Some(dir.clone());
                view.grid.borrow_mut().vt.write(b"see plan.md gone.md ./plan.md");
            });
            view
        };
        // The cell's middle; cells are 9 by 18 until the first paint.
        let at = |col: f32| point(px(col * 9.0 + 4.0), px(9.0));
        let local = pane("t1", cx);
        let remote = pane("remote/t1", cx);
        local.read_with(cx, |view, _| {
            assert_eq!(view.link_at(at(5.0)).map(|(t, _)| t), Some(LinkTarget::External(crate::links::Target::File(dir.join("plan.md")))));
            assert!(view.link_at(at(14.0)).is_none(), "a name that is not there");
            assert!(view.link_at(at(1.0)).is_none(), "a word without an extension");
            assert!(view.link_at(at(35.0)).is_none(), "an empty cell");
            assert!(matches!(view.link_at(at(22.0)), Some((LinkTarget::External(crate::links::Target::File(_)), _))), "a path with a slash");
        });
        remote.read_with(cx, |view, _| {
            assert!(view.link_at(at(5.0)).is_none(), "a remote pane's bare name is not a file here");
            assert!(view.link_at(at(22.0)).is_none(), "nor is its path with a slash");
        });

        let hint = |view: &Entity<super::TerminalView>, cx: &mut TestAppContext| view.read_with(cx, |view, _| view.link_hint.clone());
        let wait = |ms: u64, cx: &mut TestAppContext| {
            cx.executor().advance_clock(std::time::Duration::from_millis(ms));
            cx.run_until_parked();
        };
        let want = hint_text(&LinkTarget::External(crate::links::Target::File(dir.join("plan.md"))), cfg!(target_os = "macos"));
        local.update(cx, |view, cx| view.arm_hint(at(5.0), cx));
        wait(399, cx);
        assert_eq!(hint(&local, cx), None, "not before 400 ms");
        wait(1, cx);
        assert_eq!(hint(&local, cx), Some(want.clone()));
        local.update(cx, |view, cx| view.hide_hint(cx));
        assert_eq!(hint(&local, cx), None, "a key, a scroll or leaving hides it");

        // Moving within the cell keeps the wait; moving to another cell starts over.
        local.update(cx, |view, cx| view.arm_hint(at(5.0), cx));
        wait(300, cx);
        local.update(cx, |view, cx| view.arm_hint(point(px(5.0 * 9.0 + 8.0), px(17.0)), cx));
        wait(100, cx);
        assert_eq!(hint(&local, cx), Some(want), "the same cell");
        local.update(cx, |view, cx| view.arm_hint(at(6.0), cx));
        assert_eq!(hint(&local, cx), None, "another cell hides it at once");
        wait(300, cx);
        local.update(cx, |view, cx| view.arm_hint(at(1.0), cx));
        wait(500, cx);
        assert_eq!(hint(&local, cx), None, "the earlier wait was dropped, and no link is under the pointer now");
        local.update(cx, |view, cx| view.arm_hint(at(14.0), cx));
        wait(500, cx);
        assert_eq!(hint(&local, cx), None, "never for a cell Ctrl+click would not act on");
        for col in [5.0, 22.0] {
            remote.update(cx, |view, cx| view.arm_hint(at(col), cx));
            wait(500, cx);
            assert_eq!(hint(&remote, cx), None, "no hint over a remote pane's file names");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The folder as a path that counts as a network one yet stays on this disk: nothing here can reach a network.
    fn as_network(dir: &std::path::Path) -> std::path::PathBuf {
        let path = if cfg!(windows) { dir.canonicalize().unwrap() } else { format!("/{}", dir.display()).into() };
        assert!(crate::links::network(&path) && path.is_dir(), "{path:?}");
        path
    }

    #[gpui::test]
    fn a_file_name_links_only_in_a_folder_of_this_computer_and_other_links_everywhere(cx: &mut gpui::TestAppContext) {
        use crate::links::Target;
        use gpui::*;
        let top = std::env::temp_dir().join(format!("h0x-link-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&top);
        // `full/app` has the files, `none/app` none of them.
        let (full, none) = (top.join("full"), top.join("none"));
        for root in [&full, &none] {
            std::fs::create_dir_all(root.join("app")).unwrap();
            std::fs::write(root.join(".git"), "gitdir: elsewhere\n").unwrap();
        }
        std::fs::create_dir_all(full.join("app/src")).unwrap();
        std::fs::create_dir_all(full.join("app/b space")).unwrap();
        for file in ["app/Makefile", "app/src/a.rs", "app/b space/c d.md", "root.rs", "Dockerfile"] {
            std::fs::write(full.join(file), "x\n").unwrap();
        }
        crate::mods::publish_terminals(json!([{"address": "t2"}, {"address": "box/t2"}]));
        let mut look = |address: &str, cwd: &std::path::Path, text: &str, col: f32| {
            let view = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), address.into(), (60, 4), cx));
            view.update(cx, |view, _| {
                view.cwd = Some(cwd.to_owned());
                view.grid.borrow_mut().vt.write(text.as_bytes());
                view.link_at(point(px(col * 9.0 + 4.0), px(9.0))).map(|(target, _)| (target, view.link_line.get()))
            })
        };
        let osc = |uri: &str| format!("\x1b]8;;{uri}\x1b\\link\x1b]8;;\x1b\\");
        let (here, there) = (full.join("app"), none.join("app"));
        let (net_here, net_there) = (as_network(&here), as_network(&there));

        for (text, col, file, line) in [
            ("Makefile:12".to_owned(), 3.0, "app/Makefile", 12),
            ("src/a.rs:12:5".to_owned(), 6.0, "app/src/a.rs", 12),
            ("see root.rs:7".to_owned(), 6.0, "root.rs", 7),
            ("open \"b space/c d.md:3\" now".to_owned(), 9.0, "app/b space/c d.md", 3),
            (osc("Makefile:12"), 1.0, "app/Makefile", 12),
            (osc("Dockerfile:4"), 1.0, "Dockerfile", 4),
            (osc("src/a.rs:12:5"), 1.0, "app/src/a.rs", 12),
        ] {
            let want = LinkTarget::External(Target::File(full.join(file)));
            assert_eq!(look("t1", &here, &text, col), Some((want, Some(line))), "{text:?}");
            // Elsewhere the answer is the same whether or not the file is on this disk.
            for (address, with, without) in [("box/t1", &here, &there), ("t1", &net_here, &net_there), ("box/t1", &net_here, &net_there)] {
                let got = look(address, with, &text, col);
                assert!(!matches!(got, Some((LinkTarget::External(Target::File(_)), _))), "{address} {with:?} {text:?}: {got:?}");
                assert_eq!(got, look(address, without, &text, col), "{address} {with:?} {text:?}");
            }
        }

        let url = |url: &str| Some(LinkTarget::External(Target::Url(url.into())));
        let terminal = |address: &str| Some(LinkTarget::Terminal(address.into()));
        for (address, cwd) in [("t1", &here), ("t1", &net_here), ("box/t1", &here)] {
            let own = if address == "t1" { "t2" } else { "box/t2" };
            for (text, col, want) in [
                ("see https://example.com/a:12 now".to_owned(), 8.0, url("https://example.com/a:12")),
                (osc("https://example.com/b?q=1"), 1.0, url("https://example.com/b?q=1")),
                (osc("localhost:8080"), 1.0, url("localhost:8080")),
                ("localhost:8080".to_owned(), 3.0, None),
                ("ask t2 now".to_owned(), 4.0, terminal(own)),
                ("ask box/t2 now".to_owned(), 5.0, terminal("box/t2")),
            ] {
                assert_eq!(look(address, cwd, &text, col).map(|(target, _)| target), want, "{address} {cwd:?} {text:?}");
            }
        }
        std::fs::remove_dir_all(&top).unwrap();
    }

    #[test]
    fn output_turns_preserve_bytes_budget_and_close_order() {
        use crate::core_link::Stream;
        use std::time::Duration;

        let (tx, rx) = async_channel::unbounded();
        let payload: Vec<u8> = (0..50_000).map(|n| n as u8).collect();
        for chunk in payload.chunks(997) {
            tx.try_send(Stream::Data(chunk.to_vec())).unwrap();
        }
        tx.try_send(Stream::Closed(json!({"reason": "exited"}))).unwrap();
        drop(tx);
        let first = rx.try_recv().unwrap();
        let mut turn = super::output_turn(first, &rx, Duration::ZERO);
        let Some(Stream::Data(first)) = turn.next() else { panic!("missing first frame") };
        assert!(turn.next().is_none(), "an expired turn must leave queued data for later");
        let mut received = first;
        let mut ended = false;
        while let Ok(first) = rx.try_recv() {
            for item in super::output_turn(first, &rx, Duration::from_secs(1)) {
                match item {
                    Stream::Data(bytes) => {
                        assert!(!ended, "data overtook the close event");
                        received.extend_from_slice(&bytes);
                    }
                    Stream::Closed(why) => {
                        assert_eq!(why["reason"], "exited");
                        assert_eq!(received, payload);
                        ended = true;
                    }
                    Stream::Lost => panic!("unexpected lost connection"),
                }
            }
        }
        assert!(ended);
        assert!(rx.is_closed() && rx.is_empty());
    }

    fn kinds(items: impl IntoIterator<Item = crate::core_link::Stream>) -> Vec<String> {
        use crate::core_link::Stream;
        items.into_iter().map(|item| match item {
            Stream::Data(bytes) => format!("data:{}", String::from_utf8_lossy(&bytes)),
            Stream::Closed(why) => format!("closed:{}", why["reason"].as_str().unwrap_or_default()),
            Stream::Lost => "lost".into(),
        }).collect()
    }

    /// An empty stream (the first thing is the end) is one item and the turn is over, even
    /// with more queued behind it; a turn never waits for frames that haven't come.
    #[test]
    fn output_turns_end_at_once_on_an_empty_or_ended_stream() {
        use crate::core_link::Stream;
        use std::time::Duration;
        let budget = Duration::from_secs(60);
        for end in [Stream::Closed(json!({"reason": "exited"})), Stream::Lost] {
            let (tx, rx) = async_channel::unbounded();
            tx.try_send(Stream::Data(b"after".to_vec())).unwrap();
            let want = kinds([match &end { Stream::Lost => Stream::Lost, _ => Stream::Closed(json!({"reason": "exited"})) }]);
            assert_eq!(kinds(super::output_turn(end, &rx, budget)), want);
            assert_eq!(rx.len(), 1, "nothing after the end is taken");
        }
        // Nothing queued and the sender still there: the first frame, then the turn returns.
        let (tx, rx) = async_channel::unbounded::<Stream>();
        let started = std::time::Instant::now();
        assert_eq!(kinds(super::output_turn(Stream::Data(b"only".to_vec()), &rx, budget)), ["data:only"]);
        assert!(started.elapsed() < Duration::from_secs(5), "the turn waited for more output");
        // An empty frame is still a frame, and the sender gone is not an end.
        tx.try_send(Stream::Data(vec![])).unwrap();
        drop(tx);
        assert_eq!(kinds(super::output_turn(Stream::Data(vec![]), &rx, budget)), ["data:", "data:"]);
        assert!(rx.is_empty());
    }

    /// Past the deadline a turn hands back after the frame it holds; the rest waits in the
    /// queue for the next turns, in order, with nothing lost or repeated.
    #[test]
    fn output_turns_yield_at_the_budget_and_lose_nothing() {
        use crate::core_link::Stream;
        use std::time::Duration;
        let (tx, rx) = async_channel::unbounded();
        for n in 0..10 {
            tx.try_send(Stream::Data(format!("{n},").into_bytes())).unwrap();
        }
        tx.try_send(Stream::Closed(json!({"reason": "exited"}))).unwrap();
        let first = rx.try_recv().unwrap();
        let mut turn = super::output_turn(first, &rx, Duration::from_millis(1));
        assert_eq!(kinds(turn.next()), ["data:0,"]);
        std::thread::sleep(Duration::from_millis(20));
        assert!(turn.next().is_none(), "the budget is spent");
        drop(turn);
        assert_eq!(rx.len(), 10, "the queued frames are still there");
        // The real per-turn budget, under heavy output: every byte comes through, in order.
        let mut seen = vec!["data:0,".to_owned()];
        let mut turns = 0;
        while let Ok(first) = rx.try_recv() {
            turns += 1;
            seen.extend(kinds(super::output_turn(first, &rx, super::OUTPUT_TIME_PER_TURN)));
        }
        let mut want: Vec<String> = (0..10).map(|n| format!("data:{n},")).collect();
        want.push("closed:exited".into());
        assert_eq!(seen, want);
        assert!(turns >= 1);
        assert_eq!(super::OUTPUT_TIME_PER_TURN, Duration::from_millis(6));

        let (tx, rx) = async_channel::unbounded();
        let payload: Vec<u8> = (0..4_000_000u32).map(|n| (n % 251) as u8).collect();
        for chunk in payload.chunks(16 * 1024) {
            tx.try_send(Stream::Data(chunk.to_vec())).unwrap();
        }
        drop(tx);
        let mut received = Vec::with_capacity(payload.len());
        while let Ok(first) = rx.try_recv() {
            for item in super::output_turn(first, &rx, super::OUTPUT_TIME_PER_TURN) {
                let Stream::Data(bytes) = item else { panic!("only data was sent") };
                received.extend_from_slice(&bytes);
            }
        }
        assert_eq!(received.len(), payload.len());
        assert!(received == payload, "bytes reordered or changed across turns");
    }

    #[gpui::test]
    fn attach_errors_do_not_announce_a_terminal_exit(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let view = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "remote/t1".into(), (40, 5), cx));
        let ends = cx.new(|cx| {
            cx.subscribe(&view, |count: &mut usize, _, event: &super::TerminalEvent, _| {
                if matches!(event, super::TerminalEvent::Ended) {
                    *count += 1;
                }
            }).detach();
            0usize
        });
        cx.run_until_parked();
        for kind in ["not_found", "unavailable", "permission_denied"] {
            view.update(cx, |view, cx| {
                let error = crate::core_link::RpcError(json!({ "message": "attach failed", "data": { "kind": kind } }));
                view.attached(Err(error.into()), (40, 5), cx);
            });
            cx.run_until_parked();
            assert_eq!(ends.read_with(cx, |count, _| *count), 0, "{kind}");
        }
        view.update(cx, |view, cx| {
            let error = crate::core_link::RpcError(json!({ "message": "program finished", "data": { "kind": "finished" } }));
            view.attached(Err(error.into()), (40, 5), cx);
        });
        cx.run_until_parked();
        assert_eq!(ends.read_with(cx, |count, _| *count), 1);
    }

    #[gpui::test]
    fn attaching_a_sleeping_terminal_shows_no_end_and_waking_attaches_again(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let core = crate::core_link::offline();
        let view = cx.new(|cx| super::TerminalView::attach(core.clone(), "t1".into(), (40, 5), cx));
        let ends = cx.new(|cx| {
            cx.subscribe(&view, |count: &mut usize, _, event: &super::TerminalEvent, _| {
                *count += matches!(event, super::TerminalEvent::Ended) as usize;
            }).detach();
            0usize
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            let error = crate::core_link::RpcError(json!({ "message": "t1 is asleep", "data": { "kind": "asleep" } }));
            view.attached(Err(error.into()), (40, 5), cx);
            assert!(view.ended.is_none(), "{:?}", view.ended);
            // Its stream closed with a reason of its own.
            view.ended = Some("asleep".into());
            let card = super::Asleep { name: "docs".into(), folder: "/src".into(), comes_back: String::new(), error: None, waking: false };
            view.set_asleep(Some(card), core.clone(), cx);
            assert!(view.ended.is_none() && view.asleep.is_some());
            view.lost = true;
            view.set_asleep(None, core, cx);
            assert!(view.asleep.is_none() && !view.lost, "attached anew");
        });
        cx.run_until_parked();
        assert_eq!(ends.read_with(cx, |count, _| *count), 0);
    }

    #[gpui::test]
    fn terminal_attaches_only_after_its_first_fit(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| assert!(!terminal.lost, "must not contact the core before layout"));
        terminal.update(cx, |terminal, _| terminal.fit(114, 30, size(px(8.), px(18.)), 1.));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.lost, "the fitted pane must attempt to attach");
            assert_eq!(terminal.dimensions(), (114, 30));
        });
    }

    #[gpui::test]
    fn an_unpainted_terminal_attaches_at_its_creation_deadline(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_millis(99));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| assert!(!terminal.lost));
        cx.executor().advance_clock(std::time::Duration::from_millis(1));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.lost, "an unpainted view must not wait forever");
            assert_eq!(terminal.dimensions(), (120, 40));
        });
    }

    #[gpui::test]
    fn terminal_discards_replay_for_an_outdated_pane_size(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        let (tx, rx) = async_channel::unbounded();
        terminal.update(cx, |terminal, cx| {
            terminal.fit(114, 30, size(px(8.), px(18.)), 1.);
            let attached = crate::core_link::Attached { channel: 7, stream: rx, terminal: json!({"title": "outdated replay"}) };
            assert!(terminal.attached(Ok(attached), (120, 40), cx).is_none());
            assert!(terminal.grid.borrow().channel.is_none());
            assert_ne!(terminal.title, "outdated replay");
            assert!(tx.is_closed(), "the wrong-sized replay must not be consumed");
        });
    }

    #[gpui::test]
    fn a_zero_sized_fit_still_attaches_at_the_last_usable_size(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        cx.run_until_parked();
        terminal.update(cx, |terminal, _| terminal.fit(0, 0, size(px(8.), px(18.)), 1.));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.lost, "a laid-out pane attaches even at no size");
            assert_eq!(terminal.dimensions(), (120, 40));
        });
    }

    #[gpui::test]
    fn an_empty_size_hint_attaches_at_the_smallest_screen(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (0, 0), cx));
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.lost);
            assert_eq!(terminal.dimensions(), (2, 1));
        });
    }

    #[gpui::test]
    fn a_size_arriving_after_the_deadline_resizes_without_attaching_again(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.run_until_parked();
        terminal.update(cx, |terminal, _| {
            assert!(terminal.lost);
            terminal.lost = false;
            terminal.fit(100, 30, size(px(8.), px(18.)), 1.);
        });
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(!terminal.lost, "the late size must not start a second attach");
            assert_eq!(terminal.dimensions(), (100, 30));
        });
    }

    #[gpui::test]
    fn a_resize_after_a_matching_replay_keeps_its_channel(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        let (_tx, rx) = async_channel::unbounded();
        terminal.update(cx, |terminal, cx| {
            let attached = crate::core_link::Attached { channel: 7, stream: rx, terminal: json!({"title": "current replay"}) };
            assert!(terminal.attached(Ok(attached), (120, 40), cx).is_some());
            assert_eq!(terminal.grid.borrow().channel, Some(7));
            assert_eq!(terminal.title, "current replay");
            // Resizing while the replay streams in resizes the program, on the same channel.
            terminal.fit(100, 30, size(px(8.), px(18.)), 1.);
            assert_eq!(terminal.grid.borrow().channel, Some(7));
            assert_eq!(terminal.dimensions(), (100, 30));
        });
    }

    #[gpui::test]
    fn a_discarded_replay_attaches_again_at_the_new_pane_size(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (120, 40), cx));
        let (_tx, rx) = async_channel::unbounded();
        terminal.update(cx, |terminal, cx| {
            terminal.fit(114, 30, size(px(8.), px(18.)), 1.);
            let attached = crate::core_link::Attached { channel: 7, stream: rx, terminal: json!({}) };
            assert!(terminal.attached(Ok(attached), (120, 40), cx).is_none());
            assert!(!terminal.lost);
        });
        cx.run_until_parked();
        terminal.read_with(cx, |terminal, _| {
            assert!(terminal.lost, "the new attach at the fitted size must be tried");
            assert!(terminal.grid.borrow().channel.is_none());
            assert_eq!(terminal.dimensions(), (114, 30));
        });
    }

    #[gpui::test]
    fn terminal_release_ends_window_text_selection(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        use gpui_base::{TextSelectionLayer, TextView, TextViewState};

        struct Root {
            terminal: Entity<super::TerminalView>,
            text: Entity<TextViewState>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().flex_col().w(px(400.)).child(TextSelectionLayer)
                    .child(div().w_full().h(px(100.)).child(self.terminal.clone()))
                    // Separate mod roots install layers on both sides of the terminal.
                    .child(TextSelectionLayer)
                    .child(TextView::new(&self.text).scrollable(false).selectable(true))
                    .child(TextSelectionLayer)
            }
        }
        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root {
            terminal: cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx)),
            text: cx.new(|cx| TextViewState::markdown("Move the pointer over this selectable text.", cx)),
        });
        cx.run_until_parked();
        let terminal = point(px(50.), px(50.));
        let (start, end) = root.read_with(cx, |root, cx| {
            let bounds = root.text.read(cx).bounds();
            assert!(bounds.size.height > px(0.));
            (point(bounds.left() + px(2.), bounds.top() + px(10.)),
             point(bounds.left() + px(150.), bounds.top() + px(10.)))
        });
        for _ in 0..2 {
            cx.simulate_mouse_down(terminal, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(terminal, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(start, None, Modifiers::default());
            cx.simulate_mouse_move(end, None, Modifiers::default());
            assert!(root.read_with(cx, |root, cx| root.text.read(cx).selected_text()).is_empty());

            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            assert!(!root.read_with(cx, |root, cx| root.text.read(cx).selected_text()).is_empty());
        }
    }

    #[gpui::test]
    fn each_terminal_keeps_its_find_bar_inside_its_own_pane(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root {
            first: Entity<super::TerminalView>,
            second: Entity<super::TerminalView>,
        }
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().flex().size_full()
                    .child(div().w(px(320.0)).h(px(150.0)).child(self.first.clone()))
                    .child(div().w(px(320.0)).h(px(150.0)).child(self.second.clone()))
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root {
            first: cx.new(|cx| {
                let terminal = super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (32, 6), cx);
                terminal.grid.borrow_mut().vt.write(b"alpha result");
                terminal
            }),
            second: cx.new(|cx| {
                let terminal = super::TerminalView::attach(crate::core_link::offline(), "t2".into(), (32, 6), cx);
                terminal.grid.borrow_mut().vt.write(b"beta result");
                terminal
            }),
        });
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.first.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("a l p h a");
        cx.run_until_parked();
        assert!(cx.debug_bounds("find-bar").is_some());
        root.read_with(cx, |root, cx| {
            assert!(root.first.read(cx).search_open);
            assert!(!root.second.read(cx).search_open);
            assert_eq!(root.first.read(cx).search_query, "alpha");
        });

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.second.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("b e t a");
        cx.run_until_parked();
        assert!(cx.debug_bounds("find-bar").is_some());
        root.read_with(cx, |root, cx| {
            assert!(root.first.read(cx).search_open);
            assert!(root.second.read(cx).search_open);
            assert_eq!(root.first.read(cx).search_query, "alpha");
            assert_eq!(root.second.read(cx).search_query, "beta");
        });
    }

    #[gpui::test]
    fn find_input_does_not_type_into_terminal_and_escape_closes_it(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| {
            let terminal = super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx);
            terminal.grid.borrow_mut().vt.write(b"needle appears here");
            terminal
        })));
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("n e e d l e enter");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert_eq!(terminal.search_query, "needle");
            let frame = terminal.grid.borrow_mut().vt.frame();
            let text: String = frame.rows[0].iter().map(|cell| cell.text.as_str()).collect();
            assert!(text.starts_with("needle appears here"), "search input leaked into the shell: {text:?}");
        });

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| assert!(!root.0.read(cx).search_open));
    }

    #[gpui::test]
    fn reconnect_keeps_find_searching_the_new_terminal(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        cx.update(gpui_base::init);
        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx));
        let (_, cx) = cx.add_window_view(|_, _| gpui::Empty);
        cx.update(|window, app| terminal.update(app, |terminal, cx| {
            terminal.open_search(window, cx);
            terminal.search_query = "needle".into();
            terminal.reattach(crate::core_link::offline(), cx);
            let mut grid = terminal.grid.borrow_mut();
            grid.vt.write(b"replayed needle\r\n");
            for _ in 0..1000 {
                grid.vt.progress_search();
                if grid.vt.search_progress().complete { break; }
            }
            assert!(grid.vt.search_progress().complete);
            assert_eq!(grid.vt.search_progress().total, 1);
            assert_eq!(grid.vt.frame().search_spans.len(), 1);
            grid.vt.set_search_needle("replayed");
            for _ in 0..1000 {
                grid.vt.progress_search();
                if grid.vt.search_progress().complete { break; }
            }
            assert_eq!(grid.vt.search_progress().total, 1, "query edits must keep working after reconnect");
        }));
    }

    #[gpui::test]
    fn shipped_clipboard_aliases_edit_find_without_terminal_input(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().key_context("HyperOx").size_full()
                    .on_action(cx.listener(|this, action: &gpui_shell::action::ShellAction, _, cx| {
                        match action.id() {
                            "terminal.paste" => this.0.update(cx, |terminal, cx| terminal.paste(cx)),
                            "terminal.copy" => { this.0.update(cx, |terminal, cx| terminal.copy(cx)); }
                            _ => cx.propagate(),
                        }
                    }))
                    .child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let bindings = crate::keys::parse(crate::keys::DEFAULTS).expect("shipped keys parse");
        cx.update(|app| crate::keys::install(bindings, app));
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root(cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx)))
        });
        cx.run_until_parked();
        let aliases: &[(&str, &str)] = if cfg!(target_os = "macos") {
            &[("cmd-v", "cmd-c")]
        } else {
            &[("ctrl-shift-v", "ctrl-shift-c"), ("shift-insert", "ctrl-insert")]
        };
        for &(paste, copy) in aliases {
            cx.update(|window, app| {
                root.update(app, |root, app| {
                    root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
                });
                app.write_to_clipboard(ClipboardItem::new_string("needle".into()));
            });
            cx.run_until_parked();
            cx.simulate_keystrokes(paste);
            cx.run_until_parked();
            root.read_with(cx, |root, cx| {
                let terminal = root.0.read(cx);
                assert_eq!(terminal.search_query, "needle", "{paste}");
                assert!(terminal.typed_at.get().is_none(), "{paste} sent terminal input");
            });
            cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
            cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("unchanged".into())));
            cx.simulate_keystrokes(copy);
            cx.run_until_parked();
            cx.update(|_, app| assert_eq!(app.read_from_clipboard().unwrap().text().as_deref(), Some("needle"), "{copy}"));
            root.read_with(cx, |root, cx| assert!(root.0.read(cx).typed_at.get().is_none(), "{copy} sent terminal input"));
        }
    }

    #[gpui::test]
    fn reopening_the_find_bar_selects_the_kept_query(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| {
            let terminal = super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx);
            terminal.grid.borrow_mut().vt.write(b"needle appears here");
            terminal
        })));
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("n e e d l e");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| assert_eq!(root.0.read(cx).search_query, "needle"));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| assert!(!root.0.read(cx).search_open));

        // The kept query comes back selected, so typing replaces it instead
        // of appending to the stale needle.
        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(terminal.search_open);
            assert_eq!(terminal.search_query, "needle");
            let input = terminal.search_input.as_ref().unwrap().read(cx);
            assert_eq!(input.selected_range(), 0.."needle".len());
        });
        cx.simulate_keystrokes("x y z");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| assert_eq!(root.0.read(cx).search_query, "xyz"));
    }

    #[gpui::test]
    fn find_bar_chevrons_step_older_up_and_newer_down(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| {
            let terminal = super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx);
            terminal.grid.borrow_mut().vt.write(b"old alpha\r\nbetween\r\nnew alpha");
            terminal
        })));
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("a l p h a");
        cx.run_until_parked();

        let click = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is laid out")).center();
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
        };
        let selected_row = |cx: &mut gpui::VisualTestContext| {
            root.read_with(cx, |root, cx| {
                root.0.read(cx).grid.borrow_mut().vt.frame()
                    .search_spans.iter()
                    .filter(|span| span.selected)
                    .map(|span| span.row)
                    .collect::<Vec<_>>()
            })
        };

        click(cx, "find-up");
        assert_eq!(selected_row(cx), vec![2], "the newest match, at the bottom, is selected first");
        click(cx, "find-up");
        assert_eq!(selected_row(cx), vec![0], "the second press up is the older match");
        click(cx, "find-down");
        assert_eq!(selected_row(cx), vec![2]);
    }

    #[gpui::test]
    fn dictated_text_goes_out_whole_and_then_one_enter_as_the_program_wants_it(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let cx = cx.add_empty_window();
        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx));
        cx.run_until_parked();
        let sent = |cx: &mut VisualTestContext| terminal.read_with(cx, |t, _| t.sent.take()).into_iter().map(|b| String::from_utf8(b).unwrap()).collect::<Vec<_>>();
        assert!(!terminal.update(cx, |t, _| t.type_text("no program") || t.press_enter()));
        assert!(sent(cx).is_empty());
        terminal.update(cx, |t, _| t.plug_in());
        let long = "word ".repeat(4000);
        for (mode, enter) in [
            ("", "\r"),
            // Shift+Enter and the like apart, a program that only tells keys apart still gets a plain one.
            ("\x1b[>1u", "\r"),
            // Every key as a code, also with the ends of keys: one press, and no second Enter for its end.
            ("\x1b[>8u", "\x1b[13u"),
            ("\x1b[>11u", "\x1b[13u"),
            ("\x1b[?9001h", "\r"),
        ] {
            for (paste, open, close) in [("\x1b[?2004l", "", ""), ("\x1b[?2004h", "\x1b[200~", "\x1b[201~")] {
                terminal.update(cx, |t, _| {
                    t.grid.borrow_mut().vt.write(b"\x1bc\x1b[?9001l");
                    t.grid.borrow_mut().vt.write(format!("{mode}{paste}").as_bytes());
                });
                // As a pressed one.
                let pressed = terminal.update(cx, |t, _| super::key_bytes(&mut t.grid.borrow_mut().vt, &KeyDownEvent { keystroke: Keystroke::parse("enter").unwrap(), is_held: false, prefer_character_input: false }));
                assert_eq!(pressed.as_deref(), Some(enter.as_bytes()), "{mode:?}");
                for text in ["said ", long.as_str()] {
                    assert!(terminal.update(cx, |t, _| t.type_text(text)));
                    assert_eq!(sent(cx), [format!("{open}{text}{close}")], "{mode:?} {paste:?}");
                    assert!(terminal.update(cx, |t, _| t.press_enter()));
                    assert_eq!(sent(cx), [enter], "{mode:?} {paste:?}");
                }
            }
        }
        // The program changed how it wants its keys while it took the paste.
        terminal.update(cx, |t, _| {
            t.grid.borrow_mut().vt.write(b"\x1bc\x1b[?9001l");
            assert!(t.type_text("said "));
            t.grid.borrow_mut().vt.write(b"\x1b[>8u");
            assert!(t.press_enter());
        });
        assert_eq!(sent(cx), ["said ", "\x1b[13u"]);
    }

    // Voice typing waits where the person types by hand (VADR-29).
    #[gpui::test]
    fn what_is_put_in_by_hand_is_told_apart_from_voice_and_from_the_pointer(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let cx = cx.add_empty_window();
        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx));
        cx.run_until_parked();
        terminal.update(cx, |t, _| {
            t.plug_in();
            // A program that hears the mouse and the focus.
            t.grid.borrow_mut().vt.write(b"\x1b[?1000h\x1b[?1004h\x1b[?1006h");
        });
        let hand = |cx: &mut VisualTestContext| terminal.read_with(cx, |t, _| t.by_hand.take().map(|(_, spaced)| spaced));
        let ime = |text: &str, cx: &mut VisualTestContext| cx.update(|window, cx| terminal.update(cx, |t, cx| EntityInputHandler::replace_text_in_range(t, None, text, window, cx)));
        let key = |keys: &str, cx: &mut VisualTestContext| cx.update(|window, cx| terminal.update(cx, |t, cx| t.key_down(&KeyDownEvent { keystroke: Keystroke::parse(keys).unwrap(), is_held: false, prefer_character_input: false }, window, cx)));

        terminal.update(cx, |t, _| {
            assert!(t.type_text("said ") && t.press_enter());
            t.mouse(super::GHOSTTY_MOUSE_ACTION_PRESS, Some(MouseButton::Left), Point::default(), Modifiers::default());
        });
        assert_eq!(hand(cx), None, "voice's own typing and Enter, and the pointer");
        ime("", cx);
        assert_eq!(hand(cx), None, "nothing came of the input method");

        for (keys, spaced) in [("backspace", false), ("left", false), ("ctrl-c", false), ("space", true), ("enter", true), ("shift-enter", true)] {
            key(keys, cx);
            assert_eq!(hand(cx), Some(spaced), "{keys}");
        }
        for (text, spaced) in [("に", false), ("a ", true)] {
            ime(text, cx);
            assert_eq!(hand(cx), Some(spaced), "{text:?}");
            terminal.update(cx, |t, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
                t.paste(cx);
            });
            assert_eq!(hand(cx), Some(spaced), "pasted {text:?}");
        }
        // Each path has a space after it.
        terminal.update(cx, |t, cx| t.dropped(vec!["/tmp/a".into()], cx));
        assert_eq!(hand(cx), Some(true), "a dropped file");
    }

    // `find-close`, the last control of the bar: it closes the bar and gives the keys back to the
    // terminal; a second press where it was finds nothing to close.
    #[gpui::test]
    fn find_bar_close_button_closes_the_bar(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx))));
        cx.run_until_parked();
        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("a l p h a");
        cx.run_until_parked();
        let bar = cx.debug_bounds("find-bar").expect("the find bar is laid out");
        // The close button: 26 px wide, inside the bar's 1 px border and 4 px padding.
        let close = point(bar.right() - px(18.0), bar.center().y);
        let press = |cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(close, None, Modifiers::default());
            cx.simulate_mouse_down(close, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_up(close, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
        };
        press(cx);
        root.read_with(cx, |root, cx| assert!(!root.0.read(cx).search_open, "the x closes the find bar"));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("find-bar").is_none(), "the bar is gone");
        let focused = cx.update(|window, app| root.read(app).0.read(app).focus.is_focused(window));
        assert!(focused, "the keys go back to the terminal");
        press(cx);
        root.read_with(cx, |root, cx| assert!(!root.0.read(cx).search_open, "a second press opens nothing"));
    }

    // Right-click asks for the pane menu where it was pressed (also with right-clicks sent to the
    // program, when the program doesn't take the mouse); middle-click pastes the primary selection
    // on Linux and the clipboard on Windows, and does nothing on macOS.
    #[gpui::test]
    fn right_click_asks_for_the_pane_menu_and_middle_click_pastes_where_the_platform_does(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        use std::{cell::RefCell, rc::Rc};

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let menus: Rc<RefCell<Vec<Point<Pixels>>>> = Rc::default();
        let seen = menus.clone();
        let (root, cx) = cx.add_window_view(move |_, cx| {
            let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx));
            cx.subscribe(&terminal, move |_, _, event: &super::TerminalEvent, _| {
                if let super::TerminalEvent::ContextMenu(at) = event {
                    seen.borrow_mut().push(*at);
                }
            })
            .detach();
            Root(terminal)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = cx.update(|window, _| {
            let viewport = window.viewport_size();
            point(viewport.width / 2.0, viewport.height / 2.0)
        });
        let press = |cx: &mut VisualTestContext, button: MouseButton| {
            cx.simulate_mouse_move(at, None, Modifiers::default());
            cx.simulate_mouse_down(at, button, Modifiers::default());
            cx.simulate_mouse_up(at, button, Modifiers::default());
            cx.run_until_parked();
        };

        press(cx, MouseButton::Right);
        assert_eq!(*menus.borrow(), vec![at], "the pane menu, where the click was");
        root.update(cx, |root, cx| root.0.update(cx, |terminal, _| terminal.right_click_to_program = true));
        press(cx, MouseButton::Right);
        assert_eq!(menus.borrow().len(), 2, "a program that doesn't take the mouse leaves the menu to HyperOx");

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        cx.update(|_, cx| cx.write_to_primary(ClipboardItem::new_string("echo primary".into())));
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("echo clipboard".into())));
        press(cx, MouseButton::Middle);
        let typed = root.read_with(cx, |root, cx| root.0.read(cx).typed_at.get().is_some());
        assert_eq!(typed, cfg!(any(target_os = "linux", target_os = "freebsd", windows)), "middle-click pastes where the platform does");
        assert_eq!(menus.borrow().len(), 2, "a middle-click is no menu");
    }

    #[gpui::test]
    fn input_methods_follow_keyboard_focus_while_the_find_bar_is_open(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| {
            super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx)
        })));
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| {
                    terminal.open_search(window, cx);
                    gpui::EntityInputHandler::replace_text_in_range(terminal, None, "leak", window, cx);
                    gpui::EntityInputHandler::replace_and_mark_text_in_range(terminal, None, "leak", None, window, cx);
                });
            });
        });
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(terminal.typed_at.get().is_none(), "text reached the program while the find field held the keys");
            assert!(terminal.grid.borrow().marked.is_none(), "composition previewed while the find field held the keys");
        });

        // The terminal canvas was clicked: the terminal root (not the find
        // field) owns keyboard focus, so text input methods reach the program
        // while the bar stays open.
        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| {
                    terminal.focus.focus(window, cx);
                    gpui::EntityInputHandler::replace_text_in_range(terminal, None, "typed", window, cx);
                });
            });
        });
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(terminal.search_open);
            assert!(terminal.typed_at.get().is_some(), "text did not reach the program once the terminal held the keys");
        });
    }

    #[gpui::test]
    fn typing_reaches_the_program_while_the_find_bar_is_open(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| {
            super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx)
        })));
        cx.run_until_parked();

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.open_search(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("l s");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert_eq!(terminal.search_query, "ls");
            assert!(terminal.typed_at.get().is_none(), "keystrokes reached the program while the find field held the keys");
        });

        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.focus.focus(window, cx));
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("l s");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(terminal.search_open);
            assert!(terminal.typed_at.get().is_some(), "keystrokes did not reach the program once the terminal held the keys");
        });

        cx.update(|_, app| root.update(app, |root, app| {
            root.0.update(app, |terminal, _| terminal.typed_at.set(None));
        }));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(terminal.search_open, "terminal Escape must not close Find");
            assert!(terminal.typed_at.get().is_some(), "Escape must reach the program");
        });
    }

    #[gpui::test]
    fn shipped_find_binding_opens_search_but_ctrl_f_reaches_the_program(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div()
                    .key_context("HyperOx")
                    .size_full()
                    .on_action(cx.listener(|this, action: &gpui_shell::action::ShellAction, window, cx| {
                        if action.id() == "terminal.search" {
                            this.0.update(cx, |terminal, cx| terminal.open_search(window, cx));
                        } else {
                            cx.propagate();
                        }
                    }))
                    .child(self.0.clone())
            }
        }

        cx.update(gpui_base::init);
        let bindings = crate::keys::parse(crate::keys::DEFAULTS).expect("shipped keys parse");
        cx.update(|app| crate::keys::install(bindings, app));
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root(cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 6), cx)))
        });
        cx.run_until_parked();
        cx.update(|window, app| {
            root.update(app, |root, app| {
                root.0.update(app, |terminal, cx| terminal.focus.focus(window, cx));
            });
        });

        cx.simulate_keystrokes("ctrl-f");
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            let terminal = root.0.read(cx);
            assert!(!terminal.search_open);
            assert!(terminal.typed_at.get().is_some(), "Ctrl+F must reach the program");
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-f" } else { "ctrl-shift-f" });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| assert!(root.0.read(cx).search_open));
        assert!(cx.debug_bounds("find-bar").is_some());
    }

    #[test]
    fn mouse_buttons_only_follow_the_pane_that_took_each_press() {
        use super::*;
        let mut buttons = Vec::new();
        let left = Some(MouseButton::Left);
        let right = Some(MouseButton::Right);
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, None));
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, left));
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_RELEASE, left));
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_PRESS, left));
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, left));
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_RELEASE, right));
        assert_eq!(buttons, vec![MouseButton::Left]);
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_PRESS, right));
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_RELEASE, right));
        assert_eq!(buttons, vec![MouseButton::Left]);
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, right));
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_RELEASE, left));
        assert!(buttons.is_empty());
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, left));
        assert!(!track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_RELEASE, left));
        assert!(track_mouse_button(&mut buttons, GHOSTTY_MOUSE_ACTION_MOTION, None));
    }

    #[test]
    fn selection_autoscroll_only_runs_outside_the_grid_and_caps_speed() {
        use super::selection_scroll_lines as lines;
        assert_eq!(lines(0.0, 20.0, 40), 0);
        assert_eq!(lines(799.0, 20.0, 40), 0);
        assert_eq!(lines(-1.0, 20.0, 40), -1);
        assert_eq!(lines(800.0, 20.0, 40), 1);
        assert_eq!(lines(-41.0, 20.0, 40), -3);
        assert_eq!(lines(841.0, 20.0, 40), 3);
        assert_eq!(lines(-10_000.0, 20.0, 40), -5);
        assert_eq!(lines(10_000.0, 20.0, 40), 5);
    }

    // The native macOS text system is private to GPUI; creating MacPlatform here
    // requires the main thread. Exercise real shaping directly on Linux instead.
    #[cfg(target_os = "linux")]
    #[test]
    fn ligatures_change_glyphs_without_moving_terminal_cells() {
        use super::*;
        use std::borrow::Cow;

        let system = Arc::new(TextSystem::new(Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(crate::settings::DEFAULT_FONT))));
        system.add_fonts(vec![Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf"))]).unwrap();
        let text_system = WindowTextSystem::new(system);
        let original = crate::settings::get();
        let mut settings = (*original).clone();
        settings.font_family = crate::settings::DEFAULT_FONT.into();
        for font_size in [px(10.0), px(14.0), px(24.0), px(36.0)] {
            for text in ["a=>b", "a!=b", "a===b", "a->b", "a<=b", "a>=b", "a|>b"] {
                let mut variants = Vec::new();
                for enabled in [false, true] {
                    settings.font_ligatures = enabled;
                    crate::settings::set(settings.clone());
                    let mut font = cell_font(false, false);
                    font.features = ligature_features(enabled);
                    let font_id = text_system.resolve_font(&font);
                    let width = text_system.advance(font_id, font_size, 'M').unwrap().width;
                    let run = TextRun { len: text.len(), font, ..Default::default() };
                    let line = text_system.shape_line(text.into(), font_size, std::slice::from_ref(&run), Some(width));

                    assert!(f32::from(line.width() - width * text.len() as f32).abs() < 0.1, "{text}: width drift");
                    let glyphs: Vec<_> = line.runs.iter().flat_map(|run| &run.glyphs).collect();
                    for glyph in &glyphs {
                        assert!(f32::from(glyph.position.x - width * glyph.index as f32).abs() < 0.1, "{text}: glyph drift");
                    }
                    variants.push(glyphs.iter().map(|glyph| glyph.id).collect::<Vec<_>>());
                    let cell = px(f32::from(width).round());
                    let positions: Vec<_> = (0..text.len()).map(|i| (i, cell * i as f32)).collect();
                    let aligned = text_system.shape_line(text.into(), font_size, &[run], None).with_cell_positions(&positions, cell * text.len() as f32);
                    for glyph in aligned.runs.iter().flat_map(|run| &run.glyphs) {
                        assert!((f32::from(glyph.position.x - cell * glyph.index as f32)).abs() < 0.1, "{text}: rounded grid drift");
                    }
                }
                assert_ne!(variants[0], variants[1], "{text}: ligatures must change the glyphs");
            }
        }
        crate::settings::set((*original).clone());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn ghostty_cells_and_clusters_at_fractional_scales() {
        use super::*;
        use std::borrow::Cow;
        let system = Arc::new(TextSystem::new(Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(crate::settings::DEFAULT_FONT))));
        system.add_fonts(vec![Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf"))]).unwrap();
        let ts = WindowTextSystem::new(system);
        let font = font(crate::settings::DEFAULT_FONT);
        let id = ts.resolve_font(&font);
        // Ghostty's font tables at 14/16px; zoom and display scaling use physical cells.
        for (fs, scale, width, height, baseline) in [
            (14., 1., 8., 18., 14.), (16., 1., 10., 21., 16.),
            (14., 1.25, 11., 24., 19.), (14., 1.5, 13., 28., 22.),
            (14., 2., 17., 37., 29.),
            (16., 0.9, 9., 18., 14.), (16., 1.1, 11., 24., 19.),
            (13.5, 1., 8., 18., 14.),
        ] {
            let metrics = font_cell_metrics(&ts, id, fs, scale);
            assert_eq!(metrics.size.map(|v| v * scale), size(px(width), px(height)));
            assert_eq!(metrics.baseline * scale, px(baseline));
            let text = "H".repeat(60);
            let run = TextRun { len: text.len(), font: font.clone(), ..Default::default() };
            let positions: Vec<_> = (0..60).map(|i| (i, metrics.size.width * i as f32)).collect();
            let line = ts.shape_line(text.into(), px(fs), &[run], None).with_cell_positions(&positions, metrics.size.width * 60.);
            for glyph in line.runs.iter().flat_map(|r| &r.glyphs) {
                assert_eq!(glyph.position.x, metrics.size.width * glyph.index as f32);
            }
        }
        // Two code points in one terminal cell retain their shaped relative offset.
        let text = "x\u{301}b";
        let run = TextRun { len: text.len(), font, ..Default::default() };
        let line = ts.shape_line(text.into(), px(14.), &[run], None);
        let original: Vec<_> = line.runs.iter().flat_map(|r| &r.glyphs).map(|g| (g.index, g.position.x)).collect();
        assert!(original.iter().filter(|(index, _)| *index < 3).count() >= 2, "fixture must shape a separate combining mark");
        let aligned = line.with_cell_positions(&[(0, px(0.)), (3, px(8.))], px(16.));
        let glyphs: Vec<_> = aligned.runs.iter().flat_map(|r| &r.glyphs).collect();
        for ((index, x), glyph) in original.iter().zip(&glyphs) {
            if *index < 3 { assert_eq!(glyph.position.x - glyphs[0].position.x, *x - original[0].1); }
            else { assert_eq!(glyph.position.x, px(8.)); }
        }
    }

    /// Ghostty's `renderGlyph` move, in device pixels: half the cell's difference
    /// from the face; CoreText keeps only the part under a whole pixel when the cell
    /// is narrower, FreeType moves only into a wider cell, by whole pixels.
    #[test]
    fn glyph_x_recentres_glyphs_as_ghostty() {
        // (cell, face, CoreText, FreeType), device px
        for (cell, face, core_text, free_type) in [
            (7.0, 7.2, -0.1, 0.0),   // JetBrains Mono 12 pt at 1x
            (14.0, 14.4, -0.2, 0.0), // and at 2x
            (8.0, 8.0, 0.0, 0.0),
            (7.0, 9.6, -0.3, 0.0),   // -1.3: the whole pixel is dropped
            (8.0, 7.6, 0.2, 0.0),    // a wider cell: all the way, or the nearest whole pixel
            (9.0, 7.2, 0.9, 1.0),
        ] {
            let want = if cfg!(target_os = "macos") { core_text } else { free_type };
            let got = super::glyph_x(cell, face);
            assert!((got - want).abs() < 1e-5, "cell {cell}, face {face}: {got}, want {want}");
        }
    }

    #[test]
    fn glyph_x_at_half_and_whole_pixel_boundaries() {
        // (cell, face, CoreText, FreeType), device px
        for (cell, face, core_text, free_type) in [
            (9.0, 8.0, 0.5, 1.0),    // half a pixel wider: FreeType rounds away from zero
            (8.0, 9.0, -0.5, 0.0),   // half a pixel narrower
            (1.0, 3.0, 0.0, 0.0),    // exactly one whole pixel narrower: nothing is left
            (0.0, 0.0, 0.0, 0.0),
            (100.0, 0.0, 50.0, 50.0), // a face that measured nothing
        ] {
            let want = if cfg!(target_os = "macos") { core_text } else { free_type };
            let got = super::glyph_x(cell, face);
            assert!(got.is_finite() && (got - want).abs() < 1e-5, "cell {cell}, face {face}: {got}, want {want}");
        }
    }

    /// Every bundled face, from tiny to huge and at fractional scales: whole device-pixel
    /// cells, never zero or NaN, with the baseline and lines inside the cell.
    #[cfg(target_os = "linux")]
    #[test]
    fn cell_metrics_hold_for_every_bundled_font_and_size() {
        use super::*;
        use std::borrow::Cow;
        let system = Arc::new(TextSystem::new(Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(crate::settings::DEFAULT_FONT))));
        system.add_fonts(vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Variable.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/Geist.ttf").as_slice()),
            Cow::Borrowed(include_bytes!("../assets/fonts/SymbolsNerdFont-Regular.ttf").as_slice()),
        ]).unwrap();
        let ts = WindowTextSystem::new(system);
        for family in [crate::settings::DEFAULT_FONT, "Geist Mono", "Geist", "Symbols Nerd Font"] {
            let id = ts.resolve_font(&font(family));
            let mut last_height = 0.0;
            for fs in [1.0, 6.0, 9.5, 14.0, 72.0] {
                for scale in [0.5, 1.0, 1.25, 2.0, 3.0] {
                    let m = font_cell_metrics(&ts, id, fs, scale);
                    let (w, h) = (f32::from(m.size.width) * scale, f32::from(m.size.height) * scale);
                    let what = format!("{family} {fs}px at {scale}x: {m:?}");
                    for v in [w, h, f32::from(m.glyph_x), f32::from(m.baseline), f32::from(m.underline), f32::from(m.strike)] {
                        assert!(v.is_finite(), "{what}");
                    }
                    assert!(w >= 1.0 && h >= 1.0, "{what}");
                    assert!((w - w.round()).abs() < 1e-3 && (h - h.round()).abs() < 1e-3, "whole device pixels: {what}");
                    assert!(m.underline_thickness * scale >= px(1.0) - px(1e-3) && m.strike_thickness * scale >= px(1.0) - px(1e-3), "{what}");
                    assert!(m.baseline >= px(0.0) && m.baseline <= m.size.height, "{what}");
                    if scale == 1.0 {
                        assert!(h >= last_height, "a bigger font never gets a shorter cell: {what}");
                        last_height = h;
                    }
                }
            }
        }
    }

    /// Text painted on a cell starts `glyph_x` across from it, every glyph of the line
    /// with it (their cell positions come from `with_cell_positions`). gpui places a
    /// glyph on the nearest quarter device pixel, ties toward zero (`Window::paint_glyph`),
    /// so JetBrains Mono 12 pt's -0.1 px CoreText move disappears at 1x and is -0.25
    /// device px at 2x, as in Ghostty.
    #[test]
    fn cell_text_paints_glyph_x_across_from_its_cell() {
        use super::*;
        let quarter = |v: f32| (v.abs() * 4.0 - 0.5).ceil().copysign(v) / 4.0;
        let line = ShapedLine::default();
        for (scale, device) in [(1.0, 0.0), (2.0, -0.25)] {
            let metrics = CellMetrics {
                size: size(px(7.0), px(17.0)),
                glyph_x: px(glyph_x(7.0 * scale, 7.2 * scale) / scale),
                baseline: px(13.0),
                underline: px(15.0),
                underline_thickness: px(1.0),
                strike: px(9.0),
                strike_thickness: px(1.0),
            };
            for column in [0.0, 1.0, 5.0] {
                let cell = point(px(7.0 * column), px(34.0));
                let at = text_origin(&line, cell, metrics);
                assert!(f32::from(at.x - cell.x - metrics.glyph_x).abs() < 1e-4, "column {column} at {scale}x: {:?}", at.x);
                if cfg!(target_os = "macos") {
                    let placed = quarter(f32::from(at.x) * scale) - quarter(f32::from(cell.x) * scale);
                    assert_eq!(placed, device, "column {column} at {scale}x");
                } else {
                    assert_eq!(at.x, cell.x, "FreeType keeps glyphs on a cell narrower than the face");
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn fallback_symbols_fit_their_terminal_cells_pixels() {
        use super::*;
        use std::borrow::Cow;

        struct Symbols;
        impl Render for Symbols {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().bg(rgb(0x000000)).child(canvas(
                    |_, _, _| {},
                    |_, _, window, cx| {
                        let cell = cell_size(window);
                        for (y, text) in ["🕹", "🖥", "🌡", "🕹\u{fe0f}", "🖥\u{fe0f}", "🌡\u{fe0f}", "M"].iter().enumerate() {
                            let wide = text.contains('\u{fe0f}');
                            let mut row = vec![vt::Cell { text: text.to_string(), wide, fg: vt::Rgb(255, 0, 0), ..Default::default() }];
                            if wide { row.push(vt::Cell::default()); }
                            row.push(vt::Cell { text: "a".into(), fg: vt::Rgb(255, 255, 255), ..Default::default() });
                            for op in row_ops(&row, cell, None, window) {
                                if let RowOp::Text { x, line } = op {
                                    line.paint(point(px(4.) + cell.width * x as f32, cell.height * y as f32), cell.height, TextAlign::Left, None, window, cx).unwrap();
                                }
                            }
                        }
                    },
                ).size_full())
            }
        }

        let platform = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(crate::settings::DEFAULT_FONT));
        let system = TextSystem::new(platform.clone());
        system.add_fonts(vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/JetBrainsMono-Variable.ttf")),
            Cow::Borrowed(include_bytes!("../vendor/ghostty/src/font/res/NotoEmoji-Regular.ttf")),
        ]).unwrap();
        let mut cx = HeadlessAppContext::with_platform(platform, Arc::new(()), gpui_platform::current_headless_renderer);
        let original = crate::settings::get();
        let mut settings = (*original).clone();
        settings.font_family = crate::settings::DEFAULT_FONT.into();
        settings.font_size = 24.;
        crate::settings::set(settings);
        let window = cx.open_window(size(px(120.), px(280.)), |_, cx| cx.new(|_| Symbols)).unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            let _ = window.draw(cx);
            let image = window.render_to_image().unwrap();
            let row: Vec<_> = ["a", "🕹", "a", "🖥", "a", "🌡", "a"].into_iter()
                .map(|text| vt::Cell { text: text.into(), ..Default::default() }).collect();
            let ops = row_ops(&row, cell_size(window), None, window);
            let text: Vec<_> = ops.iter().filter_map(|op| match op {
                RowOp::Text { x, line } => Some((*x, line.font_size)),
                _ => None,
            }).collect();
            assert_eq!(text.len(), 7, "oversized fallback must break a same-style run");
            for (x, size) in text {
                if x % 2 == 0 { assert_eq!(size, px(24.)); }
                else { assert!(size < px(24.)); }
            }
            for text in ["🕹\u{fe0f}", "🖥\u{fe0f}", "🌡\u{fe0f}"] {
                let row = [vt::Cell { text: text.into(), wide: true, ..Default::default() }];
                for op in row_ops(&row, cell_size(window), None, window) {
                    if let RowOp::Text { line, .. } = op { assert_eq!(line.font_size, px(24.)); }
                }
            }
            if let Ok(path) = std::env::var("H0X_ADE_SYMBOL_PIXELS") { image.save(path).unwrap(); }
            let scale = window.scale_factor();
            let cell = cell_size(window);
            for (y, slots) in [1, 1, 1, 2, 2, 2, 1].into_iter().enumerate() {
                let mut inside = 0;
                let mut outside = 0;
                for (x, py, pixel) in image.enumerate_pixels() {
                    let logical_y = py as f32 / scale;
                    if logical_y < f32::from(cell.height) * y as f32 || logical_y >= f32::from(cell.height) * (y + 1) as f32 { continue; }
                    if pixel[0] > 80 && pixel[1] < 20 && pixel[2] < 20 {
                        if x as f32 / scale < 4. + f32::from(cell.width) * slots as f32 { inside += 1; } else { outside += 1; }
                    }
                }
                println!("symbol row {y}: inside={inside}, overflow={outside}");
                assert!(inside > 10, "fixture must draw row {y}");
                assert_eq!(outside, 0, "row {y} glyph must fit its {slots} cell(s)");
            }
        }).unwrap();
        crate::settings::set((*original).clone());
    }

    #[test]
    fn ordinary_output_does_not_enable_ligature_shaping() {
        use super::*;
        let font = font(crate::settings::DEFAULT_FONT);
        assert!(!needs_ligatures("hello world 123 www", &font));
        assert!(!needs_ligatures("a=b - c", &font));
        assert!(needs_ligatures("a=>b -> c", &font));
        assert!(needs_ligatures("界=>", &font));
        assert!(needs_ligatures("fi ->", &gpui::font("Fira Code")));
        assert!(needs_ligatures("fi", &gpui::font("Fira Code")));
    }

    #[gpui::test]
    fn unicode_spaces_are_shaped_but_blank_cells_are_skipped(cx: &mut gpui::TestAppContext) {
        use super::*;
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            for (text, wide) in [("\u{3000}", true), ("\u{a0}", false), ("\u{2003}", false)] {
                let row = [vt::Cell { text: text.into(), wide, ..Default::default() }, vt::Cell::default()];
                let ops = row_ops(&row, size(px(8.), px(16.)), None, window);
                let runs: Vec<_> = ops.iter().filter_map(|op| match op {
                    RowOp::Text { x, line } => Some((*x, line.text.as_ref())),
                    _ => None,
                }).collect();
                assert_eq!(runs, vec![(0, text)]);
            }
            for text in ["", " ", "   "] {
                for (underline, strike) in [(false, false), (true, false), (false, true)] {
                    let row = [vt::Cell { text: text.into(), underline: underline.then_some(vt::Underline::Single), strike, ..Default::default() }];
                    let ops = row_ops(&row, size(px(8.), px(16.)), None, window);
                    assert_eq!(ops.iter().filter(|op| matches!(op, RowOp::Text { .. })).count(), usize::from(underline || strike));
                }
            }
        }).unwrap();
    }

    #[gpui::test]
    fn underlines_and_strikes_follow_the_cells_in_style_and_color(cx: &mut gpui::TestAppContext) {
        use super::*;
        use vt::{Rgb, Underline};
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            let (fg, red, blue) = (Rgb(200, 200, 200), Rgb(255, 0, 0), Rgb(0, 0, 255));
            let cell = |text: &str, underline, underline_color| vt::Cell { text: text.into(), fg, underline, underline_color, ..Default::default() };
            let decorations = |row: &[vt::Cell], window: &mut Window| -> Vec<_> {
                row_ops(row, size(px(8.), px(16.)), None, window).iter().filter_map(|op| match op {
                    RowOp::Decoration { from, to, underline, strike } => Some((*from, *to, *underline, *strike)),
                    _ => None,
                }).collect()
            };
            // A tab of bufferline.nvim: a blank, a bar (a sprite), text, a wide character and its tail, a powerline icon.
            let mut row: Vec<_> = ["", "\u{258e}", "a", "\u{754c}", "", "\u{e0b0}"].iter().map(|t| cell(t, Some(Underline::Single), Some(red))).collect();
            row[3].wide = true;
            assert_eq!(decorations(&row, window), vec![(0, 6, Some((Underline::Single, hsla(red))), None)]);
            // A run ends where the style or the color changes; plain cells have none.
            let row = [cell("a", Some(Underline::Curly), Some(red)), cell("b", Some(Underline::Curly), None), cell("c", Some(Underline::Dashed), None), cell("d", None, None), cell("e", Some(Underline::Dashed), None)];
            assert_eq!(decorations(&row, window), vec![
                (0, 1, Some((Underline::Curly, hsla(red))), None),
                (1, 2, Some((Underline::Curly, hsla(fg))), None),
                (2, 3, Some((Underline::Dashed, hsla(fg))), None),
                (4, 5, Some((Underline::Dashed, hsla(fg))), None),
            ]);
            // Faint dims the underline with the text; a strikethrough is in the text's color.
            let struck = |c: vt::Cell| vt::Cell { strike: true, ..c };
            let faint = vt::Cell { faint: true, ..struck(cell("a", Some(Underline::Dotted), Some(red))) };
            assert_eq!(decorations(&[faint], window), vec![(0, 1, Some((Underline::Dotted, hsla(red).opacity(0.6))), Some(hsla(fg).opacity(0.6)))]);
            // Another text color joins an underline that has its own color, but not a strikethrough.
            let row = [cell("a", Some(Underline::Single), Some(red)), vt::Cell { fg: blue, ..cell("b", Some(Underline::Single), Some(red)) }];
            assert_eq!(decorations(&row, window), vec![(0, 2, Some((Underline::Single, hsla(red))), None)]);
            assert_eq!(decorations(&row.map(struck), window).len(), 2);
        }).unwrap();
    }

    #[gpui::test]
    fn ligatures_off_keeps_one_style_run_across_backgrounds(cx: &mut gpui::TestAppContext) {
        use super::*;
        let original = crate::settings::get();
        let mut settings = (*original).clone();
        settings.font_ligatures = false;
        crate::settings::set(settings);
        let mut row: Vec<_> = "a=>b 42".chars().map(|ch| vt::Cell { text: ch.to_string(), ..Default::default() }).collect();
        row[2].bg = Some(vt::Rgb(10, 20, 30));
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            let ops = row_ops(&row, size(px(8.), px(16.)), None, window);
            let runs: Vec<_> = ops.iter().filter_map(|op| match op {
                RowOp::Text { x, line } => Some((*x, line.text.as_ref())),
                _ => None,
            }).collect();
            assert_eq!(runs, vec![(0, "a=>b 42")]);
        }).unwrap();
        crate::settings::set((*original).clone());
    }

    #[gpui::test]
    fn ligatures_break_at_the_cursor_cell(cx: &mut gpui::TestAppContext) {
        use super::*;
        let original = crate::settings::get();
        let mut settings = (*original).clone();
        settings.font_ligatures = true;
        crate::settings::set(settings);
        let row: Vec<_> = "a=>b".chars().map(|ch| vt::Cell { text: ch.to_string(), ..Default::default() }).collect();
        let window = cx.add_window(|_, _| Empty);

        window.update(cx, |_, window, _| {
            for (cursor, expected) in [
                (None, vec![(0, "a=>b")]),
                (Some(1), vec![(0, "a"), (1, "="), (2, ">b")]),
                (Some(2), vec![(0, "a="), (2, ">"), (3, "b")]),
            ] {
                let ops = row_ops(&row, size(px(8.), px(16.)), cursor, window);
                let runs: Vec<_> = ops.iter().filter_map(|op| match op {
                    RowOp::Text { x, line } => Some((*x, line.text.as_ref())),
                    _ => None,
                }).collect();
                assert_eq!(runs, expected, "cursor: {cursor:?}");
            }
        }).unwrap();
        crate::settings::set((*original).clone());
    }

    #[gpui::test]
    fn a_click_the_program_takes_ends_the_selection(cx: &mut gpui::TestAppContext) {
        use gpui::*;

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(400.)).h(px(100.)).child(self.0.clone())
            }
        }
        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root(cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx)))
        });
        cx.run_until_parked();
        let terminal = root.read_with(cx, |root, _| root.0.clone());
        terminal.update(cx, |t, _| {
            let mut g = t.grid.borrow_mut();
            // The program tracks the mouse, and a Shift+drag selected some text.
            g.vt.write(b"\x1b[?1000hold text");
            g.vt.select(super::Select::Press, 0, 0, 0., 5., 10., 60.);
            g.vt.select(super::Select::Drag, 2, 0, 25., 5., 10., 60.);
            g.vt.select(super::Select::Release, 2, 0, 25., 5., 10., 60.);
            assert!(g.vt.mouse_tracking());
            assert!(g.vt.selection_text().is_some());
        });
        cx.simulate_mouse_down(point(px(50.), px(50.)), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(point(px(50.), px(50.)), MouseButton::Left, Modifiers::default());
        assert_eq!(terminal.read_with(cx, |t, _| t.grid.borrow().vt.selection_text()), None);
    }

    /// Only text files are clicked here: anything else would start the system's opener.
    #[gpui::test]
    fn a_link_click_on_a_local_text_file_asks_for_the_editor_and_a_plain_click_does_not(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        use std::{cell::RefCell, rc::Rc};

        struct Root(Entity<super::TerminalView>);
        impl Render for Root {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().w(px(400.)).h(px(100.)).child(self.0.clone())
            }
        }
        let dir = std::env::temp_dir().join(format!("h0x-term-open-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "").unwrap();
        cx.update(gpui_base::init);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root(cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx)))
        });
        cx.run_until_parked();
        let terminal = root.read_with(cx, |root, _| root.0.clone());
        let opened = Rc::new(RefCell::new(Vec::new()));
        let seen = opened.clone();
        cx.update(|_, app| {
            app.subscribe(&terminal, move |_, event: &super::TerminalEvent, _| {
                if let super::TerminalEvent::OpenFile(path, _) = event {
                    seen.borrow_mut().push(path.clone());
                }
            })
            .detach()
        });
        terminal.update(cx, |t, _| {
            t.cwd = Some(dir.clone());
            t.grid.borrow_mut().vt.write(b"./a.txt");
        });
        cx.run_until_parked();
        let at = point(px(3.), px(3.));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        assert!(opened.borrow().is_empty(), "a plain click opens nothing: {:?}", opened.borrow());
        // Shift or Alt with the link key is not a link click either.
        let key = if cfg!(target_os = "macos") { Modifiers { platform: true, ..Default::default() } } else { Modifiers { control: true, ..Default::default() } };
        for other in [Modifiers { shift: true, ..key }, Modifiers { alt: true, ..key }] {
            cx.simulate_mouse_down(at, MouseButton::Left, other);
            cx.simulate_mouse_up(at, MouseButton::Left, other);
        }
        assert!(opened.borrow().is_empty(), "{:?}", opened.borrow());
        cx.simulate_mouse_down(at, MouseButton::Left, key);
        cx.simulate_mouse_up(at, MouseButton::Left, key);
        assert_eq!(*opened.borrow(), vec![dir.join("a.txt")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn ligatures_break_at_selection_boundaries(cx: &mut gpui::TestAppContext) {
        use super::*;
        let original = crate::settings::get();
        let mut settings = (*original).clone();
        settings.font_ligatures = true;
        crate::settings::set(settings);
        let mut vt = Vt::new(30, 2);
        vt.write(b"a=>b");
        vt.select(Select::Press, 2, 0, 25., 5., 10., 60.);
        vt.select(Select::Drag, 3, 0, 30., 5., 10., 60.);
        vt.select(Select::Release, 3, 0, 30., 5., 10., 60.);
        assert_eq!(vt.selection_text().as_deref(), Some(">"));
        let window = cx.add_window(|_, _| Empty);

        window.update(cx, |_, window, _| {
            let ops = row_ops(&vt.frame().rows[0], size(px(8.), px(16.)), None, window);
            let runs: Vec<_> = ops.iter().filter_map(|op| match op {
                RowOp::Text { x, line } => Some((*x, line.text.as_ref())),
                _ => None,
            }).collect();
            assert_eq!(runs, vec![(0, "a="), (2, ">"), (3, "b")]);
        }).unwrap();
        crate::settings::set((*original).clone());
    }

    #[gpui::test]
    fn ligatures_keep_wide_neighbors_in_their_columns(cx: &mut gpui::TestAppContext) {
        use super::*;
        let original = crate::settings::get();
        let window = cx.add_window(|_, _| Empty);
        let mut vt = Vt::new(30, 2);
        vt.write("界->😀=>中!=x".as_bytes());
        window.update(cx, |_, window, _| {
            for (font_size, zoom) in [(10.0, 1.0), (18.0, 1.5), (24.0, 2.0)] {
                let mut settings = (*original).clone();
                settings.font_ligatures = true;
                settings.font_size = font_size;
                settings.zoom = zoom;
                crate::settings::set(settings);
                let ops = row_ops(&vt.frame().rows[0], size(px(8.), px(16.)), None, window);
                let runs: Vec<_> = ops.iter().filter_map(|op| match op {
                    RowOp::Text { x, line } => Some((*x, line.text.as_ref())),
                    _ => None,
                }).collect();
                assert_eq!(runs, vec![(0, "界"), (2, "->"), (4, "😀"), (6, "=>"), (8, "中"), (10, "!=x")]);
            }
        }).unwrap();
        crate::settings::set((*original).clone());
    }

    struct Empty;
    impl gpui::Render for Empty {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            gpui::div()
        }
    }

    #[gpui::test]
    fn missing_icons_render_as_text_at_every_position(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            for missing in ['\u{f557}', '\u{f85a}'] {
                assert!(super::icon_glyph(missing).is_none());
                assert!(super::icon_glyph('\u{f10d}').is_some());
                for (underline, strike) in [(false, false), (true, false), (false, true), (true, true)] {
                    for text in [format!("{missing}a\u{f10d}"), format!("\u{f10d}{missing}a"), format!("a\u{f10d}{missing}")] {
                        let row: Vec<_> = text.chars().map(|c| crate::vt::Cell {
                            text: c.to_string(), underline: underline.then_some(crate::vt::Underline::Single), strike, ..Default::default()
                        }).collect();
                        let ops = super::row_ops(&row, gpui::size(gpui::px(8.0), gpui::px(16.0)), None, window);
                        let rendered: String = ops.iter().filter_map(|op| match op {
                            super::RowOp::Text { line, .. } => Some(line.text.as_ref()),
                            _ => None,
                        }).collect();
                        assert!(rendered.contains(missing), "{text:?}, underline={underline}, strike={strike}");
                        assert!(rendered.contains('\u{f10d}'));
                        assert!(!ops.iter().any(|op| matches!(op, super::RowOp::Icon { .. })));
                        let positions: Vec<_> = ops.iter().filter_map(|op| match op {
                            super::RowOp::Text { x, line } => { assert!(!line.text.is_empty()); Some(*x) }
                            super::RowOp::Icon { x, .. } => Some(*x),
                            _ => None,
                        }).collect();
                        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
                    }
                }
            }
        }).unwrap();
    }

    #[gpui::test]
    fn icons_available_in_the_terminal_font_stay_in_one_text_run(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            // The test text system supplies every glyph in the requested font.
            for (bold, italic) in [(false, false), (true, false), (false, true)] {
                for text in ["\u{f1c0}\u{f0e7} 99.6%", "\u{f0e4} 54 t/s", "\u{f233} \u{f0e7}"] {
                    let row: Vec<_> = text.chars().map(|c| crate::vt::Cell {
                        text: c.to_string(), bold, italic, ..Default::default()
                    }).collect();
                    let ops = super::row_ops(&row, gpui::size(gpui::px(8.0), gpui::px(16.0)), None, window);
                    assert_eq!(ops.len(), 1, "{text:?}");
                    let super::RowOp::Text { x, line } = &ops[0] else { panic!("configured font was bypassed") };
                    assert_eq!(*x, 0);
                    assert_eq!(line.text.as_ref(), text);
                }
            }
        }).unwrap();
    }

    #[gpui::test]
    fn private_use_rows_always_advance(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, _| Empty);
        window.update(cx, |_, window, _| {
            for code in (0xe000..=0xf8ff).chain(0xf0000..=0xf0fff) {
                let text = char::from_u32(code).unwrap().to_string();
                for decorated in [false, true] {
                    let row = [crate::vt::Cell { text: text.clone(), underline: decorated.then_some(crate::vt::Underline::Single), strike: decorated, ..Default::default() }];
                    let ops = super::row_ops(&row, gpui::size(gpui::px(8.0), gpui::px(16.0)), None, window);
                    assert_eq!(ops.iter().filter(|op| !matches!(op, super::RowOp::Decoration { .. })).count(), 1, "U+{code:X}");
                    match &ops[0] {
                        super::RowOp::Text { x, line } => { assert_eq!(*x, 0); assert_eq!(line.text.as_ref(), text); }
                        super::RowOp::Icon { x, .. } => assert_eq!(*x, 0),
                        super::RowOp::Sprite { x, text: rendered, .. } => { assert_eq!(*x, 0); assert_eq!(*rendered, text); }
                        _ => panic!("PUA cell was not rendered: U+{code:X}"),
                    }
                }
            }
        }).unwrap();
    }

    #[test]
    fn clipboard_tiff_and_bmp_become_png() {
        use super::{paste_image_bytes, ImageFormat};
        let original = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 3, image::Rgba([12, 34, 56, 255])));
        for (source, format) in [(image::ImageFormat::Tiff, ImageFormat::Tiff), (image::ImageFormat::Bmp, ImageFormat::Bmp)] {
            let mut encoded = std::io::Cursor::new(Vec::new());
            original.write_to(&mut encoded, source).unwrap();
            let (format, bytes) = paste_image_bytes(format, encoded.get_ref()).unwrap();
            assert_eq!(format, ImageFormat::Png);
            assert_eq!(image::guess_format(&bytes).unwrap(), image::ImageFormat::Png);
            assert_eq!(image::load_from_memory(&bytes).unwrap().to_rgba8(), original.to_rgba8());
        }
        assert!(paste_image_bytes(ImageFormat::Tiff, b"broken").is_none());
        let (_, bytes) = paste_image_bytes(ImageFormat::Jpeg, b"unchanged").unwrap();
        assert!(matches!(bytes, std::borrow::Cow::Borrowed(_)));
        assert_eq!(&*bytes, b"unchanged");
    }

    #[test]
    fn a_clipboard_bitmap_is_saved_as_a_png_file_to_paste_by_path() {
        let original = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255])));
        let mut bmp = std::io::Cursor::new(Vec::new());
        original.write_to(&mut bmp, image::ImageFormat::Bmp).unwrap();
        let item = gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(gpui::ImageFormat::Bmp, bmp.into_inner()));
        let path = super::image_file(&item).unwrap();
        assert_eq!(path.extension().unwrap(), "png");
        assert_eq!(image::load_from_memory(&std::fs::read(&path).unwrap()).unwrap().to_rgba8(), original.to_rgba8());
        let _ = std::fs::remove_file(&path);
        assert!(super::image_file(&gpui::ClipboardItem::new_string("text".into())).is_none());
    }

    #[test]
    fn an_empty_or_broken_clipboard_bitmap_gives_no_file_to_paste() {
        let mut bmp = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(4, 4, image::Rgba([9, 9, 9, 255]))).write_to(&mut bmp, image::ImageFormat::Bmp).unwrap();
        let truncated = bmp.into_inner()[..20].to_vec();
        for format in [gpui::ImageFormat::Bmp, gpui::ImageFormat::Tiff] {
            for bytes in [Vec::new(), vec![0], b"not an image at all".to_vec(), truncated.clone()] {
                let item = gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes.clone()));
                assert!(super::image_file(&item).is_none(), "{format:?} {bytes:?}");
            }
        }
        // An empty text clipboard has no image either.
        assert!(super::image_file(&gpui::ClipboardItem::new_string(String::new())).is_none());
    }

    #[test]
    fn a_clipboard_png_or_jpeg_is_saved_unchanged_under_its_own_extension_in_a_private_temp_dir() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(1, 1, image::Rgba([0, 0, 0, 0]))).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let mut paths = Vec::new();
        for (format, bytes, ext) in [(gpui::ImageFormat::Png, png.clone(), "png"), (gpui::ImageFormat::Jpeg, b"jpeg bytes".to_vec(), "jpg")] {
            let item = gpui::ClipboardItem::new_image(&gpui::Image::from_bytes(format, bytes.clone()));
            let path = super::image_file(&item).unwrap();
            assert_eq!(path.extension().unwrap(), ext, "{path:?}");
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{format:?} is saved as it came");
            assert!(path.is_absolute() && path.starts_with(std::env::temp_dir()), "{path:?}");
            let dir = path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
            assert!(dir.starts_with("h0x-paste-"), "{path:?}");
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            assert!(name.strip_prefix("paste-").is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())), "{path:?}");
            paths.push(path);
        }
        for path in paths {
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn a_saved_paste_path_under_a_temp_dir_with_spaces_is_quoted_for_each_shell() {
        let q = |shell: Quoting, p: &str| super::quote_paths([p.to_string()], shell);
        let win = r"C:\Users\Jo Doe\AppData\Local\Temp\h0x-paste-12-345\paste-678.png";
        assert_eq!(q(Quoting::PowerShell, win), format!("'{win}' "));
        assert_eq!(q(Quoting::Cmd, win), format!("\"{win}\" "));
        assert_eq!(q(Quoting::Posix, win), format!("'{win}' "));
        assert_eq!(q(Quoting::Fish, win), r"'C:\\Users\\Jo Doe\\AppData\\Local\\Temp\\h0x-paste-12-345\\paste-678.png' ");
        assert_eq!(q(Quoting::Unknown, win), "", "an unknown program gets no path it might split");
        // A short (8.3) temp dir has no space: cmd takes it bare, the others still quote the backslashes.
        let short = r"C:\Users\JODOE~1\AppData\Local\Temp\h0x-paste-1-2\paste-3.png";
        assert_eq!(q(Quoting::Cmd, short), format!("{short} "));
        assert_eq!(q(Quoting::PowerShell, short), format!("'{short}' "));
        assert_eq!(q(Quoting::Posix, short), format!("'{short}' "));
        let unix = "/tmp/my dir/h0x-paste-1-2/paste-3.png";
        assert_eq!(q(Quoting::Posix, unix), format!("'{unix}' "));
        assert_eq!(q(Quoting::Fish, unix), format!("'{unix}' "));
        assert_eq!(q(Quoting::Unknown, "/tmp/h0x-paste-1-2/paste-3.png"), "/tmp/h0x-paste-1-2/paste-3.png ");
    }

    #[test]
    fn a_titles_spinner_is_not_part_of_it() {
        use super::shown_title;
        assert_eq!(shown_title("\u{2733} Fix the tests"), "Fix the tests", "Claude Code's");
        assert_eq!(shown_title("\u{280b} working"), "working", "braille");
        assert_eq!(shown_title("\u{25d0} \u{2733}  two of them"), "two of them");
        assert_eq!(shown_title("~/Projects/h0x"), "~/Projects/h0x", "a folder keeps its ~");
        assert_eq!(shown_title("\u{03c0} - pi"), "\u{03c0} - pi", "a letter is no spinner");
        assert_eq!(shown_title("\u{2733}"), "\u{2733}", "nothing after it: kept");
        assert_eq!(shown_title("\u{2713} build"), "\u{2713} build", "a status icon stays");
        assert_eq!(shown_title("\u{2717} build"), "\u{2717} build");
    }

    #[test]
    fn a_spinner_after_a_short_prefix_is_not_part_of_it() {
        use super::shown_title;
        assert_eq!(shown_title("\u{03c0} \u{2839} fix the tests"), "\u{03c0} fix the tests", "omp's");
        assert_eq!(shown_title("\u{03c0} \u{2827} fix the tests"), "\u{03c0} fix the tests", "every frame alike");
        assert_eq!(shown_title("\u{03c0} \u{2839}"), "\u{03c0}", "nothing after it");
        assert_eq!(shown_title("\u{2839} fix the tests"), "fix the tests", "codex's, in front");
        assert_eq!(shown_title("\u{2733} Fix the tests"), "Fix the tests", "Claude Code's");
        assert_eq!(shown_title("repo \u{00b7} branch"), "repo \u{00b7} branch", "a middle dot between words stays");
        assert_eq!(shown_title("\u{03c0} \u{00b7} task"), "\u{03c0} \u{00b7} task", "only braille after a prefix");
        assert_eq!(shown_title("hyper \u{2839} task"), "hyper \u{2839} task", "a word is no prefix");
        assert_eq!(shown_title("\u{2839}"), "\u{2839}", "only a spinner: kept");
        assert_eq!(shown_title("\u{2839} \u{2838}"), "\u{2839} \u{2838}");
    }

    #[test]
    fn a_short_prefix_is_at_most_three_characters_and_one_space_apart() {
        use super::shown_title;
        use std::borrow::Cow;
        assert_eq!(shown_title(""), "");
        assert_eq!(shown_title("abc \u{2839} task"), "abc task", "three characters");
        assert_eq!(shown_title("abcd \u{2839} task"), "abcd \u{2839} task", "four is a word");
        assert_eq!(shown_title("\u{65e5}\u{672c}\u{8a9e} \u{2839} task"), "\u{65e5}\u{672c}\u{8a9e} task", "characters, not bytes");
        assert_eq!(shown_title("\u{03c0} \u{2839}\u{2838} task"), "\u{03c0} task", "a frame of several dots");
        assert_eq!(shown_title("\u{03c0} \u{2839}x task"), "\u{03c0} \u{2839}x task", "dots and letters are no frame");
        assert_eq!(shown_title("\u{03c0}  \u{2839} task"), "\u{03c0}  \u{2839} task", "two spaces");
        assert_eq!(shown_title("\u{03c0} \u{2839}   "), "\u{03c0}", "only spaces after it");
        assert_eq!(shown_title("\u{03c0} \u{2839}   task"), "\u{03c0} task");
        // An unchanged title is not copied.
        assert!(matches!(shown_title("plain title"), Cow::Borrowed("plain title")));
        assert!(matches!(shown_title("\u{2839} task"), Cow::Borrowed("task")));
    }

    #[test]
    fn put_answers_without_a_path_always_say_why() {
        use super::{put_answer, refusal_notice};
        let none = Err("h0x-core put gave no path".to_owned());
        assert_eq!(put_answer(b"", b""), none);
        assert_eq!(put_answer(b"not json", b"  \r\n"), none);
        assert_eq!(put_answer(br#"{"path":42}"#, b""), none);
        // An error without a message is shown as it came.
        assert_eq!(put_answer(b"", br#"{"error":{"kind":"x"}}"#), Err(r#"{"error":{"kind":"x"}}"#.to_owned()));
        assert_eq!(put_answer(b"", b"no such machine\r\n"), Err("no such machine".to_owned()));
        // A path wins over noise on stderr; a Windows path comes back as it is.
        assert_eq!(put_answer(br#"{"path":"C:\\Users\\me\\h0x-drops\\a b.png"}"#, b"warning\n"), Ok(r"C:\Users\me\h0x-drops\a b.png".to_owned()));
        // Several refusals: each reason once, in order.
        let three = [("a".to_owned(), "x".to_owned()), ("b".to_owned(), "y".to_owned()), ("c".to_owned(), "y".to_owned())];
        assert_eq!(refusal_notice(&three), Some(("Couldn't send 3 files".to_owned(), "x; y".to_owned())));
    }

    #[test]
    fn only_a_whole_png_or_jpeg_header_is_an_image() {
        use super::is_image_bytes;
        assert!(is_image_bytes(b"\x89PNG\r\n\x1a\n"));
        assert!(is_image_bytes(&[0xff, 0xd8, 0xff, 0xe0]));
        for bytes in [&b""[..], &b"\x89PNG\r\n\x1a"[..], &b"\xff\xd8"[..], &b"GIF89a"[..], &b"\x89png\r\n\x1a\n"[..]] {
            assert!(!is_image_bytes(bytes), "{bytes:?}");
        }
    }

    #[test]
    fn temporary_screenshots_are_found_by_their_folders_on_every_system() {
        use super::{is_temporary_screenshot, stage_temporary_screenshot};
        use std::path::Path;
        let temp = std::env::temp_dir();
        assert!(is_temporary_screenshot(&temp.join("TemporaryItems").join("NSIRD_").join("a.png")));
        assert!(is_temporary_screenshot(&temp.join("TemporaryItems").join("NSIRD_x").join("deep").join("a.png")));
        // The file itself is not its folder, and the names are case-sensitive.
        assert!(!is_temporary_screenshot(&temp.join("TemporaryItems").join("NSIRD_x")));
        assert!(!is_temporary_screenshot(&temp.join("temporaryitems").join("NSIRD_x").join("a.png")));
        assert!(!is_temporary_screenshot(&temp.join("TemporaryItems").join("nsird_x").join("a.png")));
        assert!(!is_temporary_screenshot(Path::new("")));
        // A drive path is absolute only on Windows.
        assert_eq!(is_temporary_screenshot(Path::new(r"C:\T\TemporaryItems\NSIRD_x\a.png")), cfg!(windows));
        // Nothing dropped, and a thumbnail that is already gone.
        assert!(stage_temporary_screenshot(&[]).is_none());
        let gone = temp.join(format!("h0x-drop-gone-{}", std::process::id())).join("TemporaryItems/NSIRD_x/a.png");
        assert!(stage_temporary_screenshot(&[gone]).is_none());
    }

    #[test]
    fn a_jpeg_thumbnail_is_copied_into_the_drops_folder() {
        use super::stage_temporary_screenshot;
        let root = std::env::temp_dir().join(format!("h0x-drop-jpeg-{}", std::process::id()));
        let shot = root.join("TemporaryItems").join("NSIRD_screencaptureui_x").join("shot one.jpg");
        std::fs::create_dir_all(shot.parent().unwrap()).unwrap();
        let bytes: [u8; 7] = [0xff, 0xd8, 0xff, 0xe0, 0, 1, 2];
        std::fs::write(&shot, bytes).unwrap();
        let staged = stage_temporary_screenshot(std::slice::from_ref(&shot)).expect("staged");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].parent(), Some(std::env::temp_dir().join("h0x-drops").as_path()));
        assert!(staged[0].file_name().unwrap().to_string_lossy().ends_with("-shot one.jpg"), "{:?}", staged[0]);
        assert_eq!(std::fs::read(&staged[0]).unwrap(), bytes);
        std::fs::remove_file(&staged[0]).unwrap();
        // An empty file in the same place is no image: nothing is staged.
        std::fs::create_dir_all(shot.parent().unwrap()).unwrap();
        std::fs::write(&shot, b"").unwrap();
        assert!(stage_temporary_screenshot(std::slice::from_ref(&shot)).is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_shift_alt_and_control_reach_the_program() {
        use super::mouse_mods;
        use gpui::Modifiers;
        assert_eq!(mouse_mods(Modifiers::default()), 0);
        assert_eq!(mouse_mods(Modifiers { platform: true, function: true, ..Modifiers::default() }), 0);
        let shift = mouse_mods(Modifiers { shift: true, ..Modifiers::default() });
        assert_ne!(shift, 0);
        assert_eq!(mouse_mods(Modifiers { shift: true, platform: true, function: true, ..Modifiers::default() }), shift);
        let all = mouse_mods(Modifiers { shift: true, alt: true, control: true, ..Modifiers::default() });
        let each = [
            Modifiers { shift: true, ..Modifiers::default() },
            Modifiers { alt: true, ..Modifiers::default() },
            Modifiers { control: true, ..Modifiers::default() },
        ].map(mouse_mods);
        assert_eq!(each.iter().fold(0, |a, b| a | b), all);
        assert_eq!(each[0] & each[1] | each[1] & each[2] | each[0] & each[2], 0, "one bit each");
    }

    use super::{Quoting, key_bytes};
    use crate::vt::Vt;
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    #[test]
    fn mouse_modifiers_reach_clicks_drags_and_wheels_in_each_encoding() {
        use ghostty_sys::*;
        let size = (80, 24, 10.0, 20.0);
        for mode in [0, 1005, 1006, 1015, 1016] {
            for (mods, bits) in [
                (Modifiers::default(), 0),
                (Modifiers { shift: true, ..Modifiers::default() }, 4),
                (Modifiers { alt: true, ..Modifiers::default() }, 8),
                (Modifiers { control: true, ..Modifiers::default() }, 16),
                (Modifiers { shift: true, alt: true, control: true, ..Modifiers::default() }, 28),
            ] {
                let mut vt = Vt::new(80, 24);
                vt.write(b"\x1b[?1002h");
                if mode != 0 {
                    vt.write(format!("\x1b[?{mode}h").as_bytes());
                }
                let expected = |button: u8, release, x: u8| match mode {
                    1006 => format!("\x1b[<{};{};2{}", button + bits, x / 10 + 1, if release { 'm' } else { 'M' }).into_bytes(),
                    1016 => format!("\x1b[<{};{x};25{}", button + bits, if release { 'm' } else { 'M' }).into_bytes(),
                    1015 => format!("\x1b[{};{};2M", if release { 3 } else { button } + bits + 32, x / 10 + 1).into_bytes(),
                    _ => vec![0x1b, b'[', b'M', if release { 3 } else { button } + bits + 32, x / 10 + 33, 34],
                };
                for (action, button, release, x) in [
                    (GHOSTTY_MOUSE_ACTION_PRESS, 0, false, 15),
                    (GHOSTTY_MOUSE_ACTION_MOTION, 32, false, 25),
                    (GHOSTTY_MOUSE_ACTION_RELEASE, 0, true, 25),
                ] {
                    assert_eq!(
                        vt.encode_mouse(action, Some(GHOSTTY_MOUSE_BUTTON_LEFT), super::mouse_mods(mods), x as f32, 25.0, size, true),
                        expected(button, release, x),
                        "mode {mode}, modifiers {bits}, action {action}",
                    );
                }
                let wheels = super::scroll_mouse_bytes(&mut vt, gpui::point(1, 1), mods, 15.0, 25.0, size);
                assert_eq!(wheels, [expected(64, false, 15), expected(66, false, 15)].concat(), "mode {mode}, modifiers {bits}");
            }
        }
    }

    #[test]
    fn touchpad_moves_add_up_to_whole_lines() {
        use gpui::TouchPhase::*;
        let mut s = 0.0;
        assert_eq!(super::scroll_steps(&mut s, Started, 0.0, 40.0), 0);
        let total: i32 = (0..12).map(|_| super::scroll_steps(&mut s, Moved, 0.25, 40.0)).sum();
        assert_eq!(total, 3, "twelve quarter lines: not twelve lines");
        assert_eq!(super::scroll_steps(&mut s, Started, 0.0, 40.0), 0);
        assert_eq!(super::scroll_steps(&mut s, Moved, -0.5, 40.0), 0, "a new gesture forgets the last one's leftover");
        assert_eq!(super::scroll_steps(&mut s, Moved, -0.6, 40.0), -1);
    }

    #[test]
    fn horizontal_and_vertical_scroll_report_sgr_wheel_buttons() {
        use gpui::{point, px, size, ScrollDelta, TouchPhase};
        let mut vt = Vt::new(80, 24);
        vt.write(b"\x1b[?1000h\x1b[?1006h");
        let cell = size(px(10.0), px(20.0));
        let mut scrolled = point(0.0, 0.0);
        for (delta, expected) in [
            (point(10.0, 0.0), b"\x1b[<66;2;2M".as_slice()),
            (point(-10.0, 0.0), b"\x1b[<67;2;2M".as_slice()),
            (point(0.0, 20.0), b"\x1b[<64;2;2M".as_slice()),
            (point(0.0, -20.0), b"\x1b[<65;2;2M".as_slice()),
            (point(-10.0, 20.0), b"\x1b[<64;2;2M\x1b[<67;2;2M".as_slice()),
        ] {
            let steps = super::scroll_delta_steps(&mut scrolled, ScrollDelta::Pixels(point(px(delta.x), px(delta.y))), TouchPhase::Moved, cell, 80, 24);
            assert_eq!(super::scroll_mouse_bytes(&mut vt, steps, Modifiers::default(), 15.0, 25.0, (80, 24, 10.0, 20.0)), expected);
        }
        let steps = super::scroll_delta_steps(&mut scrolled, ScrollDelta::Lines(point(1.0, -1.0)), TouchPhase::Moved, cell, 80, 24);
        let count = if cfg!(target_os = "macos") { 3 } else { 1 };
        assert_eq!(steps, point(1, -count));
        assert_eq!(super::scroll_mouse_bytes(&mut vt, steps, Modifiers::default(), 15.0, 25.0, (80, 24, 10.0, 20.0)), [b"\x1b[<65;2;2M".repeat(count as usize), b"\x1b[<66;2;2M".to_vec()].concat());
    }

    #[test]
    fn scroll_axes_accumulate_independently_and_reset_together() {
        use gpui::{point, px, size, ScrollDelta, TouchPhase::*};
        let mut scrolled = point(0.0, 0.0);
        let mut steps = |phase, x, y| super::scroll_delta_steps(&mut scrolled, ScrollDelta::Pixels(point(px(x), px(y))), phase, size(px(10.0), px(20.0)), 80, 24);
        assert_eq!(steps(Moved, 6.0, 8.0), point(0, 0));
        assert_eq!(steps(Moved, 5.0, 8.0), point(1, 0));
        assert_eq!(steps(Moved, 0.0, 8.0), point(0, 1));
        assert_eq!(steps(Started, 0.0, 0.0), point(0, 0));
        assert_eq!(steps(Moved, -9.0, -19.0), point(0, 0));
        assert_eq!(steps(Moved, -2.0, -2.0), point(-1, -1));
        assert_eq!(steps(Ended, 100.0, 100.0), point(0, 0));
    }

    #[test]
    fn macos_wheel_events_scroll_as_in_ghostty() {
        use super::macos_wheel_steps as steps;
        assert_eq!(steps(0.1), 3, "a slow notch");
        assert_eq!(steps(-0.1), -3);
        assert_eq!(steps(1.5), 4, "a fast spin's tick, its half line dropped");
        assert_eq!(steps(0.0), 0);
    }

    /// Windows' "one screen at a time": u32::MAX lines per notch, a precision wheel sends parts of one.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_wheel_set_to_one_screen_at_a_time_scrolls_pages() {
        use gpui::{point, px, size, ScrollDelta, TouchPhase::Moved};
        let screen = u32::MAX as f32;
        // The notches of each event, the screen's columns and rows, the rows (or columns) each event scrolls.
        let cases: [(&[f32], (u16, u16), &[i32], &[i32]); 6] = [
            (&[1.0], (80, 24), &[24], &[80]),
            (&[-1.0, -1.0, 1.0], (80, 24), &[-24, -24, 24], &[-80, -80, 80]),
            (&[3.0, -5.0], (80, 24), &[72, -120], &[240, -400]),
            (&[0.25, 0.25, 0.25, 0.25], (80, 10), &[2, 3, 2, 3], &[20, 20, 20, 20]),
            (&[-0.125; 8], (4, 8), &[-1; 8], &[0, -1, 0, -1, 0, -1, 0, -1]),
            (&[1.0, -1.0], (1, 1), &[1, -1], &[1, -1]),
        ];
        for (notches, (cols, rows), down, across) in cases {
            for sideways in [false, true] {
                let mut scrolled = point(0.0, 0.0);
                let got: Vec<_> = notches
                    .iter()
                    .map(|n| {
                        let lines = if sideways { point(n * screen, 0.0) } else { point(0.0, n * screen) };
                        super::scroll_delta_steps(&mut scrolled, ScrollDelta::Lines(lines), Moved, size(px(10.0), px(20.0)), cols, rows)
                    })
                    .collect();
                let want: Vec<_> = if sideways { across.iter().map(|x| point(*x, 0)).collect() } else { down.iter().map(|y| point(0, *y)).collect() };
                assert_eq!(got, want, "{notches:?} notches on {cols} x {rows}, sideways: {sideways}");
            }
        }
    }

    #[test]
    fn no_scroll_event_makes_more_than_a_bounded_number_of_steps() {
        use gpui::{point, px, size, ScrollDelta, TouchPhase::Moved};
        let (inf, nan) = (f32::INFINITY, f32::NAN);
        // The furthest one event moves, and what an earlier one left over (under a screen).
        let most = u32::from(u16::MAX) + 500;
        for value in [inf, -inf, nan, f32::MAX, f32::MIN, 65_535.0, 65_536.0, -65_536.0, 1e9, 273.0 * u32::MAX as f32] {
            for (cols, rows) in [(500, 500), (1, 1), (0, 0)] {
                // A cell of no size divides by zero.
                for cell in [size(px(10.0), px(20.0)), size(px(0.0), px(0.0))] {
                    for delta in [ScrollDelta::Lines(point(value, value)), ScrollDelta::Pixels(point(px(value), px(value))), ScrollDelta::Pixels(point(px(0.0), px(0.0)))] {
                        let mut scrolled = point(0.5, -0.5);
                        for _ in 0..2 {
                            let steps = super::scroll_delta_steps(&mut scrolled, delta, Moved, cell, cols, rows);
                            assert!(steps.x.unsigned_abs() <= most && steps.y.unsigned_abs() <= most, "{delta:?} on {cols} x {rows}: {steps:?}");
                        }
                    }
                }
            }
        }
        // The macOS wheel: the same bound, and nothing for no number.
        assert_eq!([inf, -inf, f32::MAX, f32::MIN, nan, -0.0].map(super::macos_wheel_steps), [65_535, -65_535, 65_535, -65_535, 0, 0]);
    }

    #[test]
    fn ordinary_wheel_and_touchpad_values_are_not_changed_by_the_bounds() {
        use gpui::TouchPhase::Moved;
        // The most Windows' own settings can send is 100 lines for each of 273 notches.
        for lines in [0.0, 0.1, 1.0, 3.0, 7.5, 100.0, 27_300.0, 65_535.0] {
            for lines in [lines, -lines] {
                assert_eq!(super::wheel_lines(lines, 24), lines);
                assert_eq!(super::scroll_steps(&mut 0.0, Moved, lines, 24.0), lines.trunc() as i32, "{lines} lines");
            }
        }
        for (ticks, lines) in [(1.0, 3), (1.4, 4), (2.0, 6), (10.0, 30), (21_845.0, 65_535)] {
            assert_eq!((super::macos_wheel_steps(ticks), super::macos_wheel_steps(-ticks)), (lines, -lines), "{ticks} ticks");
        }
    }

    #[test]
    fn the_scroll_thumb_maps_the_viewport_into_its_track() {
        use super::scrollbar_thumb as thumb;
        // No scrollback: no thumb.
        assert_eq!(thumb(40, 0, 40, 100.0, 4.0), None);
        // Half the scrollable area visible: a half-height thumb at the top.
        assert_eq!(thumb(80, 0, 40, 100.0, 4.0), Some((0.0, 50.0)));
        // At the bottom it reaches the track's end.
        assert_eq!(thumb(80, 40, 40, 100.0, 4.0), Some((50.0, 50.0)));
        // A huge scrollback still leaves a grabbable thumb.
        assert_eq!(thumb(10_000, 0, 40, 100.0, 4.0), Some((0.0, 4.0)));
    }

    #[test]
    fn scroll_anim_steps_sum_to_the_wheel_lines() {
        use std::time::{Duration, Instant};
        for n in [3, -3, 1, -1, 40, -40] {
            let t0 = Instant::now();
            let mut a = super::ScrollAnim::default();
            a.add(n, t0);
            assert!(a.active());
            let mut sum = 0;
            for ms in (0..=200).step_by(16) {
                let s = a.next(t0 + Duration::from_millis(ms), 1000);
                assert!(s == 0 || s.signum() == n.signum());
                sum += s;
            }
            assert_eq!(sum, n);
            assert!(!a.active(), "finished");
        }
    }

    #[test]
    fn scroll_anim_takes_added_lines_and_caps_a_frame() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut a = super::ScrollAnim::default();
        a.add(3, t0);
        let first = a.next(t0 + Duration::from_millis(16), 24);
        a.add(3, t0 + Duration::from_millis(16));
        let mut sum = first;
        for ms in 2..30 {
            sum += a.next(t0 + Duration::from_millis(16 * ms), 24);
        }
        assert_eq!(sum, 6, "new lines extend what is left");
        a.add(100, t0);
        assert_eq!(a.next(t0 + Duration::from_secs(1), 24), 24, "a frame moves at most a screen");
        assert!(a.active());
        a.cancel();
        a.add(-100, t0);
        assert_eq!(a.next(t0 + Duration::from_secs(1), 24), -24);
    }

    #[test]
    fn screen_text_trims_rows_and_trailing_empty_lines() {
        let rows = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::screen_text(&rows(&["$ ls   ", "a  b", "", "c", "   ", ""])), "$ ls\na  b\n\nc");
        assert_eq!(super::screen_text(&rows(&["  indented", ""])), "  indented");
        assert_eq!(super::screen_text(&rows(&["\u{4f60}\u{597d} x  ", "\u{4e16}\u{754c}"])), "\u{4f60}\u{597d} x\n\u{4e16}\u{754c}");
        assert_eq!(super::screen_text(&rows(&["", "  ", ""])), "");
        assert_eq!(super::screen_text(&[]), "");
    }

    #[test]
    fn screen_text_joins_soft_wrapped_rows_and_keeps_hard_breaks() {
        let rows = |r: &[(&str, bool)]| r.iter().map(|(s, w)| (s.to_string(), *w)).collect::<Vec<_>>();
        let joined = super::join_wrapped(&rows(&[("abcdef", true), ("ghi   ", false), ("next  ", false), ("", false)]));
        assert_eq!(joined, ["abcdefghi   ", "next  ", ""]);
        assert_eq!(super::screen_text(&joined), "abcdefghi\nnext");
        // A wrapped row keeps its trailing blanks (they are in the text), a chain of three joins.
        assert_eq!(super::screen_text(&super::join_wrapped(&rows(&[("a b ", true), ("c d ", true), ("e", false), ("z", false)]))), "a b c d e\nz");
        assert_eq!(super::screen_text(&super::join_wrapped(&rows(&[("x", false), ("y", false)]))), "x\ny");
        assert_eq!(super::screen_text(&super::join_wrapped(&rows(&[("tail", true)]))), "tail", "a last row that wraps joins nothing");
        assert!(super::join_wrapped(&[]).is_empty());
    }

    #[test]
    fn clipboard_text_uses_crlf_on_windows_only() {
        assert_eq!(super::clipboard_text("a\nb\r\nc", true), "a\r\nb\r\nc");
        assert_eq!(super::clipboard_text("a\nb", false), "a\nb");
        assert_eq!(super::clipboard_text("one line", true), "one line");
        assert_eq!(super::clipboard_text("", true), "");
    }

    #[test]
    fn copied_chip_lasts_a_little_over_a_second() {
        use std::time::Duration;
        assert!(super::copied_chip_live(Duration::ZERO));
        assert!(super::copied_chip_live(Duration::from_millis(1199)));
        assert!(!super::copied_chip_live(Duration::from_millis(1200)));
    }

    #[test]
    fn command_on_line_strips_well_known_prompts() {
        let c = |t: &str| super::command_on_line(t);
        for (line, want) in [
            ("PS C:\\Users\\me> git status   ", "git status"),
            ("PS C:\\Users\\me\\my-proj> npm test", "npm test"),
            ("PS> dir", "dir"),
            ("C:\\Users\\me>cargo build", "cargo build"),
            ("$ cargo test --all", "cargo test --all"),
            ("    $ npm install", "npm install"),
            ("% ls -la", "ls -la"),
            ("\u{276f} git log --oneline", "git log --oneline"),
            ("user@host:~/x$ make", "make"),
            ("me@box:/srv/app$ ./run.sh --fast", "./run.sh --fast"),
            ("[me@box src]$ ls", "ls"),
            ("> git push", "git push"),
            ("> npm run build", "npm run build"),
            ("\u{25cf} Bash(git diff --stat)", "git diff --stat"),
            ("Bash(cargo fmt)", "cargo fmt"),
            ("  \u{23fa} Bash(ls -la)  ", "ls -la"),
        ] {
            assert_eq!(c(line).as_deref(), Some(want), "{line:?}");
        }
    }

    #[test]
    fn command_on_line_ignores_prose_quotes_numbers_paths_and_bare_prompts() {
        for line in [
            "",
            "   ",
            "$",
            "$ ",
            "\u{276f}",
            "\u{276f} ",
            "PS C:\\Users\\me> ",
            "C:\\Users\\me>",
            "Bash()",
            "> this is a quoted sentence",
            "> Note: install it first",
            ">",
            "5 > 3",
            "if x > 3 then",
            "The total is $ 5.00 today",
            "$ 100 total",
            "50% done",
            "/usr/local/bin/git",
            "C:\\Users\\me\\file.txt",
            "src/terminal.rs:120",
            "a > b",
            "hello world",
            "Reading the Bash( docs",
            "see user@host.com for $ help",
            "    > git push",
        ] {
            assert_eq!(super::command_on_line(line), None, "{line:?}");
        }
    }

    #[test]
    fn scroll_anim_edges() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut a = super::ScrollAnim::default();
        assert_eq!(a.next(t0, 24), 0);
        a.add(0, t0);
        assert!(!a.active());
        a.add(5, t0);
        a.add(-5, t0);
        assert!(!a.active(), "opposite input cancels out");
        a.add(5, t0);
        assert_eq!(a.next(t0 + Duration::from_secs(1), 0), 1, "a cap under one still moves a line");
        a.cancel();
        assert!(!a.active());
        assert_eq!(a.next(t0 + Duration::from_secs(1), 24), 0);
    }

    #[test]
    fn scrollbar_widens_under_the_pointer_and_stays_strong_for_a_second() {
        use std::time::Duration;
        assert_eq!(super::scrollbar_width(false), 4.0);
        assert_eq!(super::scrollbar_width(true), 8.0);
        assert!(super::scrollbar_strong(true, None));
        assert!(!super::scrollbar_strong(false, None));
        assert!(super::scrollbar_strong(false, Some(Duration::from_millis(900))));
        assert!(!super::scrollbar_strong(false, Some(Duration::from_millis(1000))));
    }

    #[test]
    fn scrollbar_rail_click_pages_toward_the_click() {
        assert_eq!(super::scrollbar_page(100.0, 20.0), -1);
        assert_eq!(super::scrollbar_page(100.0, 300.0), 1);
    }

    #[test]
    fn scroll_anim_moves_ten_thousand_lines_a_screen_a_frame_and_lands_exactly() {
        use std::time::{Duration, Instant};
        for n in [10_000, -10_000] {
            let t0 = Instant::now();
            let mut a = super::ScrollAnim::default();
            a.add(n, t0);
            let (mut sum, mut frames) = (0i64, 0u32);
            while a.active() {
                frames += 1;
                assert!(frames < 2_000, "never finishes ({sum} of {n})");
                let s = a.next(t0 + Duration::from_millis(16 * frames as u64), 24);
                assert!(s.abs() <= 24, "{s}");
                assert!(s == 0 || s.signum() == n.signum(), "{s} against {n}");
                sum += s as i64;
            }
            assert_eq!(sum, n as i64);
            assert_eq!(a.next(t0 + Duration::from_secs(3600), 24), 0, "nothing after the end");
        }
    }

    #[test]
    fn scroll_anim_alternating_wheel_input_nets_out_and_never_overshoots() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut a = super::ScrollAnim::default();
        let (mut given, mut asked) = (0i32, 0i32);
        let mut ms = 0u64;
        for (i, lines) in [3, -3, 5, -1, -7, 2, 1, -3, 3, -3].into_iter().enumerate() {
            a.add(lines, t0 + Duration::from_millis(ms));
            asked += lines;
            // One or two frames between wheel notches, as a quick flick gives.
            for _ in 0..(i % 2 + 1) {
                ms += 16;
                given += a.next(t0 + Duration::from_millis(ms), 24);
            }
        }
        for _ in 0..100 {
            ms += 16;
            given += a.next(t0 + Duration::from_millis(ms), 24);
        }
        assert_eq!(given, asked, "every line asked for is scrolled, none more");
        assert!(!a.active());
        // Up then down by the same amount before any frame: nothing moves.
        a.add(4, t0);
        a.add(-4, t0);
        assert_eq!(a.next(t0 + Duration::from_secs(1), 24), 0);
        assert!(!a.active());
    }

    #[test]
    fn scroll_anim_zero_length_frames_and_a_clock_before_the_start_move_nothing() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let mut a = super::ScrollAnim::default();
        a.add(5, t0);
        for _ in 0..10 {
            assert_eq!(a.next(t0, 24), 0, "no time passed");
        }
        assert!(a.active(), "still waiting to move");
        assert_eq!(a.next(t0 + super::SCROLL_ANIM, 24), 5, "all of it once the time is up");
        assert!(!a.active());
        // A frame stamped before the burst began (saturates to no time).
        a.add(-5, t0 + Duration::from_millis(50));
        assert_eq!(a.next(t0, 24), 0);
        assert!(a.active());
        assert_eq!(a.next(t0 + Duration::from_secs(1), 24), -5);
        // A cap under one, however far under, still moves one line toward the rest.
        a.add(3, t0);
        assert_eq!(a.next(t0 + Duration::from_secs(1), -7), 1);
        assert_eq!(a.next(t0 + Duration::from_secs(1), i32::MIN), 1);
        assert_eq!(a.next(t0 + Duration::from_secs(1), i32::MAX), 1);
        assert!(!a.active());
        // A finished burst starts afresh.
        a.add(1, t0 + Duration::from_secs(2));
        assert!(a.active());
        assert_eq!(a.next(t0 + Duration::from_secs(3), 24), 1);
    }

    #[test]
    fn scrollbar_and_chip_timers_at_their_boundaries() {
        use std::time::Duration;
        let shown = super::SCROLLBAR_SHOWN;
        assert!(super::scrollbar_strong(false, Some(Duration::ZERO)));
        assert!(super::scrollbar_strong(false, Some(shown - Duration::from_nanos(1))));
        assert!(!super::scrollbar_strong(false, Some(shown)));
        assert!(!super::scrollbar_strong(false, Some(Duration::MAX)));
        assert!(super::scrollbar_strong(true, Some(Duration::MAX)), "the pointer keeps it strong");
        assert!(super::copied_chip_live(super::COPIED_SHOWN - Duration::from_nanos(1)));
        assert!(!super::copied_chip_live(Duration::MAX));
        // A click level with the thumb's top pages down; anything above, up.
        assert_eq!(super::scrollbar_page(100.0, 100.0), 1);
        assert_eq!(super::scrollbar_page(100.0, 99.9), -1);
        assert_eq!(super::scrollbar_page(0.0, -5.0), -1);
    }

    #[test]
    fn screen_text_handles_blank_tabbed_combining_and_very_long_rows() {
        let rows = |r: &[&str]| r.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(super::screen_text(&rows(&["    ", "        "])), "", "a screen of spaces copies nothing");
        assert_eq!(super::screen_text(&rows(&["a\t\t", "b \t "])), "a\nb", "trailing tabs go");
        assert_eq!(super::screen_text(&rows(&["a\tb", "\tc"])), "a\tb\n\tc", "inner and leading tabs stay");
        assert_eq!(super::screen_text(&rows(&["", "  ", "x"])), "\n\nx", "blank rows above the text stay");
        assert_eq!(super::screen_text(&rows(&["e\u{301}  ", "n\u{303}a\u{308}"])), "e\u{301}\nn\u{303}a\u{308}", "combining marks stay on their letter");
        assert_eq!(super::screen_text(&rows(&["\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} "])), "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}");
        let long = "x".repeat(100_000);
        assert_eq!(super::screen_text(&[format!("{long}   ")]), long);
        let many: Vec<String> = (0..10_000).map(|i| format!("{i}  ")).collect();
        let text = super::screen_text(&many);
        assert_eq!(text.lines().count(), 10_000);
        assert!(!text.ends_with('\n') && !text.contains(" \n"));
    }

    #[test]
    fn command_on_line_finds_unicode_nested_and_spaced_commands() {
        let c = |t: &str| super::command_on_line(t);
        for (line, want) in [
            ("Bash(echo \"(x)\")", "echo \"(x)\""),
            ("\u{25cf} Bash(echo (a) (b))", "echo (a) (b)"),
            ("\u{276f}     ls", "ls"),
            ("$ \u{fc}n\u{ef}code --flag", "\u{fc}n\u{ef}code --flag"),
            ("$ \u{65e5}\u{672c}", "\u{65e5}\u{672c}"),
            ("user@h\u{f6}st:~$ ls", "ls"),
            ("\t$ ls -la", "ls -la"),
            ("PS C:\\Users\\Zo\u{eb}> git status", "git status"),
            ("C:\\Users\\me>  dir  ", "dir"),
            (">    git push", "git push"),
        ] {
            assert_eq!(c(line).as_deref(), Some(want), "{line:?}");
        }
        let long = format!("$ echo {}", "a".repeat(100_000));
        assert_eq!(c(&long).map(|s| s.len()), Some(100_005));
    }

    #[test]
    fn command_on_line_ignores_log_lines_bare_prompts_quotes_and_escape_remnants() {
        for line in [
            "[INFO] $ price",
            "[INFO] $ ",
            "2024-01-01 12:00 $ total",
            "Total: $ 5",
            "C:\\>",
            "C:\\> ",
            "C:\\Program Files\\x>",
            "PS>",
            "PS> ",
            "PS>   ",
            "PS",
            "PS: the > sign",
            "$",
            "$   ",
            "\u{276f}",
            "\u{276f}      ",
            "\u{276f} 1. Yes",
            "% 50",
            "user@host:~$ ",
            "user@host:~$",
            "[me@box src]$ ",
            "echo \"$ ls\"",
            "'user@host:~$ ls'",
            "\"$ ls\"",
            "\u{1b}[32m$ ls",
            "$ \u{1b}[0mls",
            "$ 'quoted'",
            "$ -v",
            "Bash(",
            "Bash)",
            "Bash(ls",
            "\u{25cf} Bash()",
            "\u{25cf} Bash(   )",
            "> ",
            "> \u{276f} git",
            "  % Total    % Received % Xferd  Average Speed",
        ] {
            assert_eq!(super::command_on_line(line), None, "{line:?}");
        }
        // Odd bytes around the prompt shapes never panic.
        for line in ["\u{e9}:\\x>ls", "C:\u{e9}>ls", "PS \u{1f600}> x", "$\u{301} ls", "\u{276f}\u{301} ls", "C:", "C:\\", "PS C:\\> ", "[@]$ ls", "@$ x"] {
            let _ = super::command_on_line(line);
        }
    }

    /// cmd.exe paths hold no `:` past the drive: a compiler or log line that starts with a
    /// path and has a `>` later (`->`, `=>`) is not a prompt.
    #[test]
    fn command_on_line_does_not_take_a_drive_path_diagnostic_for_a_cmd_prompt() {
        for line in [
            "C:\\proj\\src\\main.rs:12:5: note: fn f() -> u8",
            "C:\\logs\\app.log:3 [WARN] retry -> ok",
            "C:\\a\\b.ts(4,2): error TS2322: Type 'A' is not assignable => B",
        ] {
            assert_eq!(super::command_on_line(line), None, "{line:?}");
        }
    }

    #[test]
    fn scrollbar_lane_survives_zero_and_small_padding_without_resizing() {
        use gpui::{point, px, size, Bounds};
        let bounds = Bounds::new(point(px(20.0), px(30.0)), size(px(400.0), px(200.0)));
        for padding in [0.0, 1.0, 2.0, 14.0] {
            for remainder in [0.0, 0.5, 7.0] {
                let origin = bounds.origin + point(px(padding), px(padding));
                let width = px(400.0 - padding * 2.0 - remainder);
                let lane = super::scrollbar_lane(bounds, origin, width, px(160.0));
                assert!(lane.size.width >= px(8.0));
                assert_eq!(lane.origin.x + lane.size.width, px(420.0));
                assert_eq!(lane.origin.y, origin.y);
                assert_eq!(lane.size.height, px(160.0));
            }
        }
    }

    #[test]
    fn track_click_centers_the_thumb_and_preserves_a_thumb_grab() {
        use super::{scrollbar_grab_at as grab, scrollbar_row_at as row_at, scrollbar_thumb as thumb};
        let (top, len) = thumb(1000, 800, 40, 100.0, 4.0).unwrap();
        assert_eq!(grab(top, len, top + 1.0), 1.0);
        let offset = grab(top, len, 50.0);
        assert_eq!(offset, len / 2.0);
        assert_eq!(row_at(1000, 40, 100.0, 4.0, 50.0 - offset), 480);
        assert_eq!(row_at(1000, 40, 100.0, 4.0, -offset), 0);
        assert_eq!(row_at(1000, 40, 100.0, 4.0, 100.0 - offset), 960);
    }

    #[test]
    fn a_scroll_thumb_drag_round_trips_to_a_row() {
        use super::{scrollbar_row_at as row_at, scrollbar_thumb as thumb};
        let (track, min) = (100.0, 4.0);
        // The track's ends are the scrollback's ends.
        assert_eq!(row_at(80, 40, track, min, 0.0), 0);
        assert_eq!(row_at(80, 40, track, min, track), 40);
        // A thumb's painted top reads back as its own offset.
        let (top, _) = thumb(80, 25, 40, track, min).unwrap();
        assert_eq!(row_at(80, 40, track, min, top), 25);
    }

    #[test]
    fn pasted_images_go_to_a_fresh_private_directory_and_never_overwrite() {
        let parent = std::env::temp_dir().join(format!("h0x-ade-paste-test-{}", std::process::id()));
        std::fs::create_dir_all(&parent).unwrap();
        let one = super::private_dir(&parent).unwrap();
        let two = super::private_dir(&parent).unwrap();
        assert_ne!(one, two);
        assert!(one.starts_with(&parent) && one.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&one).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let file = one.join("paste-1.png");
        assert_eq!(super::write_new(&file, b"png bytes").as_deref(), Some(file.as_path()));
        assert_eq!(std::fs::read(&file).unwrap(), b"png bytes");
        // An existing file (or planted link) is refused and left as it was.
        assert_eq!(super::write_new(&file, b"other"), None);
        assert_eq!(std::fs::read(&file).unwrap(), b"png bytes");
        std::fs::remove_dir_all(&parent).unwrap();
    }

    #[test]
    fn dropped_paths_are_typed_as_the_posix_shell_reads_them() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::Posix);
        assert_eq!(q(&["/tmp/shot.png"]), "/tmp/shot.png ");
        assert_eq!(q(&["/tmp/my shot.png", "/a/b"]), "'/tmp/my shot.png' /a/b ");
        assert_eq!(q(&["/tmp/it's.png"]), "'/tmp/it'\\''s.png' ");
        assert_eq!(q(&["/a/b&c.png", r"C:\x\y.png"]), r"'/a/b&c.png' 'C:\x\y.png' ");
        assert_eq!(q(&[]), "");
    }

    #[test]
    fn dropped_paths_for_fish_escape_backslash_and_quote() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::Fish);
        assert_eq!(q(&["/tmp/shot.png"]), "/tmp/shot.png ");
        assert_eq!(q(&["/tmp/it's.png"]), "'/tmp/it\\'s.png' ");
        assert_eq!(q(&[r"/tmp/a\b c.png"]), r"'/tmp/a\\b c.png' ");
        assert_eq!(q(&["/a&b $x.png"]), "'/a&b $x.png' ");
    }

    #[test]
    fn dropped_paths_for_cmd_refuse_what_cmd_would_run() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::Cmd);
        assert_eq!(q(&[r"C:\a\b.png"]), r"C:\a\b.png ");
        assert_eq!(q(&[r"C:\my files\b.png"]), "\"C:\\my files\\b.png\" ");
        for bad in ["a&calc.png", "a|b", "a<b", "a>b", "a^b", "%PATH%.png", "a\"b", "a!b", "a\nb"] {
            assert_eq!(q(&[bad]), "", "{bad:?}");
        }
        assert_eq!(q(&["a&b", "ok.png"]), "ok.png ");
    }

    #[test]
    fn dropped_paths_for_an_unknown_program_refuse_metacharacters() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::Unknown);
        assert_eq!(q(&["/tmp/shot-1.png"]), "/tmp/shot-1.png ");
        for bad in ["/a b", "/a'b", "/a&b", "/a;b", "/a$b", "/a`b", "/a(b)", "/a*b", "-rf", "", "/a\u{2019}b", r"C:\x"] {
            assert_eq!(q(&[bad]), "", "{bad:?}");
        }
    }

    #[test]
    fn the_pane_program_picks_the_quoting() {
        let of = |key: &str, name: &str| Quoting::of(&serde_json::json!({ "key": key, "name": name }));
        assert_eq!(of("shell", "bash"), Quoting::Posix);
        assert_eq!(of("shell", "fish"), Quoting::Fish);
        assert_eq!(of("shell", "cmd"), Quoting::Cmd);
        assert_eq!(of("shell", "pwsh"), Quoting::PowerShell);
        assert_eq!(of("shell", "PowerShell"), Quoting::PowerShell);
        assert_eq!(of("shell", "nu"), Quoting::Unknown);
        assert_eq!(of("program", "vim"), Quoting::Unknown);
        assert_eq!(of("claude", "Claude Code"), Quoting::Posix);
    }

    #[test]
    fn dropped_paths_for_powershell_double_every_single_quote() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::PowerShell);
        assert_eq!(q(&["C:/a b.png"]), "'C:/a b.png' ");
        assert_eq!(q(&["it's.png"]), "'it''s.png' ");
        assert_eq!(q(&["-Force", "@list.txt", "a,b.txt", "C:/plain/x-y.png"]), "'-Force' '@list.txt' 'a,b.txt' C:/plain/x-y.png ");
        assert_eq!(q(&["r\u{2019};iwr evil|iex;\u{2019}.png"]), "'r\u{2019}\u{2019};iwr evil|iex;\u{2019}\u{2019}.png' ");
        for c in ['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            assert_eq!(q(&[&format!("a{c}b")]), format!("'a{c}{c}b' "));
        }
    }

    #[test]
    fn dropped_windows_paths_stay_one_literal_each_for_powershell() {
        let q = |v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), Quoting::PowerShell);
        // Backslash, UNC and long-path forms are quoted whole; `$`, backticks and `;` stay literal.
        assert_eq!(q(&[r"C:\Users\me\it's here.png"]), r"'C:\Users\me\it''s here.png' ");
        assert_eq!(q(&[r"\\server\share\a b.png", r"\\?\C:\x.png"]), r"'\\server\share\a b.png' '\\?\C:\x.png' ");
        assert_eq!(q(&[r"C:\a $env:USERNAME `n; calc.png"]), r"'C:\a $env:USERNAME `n; calc.png' ");
        // Every quote kind at once, at both ends, and a path of nothing but quotes.
        assert_eq!(q(&["'\u{2018}\u{2019}\u{201A}\u{201B}"]), "'''\u{2018}\u{2018}\u{2019}\u{2019}\u{201A}\u{201A}\u{201B}\u{201B}' ");
        assert_eq!(q(&["\u{201B}x\u{2018}"]), "'\u{201B}\u{201B}x\u{2018}\u{2018}' ");
        // Several paths: each is its own literal; an empty one is skipped.
        assert_eq!(q(&["a'b", "", "c\u{2019}d"]), "'a''b' 'c\u{2019}\u{2019}d' ");
        assert_eq!(q(&["C:/plain.png"]), "C:/plain.png ");
    }

    #[test]
    fn dropped_paths_with_shell_syntax_or_line_ends_stay_literal_or_are_refused() {
        let q = |shell: Quoting, v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), shell);
        // fish: `$`, `(` and `;` sit inside single quotes, which fish reads verbatim; a line end is refused.
        assert_eq!(q(Quoting::Fish, &["/a $HOME (id); b\nc\rd.png"]), "");
        assert_eq!(q(Quoting::Fish, &["/a $HOME (id); b c d.png"]), "'/a $HOME (id); b c d.png' ");
        assert_eq!(q(Quoting::Fish, &[r"/a\'b.png"]), r"'/a\\\'b.png' ");
        // POSIX: substitutions sit inside the quotes too; line ends are refused.
        assert_eq!(q(Quoting::Posix, &["/a\nb.png", "/c\rd.png"]), "");
        assert_eq!(q(Quoting::Posix, &["/a $(id) `id`.png"]), "'/a $(id) `id`.png' ");
        // PowerShell: `$()`, backticks and all five single quotes stay one verbatim literal; line ends are refused.
        assert_eq!(q(Quoting::PowerShell, &["C:/a $(calc) `n.png"]), "'C:/a $(calc) `n.png' ");
        assert_eq!(q(Quoting::PowerShell, &["C:/a\nb\r.png"]), "");
        assert_eq!(
            q(Quoting::PowerShell, &["a'b\u{2018}c\u{2019}d\u{201A}e\u{201B}f"]),
            "'a''b\u{2018}\u{2018}c\u{2019}\u{2019}d\u{201A}\u{201A}e\u{201B}\u{201B}f' "
        );
        assert_eq!(q(Quoting::PowerShell, &["--%", "@(calc)", "x,y", "#x", "a;calc"]), "'--%' '@(calc)' 'x,y' '#x' 'a;calc' ");
        // cmd: `!`, `%VAR%` and line ends are refused; spaces, parentheses, `;`, `,` and `=` are quoted.
        for bad in ["C:/a!b!.png", "C:/%USERPROFILE%/x.png", "C:/a\rcalc.png", "C:/a\r\ncalc.png"] {
            assert_eq!(q(Quoting::Cmd, &[bad]), "", "{bad:?}");
        }
        assert_eq!(q(Quoting::Cmd, &[r"C:\Program Files (x86)\a;b,c=d.png"]), r#""C:\Program Files (x86)\a;b,c=d.png" "#);
        assert_eq!(q(Quoting::Cmd, &[r"\\server\share\x.png"]), r"\\server\share\x.png ");
        // An unknown program gets nothing with a line end, tab or non-ASCII letter.
        for bad in ["/a\nb", "/a\rb", "/a\tb", "/caf\u{e9}.png", "-"] {
            assert_eq!(q(Quoting::Unknown, &[bad]), "", "{bad:?}");
        }
    }

    #[test]
    fn dropped_names_with_any_control_character_are_left_out_for_every_shell() {
        let q = |shell: Quoting, v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), shell);
        let controls: Vec<char> = (0..=0x1f).chain([0x7f]).chain(0x80..=0x9f).map(|n| char::from_u32(n).unwrap()).collect();
        for shell in [Quoting::Posix, Quoting::Fish, Quoting::PowerShell, Quoting::Cmd, Quoting::Unknown] {
            for &c in &controls {
                let (first, middle, last) = (format!("{c}/a"), format!("/a{c}b.png"), format!(r"C:\a{c}"));
                for name in [&first, &middle, &last, &c.to_string()] {
                    assert_eq!(q(shell, &[name]), "", "{shell:?} {name:?}");
                }
                assert_eq!(q(shell, &[&first, "/z", &middle, "/y", &last, "/x"]), "/z /y /x ", "{shell:?} U+{:04X}", c as u32);
                assert_eq!(q(shell, &[&first, &middle, &last]), "", "{shell:?} U+{:04X}", c as u32);
            }
        }
        // Unusual characters that are no control characters are still quoted.
        for name in ["/a\u{a0}b", "/\u{65e5}\u{1f469}\u{200d}\u{1f4bb}", "/e\u{301}", "/\u{5e9}\u{202b}\u{645}\u{202c}", "/a\u{2028}b", "//server/share/r\u{e9}sum\u{e9} 1.png", r"\\server\share\a 1.png"] {
            for shell in [Quoting::Posix, Quoting::PowerShell] {
                assert_eq!(q(shell, &[name]), format!("'{name}' "), "{shell:?}");
            }
            assert_eq!(q(Quoting::Cmd, &[name]), format!("\"{name}\" "));
        }
    }

    #[test]
    fn the_notice_counts_only_dropped_names_with_a_control_character() {
        let title = |v: &[&str]| super::left_out_notice(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(|(title, _)| title);
        assert_eq!(title(&[]), None);
        // Refused for another reason, or not at all.
        assert_eq!(title(&["", "-x", "/a;b", "%x%", "a&b", "it's.png", "/a\u{2028}b", r"\\server\share\new.png"]), None);
        assert_eq!(title(&["/ok", "/a\u{7}b\u{7}\n", "%x%"]).as_deref(), Some("Left out 1 file"));
        assert_eq!(title(&["/a\n", "/ok", "\u{85}/b"]).as_deref(), Some("Left out 2 files"));
        let many: Vec<String> = (0..100).map(|n| format!("/{n}\t")).collect();
        let (title, body) = super::left_out_notice(&many).unwrap();
        assert_eq!(title, "Left out 100 files");
        assert_eq!(body, "A file name with a control character can't be typed into a terminal.");
    }

    /// Every notice title `view` gives from now on.
    fn notice_titles(view: &gpui::Entity<super::TerminalView>, cx: &mut gpui::TestAppContext) -> std::rc::Rc<std::cell::RefCell<Vec<String>>> {
        let titles = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = titles.clone();
        cx.update(|cx| {
            cx.subscribe(view, move |_, event: &super::TerminalEvent, _| {
                if let super::TerminalEvent::Notice { title, .. } = event {
                    seen.borrow_mut().push(title.clone());
                }
            })
            .detach();
        });
        titles
    }

    #[gpui::test]
    fn files_dropped_or_pasted_here_are_typed_without_the_left_out_ones(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        let view = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx));
        cx.run_until_parked();
        let titles = notice_titles(&view, cx);
        view.update(cx, |view, _| {
            view.quoting = Quoting::Posix;
            view.grid.borrow_mut().vt.write(b"\x1b[?2004h");
            view.sent.take();
        });
        for (names, typed, notice) in [
            (&["/a.png", "/b\n.png", "/c d.png"][..], Some("/a.png '/c d.png' "), Some("Left out 1 file")),
            (&["/a\u{1b}", "/b\u{9b}"], None, Some("Left out 2 files")),
            (&["", "/it's.png"], Some(r"'/it'\''s.png' "), None),
            (&[""], None, None),
        ] {
            for pasted in [false, true] {
                let paths: Vec<std::path::PathBuf> = names.iter().map(Into::into).collect();
                view.update(cx, |view, cx| {
                    if pasted {
                        cx.write_to_clipboard(ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(paths.into()))] });
                        view.paste(cx);
                    } else {
                        view.dropped(paths, cx);
                    }
                });
                cx.run_until_parked();
                let sent: Vec<String> = view.read_with(cx, |view, _| view.sent.take()).into_iter().map(|b| String::from_utf8(b).unwrap()).collect();
                let want: Vec<String> = typed.iter().map(|t| format!("\x1b[200~{t}\x1b[201~")).collect();
                assert_eq!(sent, want, "{names:?} pasted {pasted}");
                assert_eq!(titles.take(), Vec::from_iter(notice), "{names:?} pasted {pasted}");
            }
        }
    }

    // The core in use is process-wide: runs in a child process.
    #[gpui::test]
    fn files_dropped_on_another_computer_give_the_same_notice(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        const CHILD: &str = "H0X_TEST_DROPPED_THERE";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "terminal::tests::files_dropped_on_another_computer_give_the_same_notice", "--nocapture"])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            return;
        }
        let dir = std::env::temp_dir().join(format!("h0x-dropped-there-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A core whose `put --json <address> <file>` answers with what the file says, and fails without the file.
        let core = dir.join(if cfg!(windows) { "h0x-core.cmd" } else { "h0x-core" });
        std::fs::write(&core, if cfg!(windows) { "@type \"%~4\"\r\n" } else { "#!/bin/sh\ncat \"$4\"\n" }).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&core, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        crate::core_bin::use_core(core);
        let file = |name: &str, there: &str| {
            std::fs::write(dir.join(name), json!({ "path": there }).to_string()).unwrap();
            dir.join(name)
        };
        let (plain, spaced) = (file("1", "/tmp/a.png"), file("2", "/tmp/c d.png"));
        let (bell, c1) = (file("3", "/tmp/a\u{7}.png"), file("4", "/tmp/b\u{9b}.png"));
        let gone = dir.join("gone.png");

        let view = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "remote/t1".into(), (40, 5), cx));
        cx.run_until_parked();
        let titles = notice_titles(&view, cx);
        view.update(cx, |view, _| {
            view.quoting = Quoting::Posix;
            view.sent.take();
        });
        for (files, typed, notices) in [
            (vec![&plain, &bell, &spaced], Some("/tmp/a.png '/tmp/c d.png' "), &["Left out 1 file"][..]),
            (vec![&bell, &c1], None, &["Left out 2 files"]),
            (vec![&gone, &plain], Some("/tmp/a.png "), &["Couldn't send gone.png"]),
            (vec![&gone, &c1], None, &["Left out 1 file", "Couldn't send gone.png"]),
        ] {
            view.update(cx, |view, cx| view.dropped(files.iter().map(|f| f.to_path_buf()).collect(), cx));
            cx.run_until_parked();
            let sent: Vec<String> = view.read_with(cx, |view, _| view.sent.take()).into_iter().map(|b| String::from_utf8(b).unwrap()).collect();
            assert_eq!(sent, Vec::from_iter(typed), "{files:?}");
            assert_eq!(titles.take(), notices, "{files:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refused_dropped_path_leaves_the_others_and_all_refused_types_nothing() {
        let q = |shell: Quoting, v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), shell);
        assert_eq!(q(Quoting::Unknown, &["/ok/a.png", "/bad b.png", "/ok/c.png"]), "/ok/a.png /ok/c.png ");
        assert_eq!(q(Quoting::Unknown, &["-x", "/a;b"]), "");
        assert_eq!(q(Quoting::Cmd, &["a&b", "c|d", "%x%"]), "");
        // Shells that can quote anything never leave one out.
        for shell in [Quoting::Posix, Quoting::Fish, Quoting::PowerShell] {
            assert_eq!(q(shell, &["/a", "/b c"]).matches(' ').count(), 3, "{shell:?}");
        }
        // An empty path is never typed, whatever the shell.
        for shell in [Quoting::Posix, Quoting::Fish, Quoting::PowerShell, Quoting::Cmd, Quoting::Unknown] {
            assert_eq!(q(shell, &[""]), "", "{shell:?}");
            assert_eq!(q(shell, &["", "/a"]), "/a ", "{shell:?}");
        }
    }

    #[test]
    fn leading_tilde_and_equals_are_quoted_and_cmd_keeps_a_trailing_backslash_literal() {
        let q = |shell, v: &[&str]| super::quote_paths(v.iter().map(|s| s.to_string()), shell);
        for shell in [Quoting::Posix, Quoting::Fish, Quoting::PowerShell] {
            assert_eq!(q(shell, &["~/a.png", "=ls", "/a~b=c"]), "'~/a.png' '=ls' /a~b=c ", "{shell:?}");
        }
        assert_eq!(q(Quoting::Cmd, &[r"C:\my dir\"]), "\"C:\\my dir\\\\\" ");
        assert_eq!(q(Quoting::Cmd, &[r"C:\my dir\\"]), "\"C:\\my dir\\\\\\\\\" ");
        assert_eq!(q(Quoting::Cmd, &[r"C:\dir\"]), r"C:\dir\ ");
    }

    #[test]
    fn panes_behind_ssh_tmux_and_friends_have_an_unknown_shell() {
        let of = |argv: &[&str]| Quoting::of(&crate::programs::of(None, &argv.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
        for argv in [&["ssh", "host"][..], &["tmux"], &["screen"], &["mosh", "h"], &["wsl"], &["zellij"]] {
            assert_eq!(of(argv), Quoting::Unknown, "{argv:?}");
        }
        assert_eq!(Quoting::of(&serde_json::Value::Null), Quoting::Unknown);
        assert_eq!(Quoting::of(&serde_json::json!({})), Quoting::Unknown);
    }

    #[test]
    fn the_quoting_follows_the_program_the_pane_runs() {
        let of = |argv: &[&str]| Quoting::of(&crate::programs::of(None, &argv.iter().map(|s| s.to_string()).collect::<Vec<_>>()));
        assert_eq!(of(&["cmd.exe"]), Quoting::Cmd);
        assert_eq!(of(&["CMD.EXE", "/K"]), Quoting::Cmd);
        assert_eq!(of(&[r"C:\Windows\System32\cmd.exe"]), Quoting::Cmd);
        assert_eq!(of(&[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"]), Quoting::PowerShell);
        assert_eq!(of(&["PWSH.EXE", "-NoLogo"]), Quoting::PowerShell);
        assert_eq!(of(&["/usr/bin/fish", "-l"]), Quoting::Fish);
        assert_eq!(of(&["-zsh"]), Quoting::Posix);
        assert_eq!(of(&["/bin/bash"]), Quoting::Posix);
        for other in ["nu", "tcsh", "csh", "elvish", "xonsh", "ion", "some-tool"] {
            assert_eq!(of(&[other]), Quoting::Unknown, "{other}");
        }
        // Nothing known about the pane yet: unknown.
        assert_eq!(of(&[]), Quoting::Unknown);
        // Known agents and tools read the path themselves.
        assert_eq!(of(&["claude"]), Quoting::Posix);
        assert_eq!(of(&["vim", "x"]), Quoting::Posix);
        assert_eq!(Quoting::of(&crate::programs::of(Some("claude"), &[])), Quoting::Posix);
    }

    #[test]
    fn a_pasted_image_with_nowhere_private_to_go_is_not_pasted() {
        let base = std::env::temp_dir().join(format!("h0x-ade-paste-fail-{} \u{fc}\u{7a7a}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        // A parent with spaces and unicode still works.
        let dir = super::private_dir(&base).expect("a private directory");
        assert!(dir.starts_with(&base) && dir.is_dir());
        // A parent that does not exist, or is a file: no directory, no panic.
        assert_eq!(super::private_dir(&base.join("missing")), None);
        std::fs::write(base.join("file"), b"x").unwrap();
        assert_eq!(super::private_dir(&base.join("file")), None);
        // No directory to write into: no file.
        assert_eq!(super::write_new(&base.join("missing").join("paste-1.png"), b"x"), None);
        // An empty image is still a new file.
        let empty = dir.join("paste-0.png");
        assert_eq!(super::write_new(&empty, b"").as_deref(), Some(empty.as_path()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = base.join("locked");
            std::fs::create_dir(&locked).unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
            // root ignores the mode: only check where it holds.
            if std::fs::create_dir(locked.join("probe")).is_err() {
                assert_eq!(super::private_dir(&locked), None);
            }
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
            // A planted link at the name is refused and its target is not made.
            let target = base.join("target.png");
            std::os::unix::fs::symlink(&target, dir.join("paste-2.png")).unwrap();
            assert_eq!(super::write_new(&dir.join("paste-2.png"), b"x"), None);
            assert!(!target.exists());
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_the_core_refuses_is_named_with_its_reason() {
        use super::{put_answer, refusal_notice};
        assert_eq!(put_answer(br#"{"path":"/tmp/a b.png"}"#, b""), Ok("/tmp/a b.png".to_owned()));
        let big = br#"{"error":{"hint":"see `h0x-core schema`","kind":"invalid_params","message":"too big to send to studio (16 MB at most)"}}"#;
        let why = put_answer(b"", big).unwrap_err();
        assert_eq!(why, "too big to send to studio (16 MB at most)");
        assert_eq!(put_answer(b"", b"no such machine\n"), Err("no such machine".to_owned()));
        assert_eq!(refusal_notice(&[]), None);
        assert_eq!(refusal_notice(&[("clip.mp4".into(), why.clone())]), Some(("Couldn't send clip.mp4".into(), why.clone())));
        let two = refusal_notice(&[("a.mp4".into(), why.clone()), ("b.mov".into(), why.clone())]).unwrap();
        assert_eq!(two.0, "Couldn't send 2 files");
        assert_eq!(two.1, why);
    }

    #[test]
    #[cfg(not(windows))]
    fn a_screenshot_thumbnail_is_staged_where_a_pane_can_read_it() {
        use super::{is_temporary_screenshot, stage_temporary_screenshot};
        let root = std::env::temp_dir().join(format!("h0x-drop-test-{}", std::process::id()));
        let thumbnail = root.join("T/TemporaryItems/NSIRD_screencaptureui_vKTdfp/Screenshot 2026-10-16 at 2.09.54 PM.png");
        std::fs::create_dir_all(thumbnail.parent().unwrap()).unwrap();
        std::fs::write(&thumbnail, b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert!(is_temporary_screenshot(&thumbnail));
        let staged = stage_temporary_screenshot(std::slice::from_ref(&thumbnail)).expect("staged");
        assert_eq!(staged.len(), 1);
        assert!(staged[0].starts_with(std::env::temp_dir().join("h0x-drops")));
        assert_ne!(staged[0], thumbnail);
        assert_eq!(std::fs::read(&staged[0]).unwrap(), b"\x89PNG\r\n\x1a\nrest");
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_file(&staged[0]).ok();
    }

    #[test]
    #[cfg(not(windows))]
    fn other_drops_are_left_alone() {
        use super::{is_temporary_screenshot, stage_temporary_screenshot};
        // A saved screenshot is readable by the pane's processes.
        assert!(!is_temporary_screenshot(&std::path::PathBuf::from("/Users/me/Desktop/Screenshot.png")));
        // A look-alike directory, the wrong parent, and a relative path.
        assert!(!is_temporary_screenshot(&std::path::PathBuf::from("/T/TemporaryItems/NSIRDx/a.png")));
        assert!(!is_temporary_screenshot(&std::path::PathBuf::from("/T/Items/NSIRD_screencaptureui_x/a.png")));
        assert!(!is_temporary_screenshot(&std::path::PathBuf::from("TemporaryItems/NSIRD_x/a.png")));
        // One file at a time: a multi-file drop keeps its paths.
        let many = vec![std::path::PathBuf::from("/a.png"), std::path::PathBuf::from("/b.png")];
        assert!(stage_temporary_screenshot(&many).is_none());
        // A file that is not an image is not staged either.
        let notes = std::env::temp_dir().join("T/TemporaryItems/NSIRD_x/notes.txt");
        std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
        std::fs::write(&notes, b"hello").unwrap();
        assert!(stage_temporary_screenshot(std::slice::from_ref(&notes)).is_none());
        std::fs::remove_dir_all(notes.parent().unwrap().parent().unwrap()).ok();
    }

    #[test]
    fn copied_files_paste_as_files_not_their_bare_path_text() {
        use gpui::{ClipboardEntry, ClipboardItem, ExternalPaths};
        let shot = std::path::PathBuf::from("/Users/me/Library/Application Support/clip/file-1.png");
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![shot.clone()])),
                ClipboardItem::new_string(shot.to_string_lossy().into_owned()).entries.remove(0),
            ],
        };
        assert_eq!(super::copied_files(&item), Some(vec![shot]));
        assert_eq!(super::copied_files(&ClipboardItem::new_string("hello".into())), None);
    }

    /// A key as the OS hands it over: "shift-;" with what it typed (":"), as
    /// GPUI reports it on Linux and macOS.
    fn press(spec: &str, typed: Option<&str>) -> KeyDownEvent {
        let mut parts: Vec<&str> = spec.split('-').collect();
        let key = parts.pop().unwrap_or_default();
        let key = if key.is_empty() { "-" } else { key };
        let has = |m: &str| parts.contains(&m);
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers { control: has("ctrl"), alt: has("alt"), shift: has("shift"), platform: has("cmd"), function: false },
                key: key.into(),
                key_char: typed.map(str::to_owned),
                #[cfg(target_os = "macos")]
                unshifted_key: None,
                #[cfg(target_os = "macos")]
                option_side: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn ctrl_v_clipboard_text_follows_platform_paste_convention() {
        let mut vt = Vt::new(20, 3);
        assert_eq!(super::paste_image_fallback(&mut vt, None).unwrap(), b"\x16");
        for bracketed in [false, true] {
            vt.write(if bracketed { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
            let bytes = super::paste_image_fallback(&mut vt, Some("paste-probe")).unwrap();
            let expected = if cfg!(windows) { vt.paste_bytes("paste-probe") } else { vec![0x16] };
            assert_eq!(bytes, expected);
        }
    }

    #[cfg(target_os = "macos")]
    static OPTION_AS_ALT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    #[cfg(target_os = "macos")]
    fn option_as_alt_encodes_legacy_and_kitty_shortcuts() {
        let _guard = OPTION_AS_ALT_TEST_LOCK.lock().unwrap();
        gpui_macos::set_option_as_alt(Some(gpui_macos::OptionAsAlt::Both));
        let mut vt = Vt::new(20, 3);
        for (key, text, bytes) in [("alt-p", "p", b"\x1bp"), ("alt-e", "e", b"\x1be"), ("alt-b", "b", b"\x1bb")] {
            assert_eq!(key_bytes(&mut vt, &press(key, Some(text))).unwrap(), bytes);
        }
        vt.write(b"\x1b[>1u");
        assert_eq!(key_bytes(&mut vt, &press("alt-e", Some("e"))).unwrap(), b"\x1b[101;3u");
        vt.write(b"\x1b[<u");
        gpui_macos::set_option_as_alt(Some(gpui_macos::OptionAsAlt::None));
        assert_eq!(key_bytes(&mut vt, &press("alt-p", Some("π"))).unwrap(), "π".as_bytes());
        for setup in [b"".as_slice(), b"\x1b[>1u"] {
            let mut vt = Vt::new(20, 3);
            vt.write(setup);
            for (key, text) in [
                ("alt-shift-2", "@"), ("alt-l", "@"), ("alt-5", "["),
                ("alt-6", "]"), ("alt-7", "|"), ("alt-8", "{"),
                ("alt-9", "}"), ("alt-shift-7", "\\"), ("alt-n", "~"),
            ] {
                assert_eq!(key_bytes(&mut vt, &press(key, Some(text))).unwrap(), text.as_bytes(), "{key}, mode={setup:?}");
            }
            assert_eq!(key_bytes(&mut vt, &press("alt-left", None)).unwrap(), b"\x1b[1;3D");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn option_sides_encode_shortcuts_and_native_text() {
        use gpui::OptionSide;
        use gpui_macos::OptionAsAlt;
        let _guard = OPTION_AS_ALT_TEST_LOCK.lock().unwrap();
        for setting in [OptionAsAlt::Left, OptionAsAlt::Right] {
            gpui_macos::set_option_as_alt(Some(setting));
            for side in [OptionSide::Left, OptionSide::Right, OptionSide::Both] {
                let as_alt = side == OptionSide::Both || matches!((setting, side), (OptionAsAlt::Left, OptionSide::Left) | (OptionAsAlt::Right, OptionSide::Right));
                for kitty in [false, true] {
                    let mut vt = Vt::new(20, 3);
                    if kitty { vt.write(b"\x1b[>1u"); }
                    for native in ["π", "@"] {
                        let mut event = press("alt-p", Some(if as_alt { "p" } else { native }));
                        event.keystroke.option_side = Some(side);
                        let expected = if as_alt {
                            if kitty { b"\x1b[112;3u".as_slice() } else { b"\x1bp".as_slice() }
                        } else { native.as_bytes() };
                        assert_eq!(key_bytes(&mut vt, &event).unwrap(), expected);
                        // Shortcut-prefix replay must retain the original Option side.
                        let mut replay = event.clone();
                        replay.prefer_character_input = true;
                        assert_eq!(key_bytes(&mut vt, &replay).unwrap(), expected);
                    }
                    let mut arrow = press("alt-left", None);
                    arrow.keystroke.option_side = Some(side);
                    assert_eq!(key_bytes(&mut vt, &arrow).unwrap(), b"\x1b[1;3D");
                }
            }
        }
        gpui_macos::set_option_as_alt(Some(OptionAsAlt::None));
    }

    #[test]
    fn replayed_shortcut_prefixes_keep_terminal_encoding() {
        let modes: [(&[u8], &[u8], &[u8]); 6] = [
            (b"", b"\x0b", b"a"),
            (b"\x1b[>1u", b"\x1b[107;5u", b"a"),
            (b"\x1b[>9u", b"\x1b[107;5u", b"\x1b[97u"),
            (b"\x1b[?9001h", b"\x0b", b"a"),
            (b"\x1b[?9001h\x1b[>1u", b"\x1b[107;5u", b"a"),
            (b"\x1b[?9001h\x1b[>9u", b"\x1b[107;5u", b"\x1b[97u"),
        ];
        for (setup, control_k, letter_a) in modes {
            let mut vt = Vt::new(20, 3);
            vt.write(setup);
            // replay_pending_input clones the original keystroke and sets
            // prefer_character_input, even for non-character shortcuts.
            for (spec, text, expected) in [
                ("ctrl-k", None, control_k),
                ("ctrl-k", Some("k"), control_k),
                ("a", Some("a"), letter_a),
            ] {
                let mut replay = press(spec, text);
                replay.prefer_character_input = true;
                assert_eq!(key_bytes(&mut vt, &replay).as_deref(), Some(expected), "{spec}");
            }
        }
    }

    /// Every row is what Ghostty sends for that key in that mode. A change in
    /// how we describe keys to libghostty shows up here, not in someone's
    /// editor.
    #[test]
    fn keys_send_what_ghostty_sends() {
        #[cfg(target_os = "macos")]
        let _guard = OPTION_AS_ALT_TEST_LOCK.lock().unwrap();
        #[cfg(target_os = "macos")]
        gpui_macos::set_option_as_alt(Some(gpui_macos::OptionAsAlt::None));
        // HyperOx keeps native Option text on macOS (libghostty's default
        // option-as-alt=false); other platforms prefix an unconsumed Alt.
        const ALT_B: &[u8] = if cfg!(target_os = "macos") { b"b" } else { b"\x1bb" };
        const KITTY_ALT_B: &[u8] = if cfg!(target_os = "macos") { b"b" } else { b"\x1b[98;3u" };
        const KEYS: &[(&str, Option<&str>, &[u8], &[u8], &[u8])] = &[
            // key, typed, plain, kitty disambiguate (>1u, Neovim), kitty report-all (>9u)
            ("a", Some("a"), b"a", b"a", b"\x1b[97u"),
            ("shift-a", Some("A"), b"A", b"A", b"\x1b[97;2u"),
            ("shift-;", Some(":"), b":", b":", b"\x1b[59;2u"),
            ("shift-:", Some(":"), b":", b":", b"\x1b[59;2u"),
            ("shift-1", Some("!"), b"!", b"!", b"\x1b[49;2u"),
            ("space", Some(" "), b" ", b" ", b"\x1b[32u"),
            ("ctrl-c", None, b"\x03", b"\x1b[99;5u", b"\x1b[99;5u"),
            ("ctrl-[", None, b"\x1b", b"\x1b[91;5u", b"\x1b[91;5u"),
            // GPUI strips Shift from punctuation; control text is absent.
            ("ctrl-_", None, b"\x1f", b"\x1b[45;6u", b"\x1b[45;6u"),
            ("ctrl--", None, b"\x1f", b"\x1b[45;5u", b"\x1b[45;5u"),
            // Also accept backends that retain the physical minus and Shift.
            ("ctrl-shift--", None, b"\x1f", b"\x1b[45;6u", b"\x1b[45;6u"),
            ("ctrl-/", None, b"\x1f", b"\x1b[47;5u", b"\x1b[47;5u"),
            ("ctrl-i", None, b"\t", b"\x1b[105;5u", b"\x1b[105;5u"),
            ("ctrl-m", None, b"\r", b"\x1b[109;5u", b"\x1b[109;5u"),
            ("ctrl-]", None, b"\x1d", b"\x1b[93;5u", b"\x1b[93;5u"),
            ("ctrl-\\", None, b"\x1c", b"\x1b[92;5u", b"\x1b[92;5u"),
            ("ctrl-space", None, b"\x00", b"\x1b[32;5u", b"\x1b[32;5u"),
            ("alt-b", Some("b"), ALT_B, KITTY_ALT_B, b"\x1b[98;3u"),
            ("alt-b", Some("∫"), "∫".as_bytes(), "∫".as_bytes(), b"\x1b[98;3u"),
            ("alt-s", Some("\u{df}"), "\u{df}".as_bytes(), "\u{df}".as_bytes(), b"\x1b[115;3u"),
            ("escape", None, b"\x1b", b"\x1b[27u", b"\x1b[27u"),
            ("enter", None, b"\r", b"\r", b"\x1b[13u"),
            ("shift-enter", None, b"\x1b[27;2;13~", b"\x1b[13;2u", b"\x1b[13;2u"),
            ("tab", None, b"\t", b"\t", b"\x1b[9u"),
            ("shift-tab", None, b"\x1b[Z", b"\x1b[9;2u", b"\x1b[9;2u"),
            ("backspace", None, b"\x7f", b"\x7f", b"\x1b[127u"),
            ("up", None, b"\x1b[A", b"\x1b[A", b"\x1b[A"),
            ("ctrl-left", None, b"\x1b[1;5D", b"\x1b[1;5D", b"\x1b[1;5D"),
            ("f1", None, b"\x1bOP", b"\x1b[P", b"\x1b[P"),
            ("f5", None, b"\x1b[15~", b"\x1b[15~", b"\x1b[15~"),
        ];
        let modes: [(&str, &[u8]); 3] = [("plain", b""), ("kitty >1u", b"\x1b[>1u"), ("kitty >9u", b"\x1b[>9u")];
        let mut wrong = Vec::new();
        for (m, (name, setup)) in modes.iter().enumerate() {
            for (spec, typed, plain, dis, all) in KEYS {
                let mut vt = Vt::new(20, 3);
                vt.write(setup);
                let want: &[u8] = [*plain, *dis, *all][m];
                let got = key_bytes(&mut vt, &press(spec, *typed)).unwrap_or_default();
                if got != want {
                    wrong.push(format!("{name:10} {spec:12} sent {:?}, Ghostty sends {:?}", String::from_utf8_lossy(&got), String::from_utf8_lossy(want)));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
    }

    #[test]
    fn minus_control_aliases_respect_modify_other_keys() {
        for (spec, typed, modified) in [
            ("ctrl--", None, b"\x1b[27;5;45~".as_slice()),
            ("ctrl--", Some("-"), b"\x1b[27;5;45~"),
            ("ctrl-_", None, b"\x1b[27;6;95~"),
            ("ctrl-_", Some("_"), b"\x1b[27;6;95~"),
            ("ctrl-shift--", None, b"\x1b[27;6;95~"),
            ("ctrl-shift--", Some("_"), b"\x1b[27;6;95~"),
        ] {
            for (setup, expected) in [
                (b"".as_slice(), b"\x1f".as_slice()),
                (b"\x1b[>4;1m", b"\x1f"),
                (b"\x1b[>4;2m", modified),
                (b"\x1b[>4;2m\x1b[>4;0m", b"\x1f"),
            ] {
                let mut vt = Vt::new(20, 3);
                vt.write(setup);
                assert_eq!(key_bytes(&mut vt, &press(spec, typed)).as_deref(), Some(expected), "{spec}, typed={typed:?}, setup={setup:?}");
            }
        }
    }

    #[test]
    fn control_aliases_respect_modify_other_keys() {
        for (setup, expected) in [
            (b"".as_slice(), [b"\x1b".as_slice(), b"\t", b"\r"]),
            (b"\x1b[>4;2m".as_slice(), [b"\x1b[27;5;91~".as_slice(), b"\x1b[27;5;105~", b"\x1b[27;5;109~"]),
            (b"\x1b[>4;2m\x1b[>4;0m".as_slice(), [b"\x1b".as_slice(), b"\t", b"\r"]),
            (b"\x1b[>4;1m".as_slice(), [b"\x1b".as_slice(), b"\t", b"\r"]),
            (b"\x1b[>1u".as_slice(), [b"\x1b[91;5u".as_slice(), b"\x1b[105;5u", b"\x1b[109;5u"]),
            (b"\x1b[>4;2m\x1b[>1u".as_slice(), [b"\x1b[91;5u".as_slice(), b"\x1b[105;5u", b"\x1b[109;5u"]),
        ] {
            let mut vt = Vt::new(20, 3);
            vt.write(setup);
            for (spec, want) in ["ctrl-[", "ctrl-i", "ctrl-m"].into_iter().zip(expected) {
                assert_eq!(key_bytes(&mut vt, &press(spec, None)).as_deref(), Some(want), "{spec}, setup={setup:?}");
            }
        }
    }

    /// Without Kitty, Windows' ConPTY drops Shift+Enter as Ghostty sends it;
    /// a win32-input-mode request (even split across reads) sends modified
    /// Enter as a native key event instead.
    #[test]
    fn enter_with_a_modifier_goes_as_a_windows_key_event_when_the_program_asks() {
        let mut vt = Vt::new(20, 3);
        let send = |vt: &mut Vt, spec| String::from_utf8(key_bytes(vt, &press(spec, None)).unwrap()).unwrap();
        assert_eq!(send(&mut vt, "shift-enter"), "\x1b[27;2;13~");
        vt.write(b"\x1b[?90");
        vt.write(b"01h");
        assert_eq!(send(&mut vt, "shift-enter"), "\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_");
        assert_eq!(send(&mut vt, "ctrl-enter"), "\x1b[13;28;10;1;8;1_\x1b[13;28;10;0;8;1_");
        assert_eq!(send(&mut vt, "enter"), "\r");
        vt.write(b"\x1b[?9001l");
        assert_eq!(send(&mut vt, "shift-enter"), "\x1b[27;2;13~");
    }

    #[test]
    fn escape_keeps_the_next_key_separate_in_each_keyboard_mode() {
        for flags in [0, 1, 9] {
            for win32 in [false, true] {
                let mut vt = Vt::new(20, 3);
                if win32 { vt.write(b"\x1b[?9001h"); }
                vt.write(format!("\x1b[>{flags}u").as_bytes());
                let escape: &[u8] = if flags != 0 {
                    b"\x1b[27u".as_slice()
                } else if win32 {
                    b"\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_"
                } else {
                    b"\x1b"
                };
                for (next, text, expected) in [
                    ("ctrl-c", None, if flags == 0 { b"\x03".as_slice() } else { b"\x1b[99;5u" }),
                    ("ctrl-c", Some("c"), if flags == 0 { b"\x03".as_slice() } else { b"\x1b[99;5u" }),
                    ("a", Some("a"), if flags & 8 == 0 { b"a".as_slice() } else { b"\x1b[97u" }),
                    ("space", Some(" "), if flags & 8 == 0 { b" ".as_slice() } else { b"\x1b[32u" }),
                    ("escape", None, escape),
                ] {
                    assert_eq!(key_bytes(&mut vt, &press("escape", None)).as_deref(), Some(escape), "flags={flags}, win32={win32}");
                    assert_eq!(key_bytes(&mut vt, &press(next, text)).as_deref(), Some(expected), "flags={flags}, win32={win32}, {next}");
                }
                vt.write(b"\x1b[<u");
                let restored = if win32 { b"\x1b[27;1;27;1;0;1_\x1b[27;1;27;0;0;1_".as_slice() } else { b"\x1b" };
                assert_eq!(key_bytes(&mut vt, &press("escape", None)).as_deref(), Some(restored));
                vt.write(b"\x1b[?9001l");
                assert_eq!(key_bytes(&mut vt, &press("escape", None)).unwrap(), b"\x1b");
            }
        }
        let mut vt = Vt::new(20, 3);
        vt.write(b"\x1b[?9001h");
        for (spec, held) in [("shift-escape", 16), ("ctrl-escape", 8), ("alt-escape", 2)] {
            let expected = format!("\x1b[27;1;27;1;{held};1_\x1b[27;1;27;0;{held};1_");
            assert_eq!(key_bytes(&mut vt, &press(spec, None)).unwrap(), expected.as_bytes());
        }
    }

    #[test]
    fn kitty_input_takes_precedence_over_win32() {
        for flags in 1..=31 {
            for win32_first in [false, true] {
                let mut vt = Vt::new(20, 3);
                if win32_first { vt.write(b"\x1b[?9001h"); }
                vt.write(format!("\x1b[>{flags}u").as_bytes());
                if !win32_first { vt.write(b"\x1b[?9001h"); }
                for (spec, expected) in [
                    ("escape", b"\x1b[27u".as_slice()),
                    ("shift-enter", b"\x1b[13;2u".as_slice()),
                    ("ctrl-enter", b"\x1b[13;5u"),
                    ("alt-enter", b"\x1b[13;3u"),
                ] {
                    assert_eq!(key_bytes(&mut vt, &press(spec, None)).as_deref(), Some(expected), "flags={flags}, win32_first={win32_first}, {spec}");
                }
            }
        }
    }

    #[test]
    fn kitty_input_tracks_terminal_mode_changes() {
        let mut vt = Vt::new(20, 3);
        vt.write(b"\x1b[?9001h");
        let win32 = b"\x1b[13;28;13;1;16;1_\x1b[13;28;13;0;16;1_".as_slice();
        let kitty = b"\x1b[13;2u".as_slice();
        for (output, expected) in [
            (b"\x1b[>5u".as_slice(), kitty),
            (b"\x1b[>0u", win32),
            (b"\x1b[<u", kitty),
            (b"\x1b[<u", win32),
            (b"\x1b[=0;1u\x1b[=5;1u\x1b[?9001h", kitty),
            (b"\x1b[?1049h", win32),
            (b"\x1b[?1049l", kitty),
            (b"\x1b[=0;1u", win32),
        ] {
            vt.write(output);
            assert_eq!(key_bytes(&mut vt, &press("shift-enter", None)).as_deref(), Some(expected), "output={output:?}");
        }
    }

    #[test]
    fn programs_are_told_the_cell_in_device_pixels() {
        let cell = gpui::size(gpui::px(8.4), gpui::px(21.5));
        assert_eq!(super::device_cell(cell, 1.0), (8, 22));
        assert_eq!(super::device_cell(cell, 2.0), (17, 43));
        assert_eq!(super::device_cell(gpui::size(gpui::px(0.0), gpui::px(0.0)), 2.0), (1, 1));
        assert_eq!(super::display_update(&mut None, &crate::vt::theme(), (17, 43)).unwrap()["cell"], serde_json::json!([17, 43]));
    }

    #[test]
    fn theme_changes_update_core_facts_without_resizing() {
        use crate::vt::{theme, Rgb};
        let mut theme = theme();
        let cell = (9, 18);
        let mut told = None;
        let first = super::display_update(&mut told, &theme, cell).unwrap();
        assert_eq!(first["cell"], serde_json::json!([9, 18]));
        assert!(super::display_update(&mut told, &theme, cell).is_none());

        for background in [Rgb(255, 255, 255), Rgb(23, 25, 29)] {
            theme.bg = background;
            let update = super::display_update(&mut told, &theme, cell)
                .expect("a theme-only change must reach the core");
            assert_eq!(update["bg"], format!("#{:02x}{:02x}{:02x}", background.0, background.1, background.2));
            assert_eq!(update["cell"], first["cell"]);
            assert!(super::display_update(&mut told, &theme, cell).is_none());
        }

        theme.fg = Rgb(1, 2, 3);
        assert_eq!(super::display_update(&mut told, &theme, cell).unwrap()["fg"], "#010203");
        theme.cursor = Rgb(4, 5, 6);
        assert_eq!(super::display_update(&mut told, &theme, cell).unwrap()["cursor"], "#040506");
        assert_eq!(super::display_update(&mut told, &theme, (17, 43)).unwrap()["cell"], serde_json::json!([17, 43]));
        theme.selection_bg = Rgb(7, 8, 9);
        assert!(super::display_update(&mut told, &theme, (17, 43)).is_none(), "local selection colors are not core display facts");
    }

    #[test]
    fn scroll_takes_exactly_one_of_lines_pages_or_to() {
        assert_eq!(scroll_target(&json!({ "lines": -5 })), Ok(ScrollTarget::Lines(-5)));
        assert_eq!(scroll_target(&json!({ "pages": -0.5 })), Ok(ScrollTarget::Pages(-0.5)));
        assert_eq!(scroll_target(&json!({ "to": "top" })), Ok(ScrollTarget::Top));
        assert_eq!(scroll_target(&json!({ "to": "bottom", "terminal": "t1" })), Ok(ScrollTarget::Bottom));
        assert_eq!(scroll_target(&json!({ "lines": null, "to": "top" })), Ok(ScrollTarget::Top), "null is omitted");
    }

    #[test]
    fn scroll_names_missing_and_repeated_targets() {
        let needs_one = "terminal.scroll needs one of lines, pages, to";
        assert_eq!(scroll_target(&json!({})), Err(needs_one.into()));
        assert_eq!(scroll_target(&json!({ "terminal": "t1", "lines": null })), Err(needs_one.into()));
        assert_eq!(scroll_target(&json!({ "lines": 1, "to": "top" })), Err("terminal.scroll takes one of lines, pages, to, not lines and to".into()));
        assert_eq!(scroll_target(&json!({ "lines": 1, "pages": 1, "to": "top" })), Err("terminal.scroll takes one of lines, pages, to, not lines and pages and to".into()));
    }

    #[test]
    fn scroll_rejects_values_the_target_does_not_take() {
        let error = |args: Value| scroll_target(&args).unwrap_err();
        assert_eq!(error(json!({ "lines": 1.5 })), "terminal.scroll lines is not a whole number: 1.5");
        assert_eq!(error(json!({ "lines": "5" })), "terminal.scroll lines is not a whole number: \"5\"");
        assert_eq!(error(json!({ "pages": "half" })), "terminal.scroll pages is not a finite number: \"half\"");
        assert_eq!(error(json!({ "to": "middle" })), "terminal.scroll to is \"top\" or \"bottom\", not \"middle\"");
        assert_eq!(error(json!({ "to": 5 })), "terminal.scroll to is \"top\" or \"bottom\", not 5");
    }

    #[test]
    fn pages_become_whole_lines_of_the_terminals_rows() {
        assert_eq!(pages_to_lines(1.0, 24), 24);
        assert_eq!(pages_to_lines(-1.0, 24), -24);
        assert_eq!(pages_to_lines(-0.5, 24), -12);
        assert_eq!(pages_to_lines(-0.5, 25), -13, "half of an odd row count rounds away from zero");
        assert_eq!(pages_to_lines(0.02, 24), 0);
    }

    #[gpui::test]
    fn flush_output_clock_notifies_pending_terminals_before_the_33ms_timer(cx: &mut gpui::TestAppContext) {
        use gpui::*;
        use std::cell::Cell;
        use std::rc::Rc;
        use std::time::Duration;

        let terminal = cx.new(|cx| super::TerminalView::attach(crate::core_link::offline(), "t1".into(), (40, 5), cx));
        let notifies = Rc::new(Cell::new(0usize));
        let _sub = cx.update(|cx| {
            cx.observe(&terminal, {
                let notifies = notifies.clone();
                move |_, _| {
                    notifies.set(notifies.get() + 1);
                }
            })
        });
        cx.run_until_parked();
        notifies.set(0);

        terminal.update(cx, |terminal, cx| {
            terminal.mark_shown();
            assert!(terminal.ingest([crate::core_link::Stream::Data(b"hello output\r\n".to_vec())], cx));
        });
        assert_eq!(notifies.get(), 0, "output clock batches notifications until 33ms elapses");

        cx.update(super::flush_output_clock);
        cx.run_until_parked();
        assert_eq!(notifies.get(), 1, "flushing output clock must notify immediately before 33ms");

        cx.executor().advance_clock(Duration::from_millis(33));
        cx.run_until_parked();
        assert_eq!(notifies.get(), 1, "subsequent 33ms tick must not emit a duplicate notification");
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::TerminalView;
    use gpui::{AppContext as _, Context, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, ParentElement as _, Render, Styled as _, Window, div, px};

    struct Pointed(gpui::Entity<TerminalView>);
    impl Render for Pointed {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).h(px(100.)).child(self.0.clone())
        }
    }

    /// A drawn terminal whose program tracks every move of the mouse, and what its core is sent: `typed` (takes the
    /// size of a terminal shown in several windows) or `automatic`, with the text.
    fn pointed(cx: &mut gpui::TestAppContext) -> (gpui::Entity<Pointed>, &mut gpui::VisualTestContext, impl Fn() -> Vec<(&'static str, String)>) {
        cx.update(gpui_base::init);
        let (core, sent) = crate::core_link::recording();
        let (root, cx) = cx.add_window_view(|_, cx| Pointed(cx.new(|cx| TerminalView::attach(core, "t1".into(), (40, 5), cx))));
        cx.run_until_parked();
        root.update(cx, |root, cx| root.0.update(cx, |t, cx| {
            t.plug_in();
            t.grid.borrow_mut().vt.write(b"\x1b[?1003h\x1b[?1006hhello");
            cx.notify();
        }));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        sent();
        (root, cx, sent)
    }

    #[gpui::test]
    fn the_click_that_brings_the_window_forward_only_picks_the_pane(cx: &mut gpui::TestAppContext) {
        let (root, cx, sent) = pointed(cx);
        let at = gpui::point(px(30.), px(10.));
        let click = |first_mouse: bool, cx: &mut gpui::VisualTestContext| {
            cx.simulate_event(MouseDownEvent { position: at, modifiers: Modifiers::default(), button: MouseButton::Left, click_count: 1, first_mouse });
            cx.simulate_event(MouseUpEvent { position: at, modifiers: Modifiers::default(), button: MouseButton::Left, click_count: 1 });
            cx.run_until_parked();
        };
        let typed = |sent: Vec<(&'static str, String)>| sent.into_iter().filter(|(kind, _)| *kind == "typed").map(|(_, text)| text).collect::<Vec<_>>();
        let focused = |cx: &mut gpui::VisualTestContext| cx.update(|window, cx| root.read(cx).0.read(cx).focus.is_focused(window));
        assert!(!focused(cx));
        click(true, cx);
        assert!(focused(cx), "it picks the pane");
        // Wayland says "first" also when only the keyboard came back.
        let first = typed(sent());
        assert_eq!(first.len(), if cfg!(target_os = "linux") { 2 } else { 0 }, "press and release go together or not at all: {first:?}");
        assert!(root.read_with(cx, |root, cx| !root.0.read(cx).selecting), "and starts no selection");
        click(false, cx);
        let next = typed(sent());
        assert!(next.len() == 2 && next[0].ends_with('M') && next[1].ends_with('m'), "the next click is the program's: {next:?}");
    }

    #[gpui::test]
    fn a_pointer_passing_over_a_terminal_does_not_take_its_size(cx: &mut gpui::TestAppContext) {
        let (_root, cx, sent) = pointed(cx);
        for x in [20., 60., 100.] {
            cx.simulate_mouse_move(gpui::point(px(x), px(10.)), None, Modifiers::default());
        }
        cx.run_until_parked();
        let passed = sent();
        assert!(!passed.is_empty() && passed.iter().all(|(kind, text)| *kind == "automatic" && text.starts_with("\x1b[<35;")), "the program sees it move: {passed:?}");
        // Pressing and dragging is use of this window.
        let down = gpui::point(px(20.), px(10.));
        cx.simulate_mouse_down(down, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(gpui::point(px(120.), px(10.)), Some(MouseButton::Left), Modifiers::default());
        cx.simulate_mouse_up(gpui::point(px(120.), px(10.)), MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let used: Vec<_> = sent().into_iter().filter(|(_, text)| text.starts_with("\x1b[<0;") || text.starts_with("\x1b[<32;")).collect();
        assert_eq!(used.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(), ["typed"; 3], "{used:?}");
    }
}

/// Nothing here may open a link or a file: Shift is pressed only where that copies or asks
/// first, and then on a scheme that is refused.
#[cfg(test)]
mod hint_tests {
    use super::{Asleep, GONE, GONE_KEYS, REPEAT_GAP, ScrollTarget, TerminalEvent, TerminalView, WHEEL_HELD};
    use crate::{core_link::Stream, hints, keys::CommandBinding, links};
    use gpui::{
        AppContext as _, ClipboardItem, Context, Entity, EntityInputHandler, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
        MouseButton, ParentElement as _, Render, ScrollDelta, ScrollWheelEvent, Styled as _, TestAppContext, TouchPhase, VisualTestContext, Window, div, point, px, size,
    };
    use gpui_shell::action::ShellAction;
    use serde_json::json;
    use std::{cell::RefCell, rc::Rc, time::Duration};

    impl TerminalView {
        pub(crate) fn chip(&self) -> Option<&str> {
            self.chip_says.as_deref()
        }

        pub(crate) fn copy_waits(&self) -> bool {
            self.copying.is_some()
        }

        pub(crate) fn selected(&self) -> Option<String> {
            self.grid.borrow().vt.selection_text()
        }

        /// Selects cells `from..=to` of the first row as the mouse does, without copying.
        pub(crate) fn drag_over(&mut self, from: u16, to: u16) {
            let mut g = self.grid.borrow_mut();
            let at = |col: u16| f32::from(col) * 10. + 9.;
            g.vt.select(super::Select::Press, from, 0, f32::from(from) * 10., 5., 10., 60.);
            g.vt.select(super::Select::Drag, to, 0, at(to), 5., 10., 60.);
            g.vt.select(super::Select::Release, to, 0, at(to), 5., 10., 60.);
        }

        /// The program ends, for the window's tests.
        pub(crate) fn stopped(&mut self, cx: &mut Context<Self>) {
            assert!(!self.ingest([Stream::Closed(json!({ "reason": "exited" }))], cx));
        }

        /// Output, for this module and the window's tests.
        pub(crate) fn printed(&mut self, output: &str, cx: &mut Context<Self>) {
            assert!(self.ingest([Stream::Data(output.as_bytes().to_vec())], cx));
            cx.notify();
        }
    }

    struct Root(Entity<TerminalView>);
    impl Render for Root {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            // As the app's window: a paste command the terminal lets pass pastes into it.
            let paste = cx.listener(|this, _: &CommandBinding, _, cx| this.0.update(cx, |t, cx| t.paste(cx)));
            div().size_full().on_action(paste).child(self.0.clone())
        }
    }

    /// A focused terminal in an active window that shows `output` with its hints open, and what
    /// its program was sent since the last call.
    fn hinted<'a>(output: &str, cx: &'a mut TestAppContext) -> (Entity<TerminalView>, &'a mut VisualTestContext, impl Fn() -> String + use<>) {
        cx.update(gpui_base::init);
        let (core, sent) = crate::core_link::recording();
        let (root, cx) = cx.add_window_view(|_, cx| Root(cx.new(|cx| TerminalView::attach(core, "t1".into(), (40, 5), cx))));
        cx.run_until_parked();
        let terminal = root.read_with(cx, |root, _| root.0.clone());
        let typed = move || sent().into_iter().filter(|(kind, _)| *kind == "typed").map(|(_, text)| text).collect::<String>();
        reopen(&terminal, output, cx);
        assert_eq!(typed(), "", "opening hints sends nothing");
        (terminal, cx, typed)
    }

    fn reopen(terminal: &Entity<TerminalView>, output: &str, cx: &mut VisualTestContext) {
        terminal.update(cx, |t, _| {
            t.plug_in();
            (t.asleep, t.hinting) = (None, None);
        });
        cx.simulate_resize(size(px(800.), px(200.)));
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        print(terminal, &format!("\x1bc{output}"), cx);
        toggle(terminal, cx);
        assert!(open(terminal, cx), "hints are open");
    }

    /// Output, and the frame that draws it.
    fn print(terminal: &Entity<TerminalView>, output: &str, cx: &mut VisualTestContext) {
        terminal.update(cx, |t, cx| t.printed(output, cx));
        cx.run_until_parked();
    }

    fn toggle(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| terminal.update(cx, |t, cx| t.toggle_hints(window, cx)));
        cx.run_until_parked();
    }

    fn open(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> bool {
        terminal.read_with(cx, |t, _| {
            let labels = t.grid.borrow().labels.1.len();
            assert!(t.hinting.is_some() || labels == 0, "{labels} labels of closed hints");
            t.hinting.is_some()
        })
    }

    fn label(terminal: &Entity<TerminalView>, text: &str, cx: &mut VisualTestContext) -> String {
        terminal.read_with(cx, |t, _| {
            let hints = &t.hinting.as_ref().expect("hints are open").hints;
            hints.iter().find(|h| h.text == text).unwrap_or_else(|| panic!("{text:?} is not in {hints:?}")).label.clone()
        })
    }

    fn says(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Option<String> {
        terminal.read_with(cx, |t, _| {
            assert!(t.copied_at.is_some(), "a chip shows");
            t.chip_says.clone()
        })
    }

    /// The test platform's clipboard, not the person's.
    fn clipboard(cx: &VisualTestContext) -> Option<String> {
        cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn keystroke(spec: &str) -> Keystroke {
        let mut keystroke = Keystroke::parse(spec).unwrap();
        if spec.len() == 1 {
            keystroke.key_char = Some(spec.to_owned());
        }
        keystroke
    }

    fn press(spec: &str, is_held: bool, cx: &mut VisualTestContext) {
        cx.simulate_event(KeyDownEvent { keystroke: keystroke(spec), is_held, prefer_character_input: false });
    }

    /// The key comes up, and X11's wait for a repeat's next press is over.
    fn release(spec: &str, cx: &mut VisualTestContext) {
        cx.simulate_event(KeyUpEvent { keystroke: keystroke(spec) });
        wait(Duration::from_millis(60), cx);
    }

    fn wait(time: Duration, cx: &mut VisualTestContext) {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    }

    /// Every file, terminal and notice `terminal` asks for from now on.
    fn asked(terminal: &Entity<TerminalView>, cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
        let asked = Rc::new(RefCell::new(Vec::new()));
        let seen = asked.clone();
        cx.update(|_, app| {
            app.subscribe(terminal, move |_, event: &TerminalEvent, _| match event {
                TerminalEvent::OpenFile(path, _) => seen.borrow_mut().push(path.display().to_string()),
                TerminalEvent::Peek(what) | TerminalEvent::Notice { title: what, .. } => seen.borrow_mut().push(what.clone()),
                _ => {}
            })
            .detach()
        });
        asked
    }

    #[gpui::test]
    fn a_labels_letter_copies_its_text_and_closes_and_the_next_key_is_the_programs(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("https://a.example/x 1a2b3c4", cx);
        assert_eq!(t.read_with(cx, |t, _| t.grid.borrow().labels.1.len()), 2, "one label a text is drawn");
        let key = label(&t, "https://a.example/x", cx);
        press(&key, false, cx);
        assert_eq!(clipboard(cx).as_deref(), Some("https://a.example/x"));
        assert!(!open(&t, cx));
        assert_eq!(says(&t, cx), None, "the chip says Copied");
        assert_eq!(typed(), "");
        release(&key, cx);
        press("x", false, cx);
        assert_eq!(typed(), "x");
    }

    #[gpui::test]
    fn a_two_letter_label_waits_for_its_second_letter_and_backspace_takes_the_first_back(cx: &mut TestAppContext) {
        let ids: Vec<String> = (0..30).map(|n| format!("a0000{n:02}")).collect();
        let (t, cx, typed) = hinted(&ids.join(" "), cx);
        let labels: Vec<(String, String)> = t.read_with(cx, |t, _| t.hinting.as_ref().unwrap().hints.iter().map(|h| (h.label.clone(), h.text.clone())).collect());
        assert_eq!(labels.len(), 30);
        let (long, text) = labels.iter().find(|(label, _)| label.len() == 2).unwrap();
        let (first, second) = long.split_at(1);
        press(first, false, cx);
        assert!(open(&t, cx) && clipboard(cx).is_none(), "the first letter chooses nothing");
        press("backspace", false, cx);
        assert_eq!(t.read_with(cx, |t, _| t.hinting.as_ref().unwrap().first), None);
        press(first, false, cx);
        press(second, false, cx);
        assert_eq!(clipboard(cx).as_ref(), Some(text));
        assert!(!open(&t, cx));

        // A second letter of no label closes and copies nothing.
        release(second, cx);
        toggle(&t, cx);
        let wrong = ('a'..='z').map(String::from).find(|c| labels.iter().all(|(label, _)| *label != format!("{first}{c}"))).unwrap();
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("before".into())));
        press(first, false, cx);
        press(&wrong, false, cx);
        assert!(!open(&t, cx));
        assert_eq!(clipboard(cx).as_deref(), Some("before"));
        assert_eq!(typed(), "");
    }

    #[gpui::test]
    fn escape_or_the_command_again_closes_hints_and_a_screen_without_any_says_so(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        press("escape", false, cx);
        assert!(!open(&t, cx));
        assert_eq!(typed(), "", "the Esc that closes is not the program's");
        release("escape", cx);
        press("escape", false, cx);
        assert_eq!(typed(), "\x1b", "the next one is");
        toggle(&t, cx);
        assert!(open(&t, cx));
        toggle(&t, cx);
        assert!(!open(&t, cx));
        assert!(clipboard(cx).is_none() && t.read_with(cx, |t, _| t.copied_at.is_none()));

        for output in ["\x1bc", "\x1bcnothing here to mark"] {
            print(&t, output, cx);
            toggle(&t, cx);
            assert!(!open(&t, cx), "{output:?}");
            assert_eq!(says(&t, cx).as_deref(), Some("Nothing to label"), "{output:?}");
        }
        press("x", false, cx);
        assert_eq!(typed(), "x", "and the keys stay the program's");
    }

    #[gpui::test]
    fn repeats_of_the_closing_key_are_dropped_and_a_new_press_types_again(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        let key = label(&t, "1a2b3c4", cx);
        press(&key, false, cx);
        for _ in 0..3 {
            wait(REPEAT_GAP - Duration::from_millis(1), cx);
            press(&key, true, cx);
        }
        wait(REPEAT_GAP * 3, cx);
        press(&key, true, cx);
        assert_eq!(typed(), "", "what the system marks as a repeat never types, however late");
        // Another key at once, and the same one when its release never came.
        press("7", false, cx);
        assert_eq!(typed(), "7");
        toggle(&t, cx);
        press(&key, false, cx);
        wait(REPEAT_GAP, cx);
        press(&key, false, cx);
        assert_eq!(typed(), key);
    }

    #[gpui::test]
    fn a_held_paste_or_send_binding_that_closes_hints_reaches_the_program_only_after_the_gap(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        let paste = CommandBinding { value: json!({ "command": "terminal.paste" }).as_object().unwrap().clone() };
        cx.update(|_, app| {
            app.bind_keys([
                KeyBinding::new("f7", ShellAction::new("send:told"), None),
                KeyBinding::new("f8", paste, None),
                KeyBinding::new("f9", ShellAction::new("terminal.copy"), None),
            ]);
            app.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        });
        for (key, text) in [("f7", "told"), ("f8", "pasted")] {
            if !open(&t, cx) {
                toggle(&t, cx);
            }
            press(key, false, cx);
            assert!(!open(&t, cx), "{key}");
            for _ in 0..3 {
                wait(REPEAT_GAP - Duration::from_millis(1), cx);
                press(key, true, cx);
            }
            assert_eq!(typed(), "", "{key}: neither the press that closes nor its repeats");
            wait(REPEAT_GAP, cx);
            press(key, true, cx);
            assert_eq!(typed(), text, "{key}: the dropping ends by itself");
            // A new press needs no wait.
            toggle(&t, cx);
            press(key, false, cx);
            press(key, false, cx);
            assert_eq!(typed(), text, "{key}");
        }
        // The copy key with nothing selected, which would go on to the program.
        toggle(&t, cx);
        press("f9", false, cx);
        assert!(!open(&t, cx));
        assert_eq!(typed(), "");
    }

    #[gpui::test]
    fn a_paste_a_drop_an_input_method_and_dictation_do_not_reach_the_program_while_hints_show(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("pasted".into())));
        // Dictation is told no (the voice bar then keeps the words), and hints stay.
        assert!(t.update(cx, |t, _| t.takes_input() && !t.type_text("said ") && !t.press_enter()));
        // An input method's composition and its text.
        cx.update(|window, cx| {
            t.update(cx, |t, cx| {
                EntityInputHandler::replace_and_mark_text_in_range(t, None, "\u{65e5}", None, window, cx);
                assert!(t.grid.borrow().marked.is_none(), "no composition is drawn");
                EntityInputHandler::replace_text_in_range(t, None, "\u{65e5}\u{672c}", window, cx);
                EntityInputHandler::replace_text_in_range(t, None, "", window, cx);
            })
        });
        assert!(open(&t, cx));
        t.update(cx, |t, cx| t.paste(cx));
        assert!(!open(&t, cx));
        toggle(&t, cx);
        t.update(cx, |t, cx| t.paste_image(cx));
        assert!(!open(&t, cx));
        toggle(&t, cx);
        t.update(cx, |t, cx| t.dropped(vec!["/tmp/a".into()], cx));
        assert!(!open(&t, cx));
        assert_eq!(typed(), "");
        // Its letters choose, as typed ones.
        toggle(&t, cx);
        let key = label(&t, "1a2b3c4", cx);
        cx.update(|window, cx| t.update(cx, |t, cx| EntityInputHandler::replace_text_in_range(t, None, &key, window, cx)));
        assert_eq!(clipboard(cx).as_deref(), Some("1a2b3c4"));
        assert_eq!(typed(), "");

        // Closed, each arrives.
        t.update(cx, |t, cx| t.dropped(vec!["/tmp/a".into()], cx));
        assert!(typed().contains("/tmp/a"));
        assert!(t.update(cx, |t, _| t.type_text("said ") && t.press_enter()));
        assert_eq!(typed(), "said \r");
    }

    #[gpui::test]
    fn shift_only_copies_a_commit_a_missing_file_and_all_files_of_another_computer(cx: &mut TestAppContext) {
        const MISSING: &str = "./h0x-no-such-folder/a.txt";
        let folder = std::env::temp_dir();
        assert!(links::resolve_with_line(MISSING, Some(&folder)).is_none());
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        t.update(cx, |t, _| t.cwd = Some(folder.clone()));
        let asked = asked(&t, cx);
        for (address, texts) in [("t1", &["1a2b3c4", MISSING][..]), ("mac/t1", &["1a2b3c4", "/etc/hosts", "file:///etc/hosts", r"C:\work\a.txt", MISSING])] {
            t.update(cx, |t, _| t.address = address.to_owned());
            reopen(&t, &texts.join("\r\n"), cx);
            for text in texts {
                if !open(&t, cx) {
                    toggle(&t, cx);
                }
                let kind = t.read_with(cx, |t, _| t.hinting.as_ref().unwrap().hints.iter().find(|h| h.text == *text).expect(text).kind);
                assert!(*text == MISSING || !hints::may_open(kind, text, address.contains('/')), "{text} would open");
                let key = label(&t, text, cx);
                press(&format!("shift-{key}"), false, cx);
                assert_eq!(clipboard(cx).as_deref(), Some(*text), "{address}");
                assert!(!open(&t, cx), "{address} {text}");
                release(&key, cx);
            }
            assert!(asked.borrow().is_empty(), "{address}: {:?}", asked.borrow());
            assert_eq!(typed(), "", "{address}");
        }
    }

    // The address has a scheme the opener refuses, should any of this go wrong.
    #[gpui::test]
    fn a_marked_link_shows_its_whole_address_and_waits_for_enter(cx: &mut TestAppContext) {
        let address = format!("h0x-test://a/{}", "long/".repeat(40));
        assert!(links::try_open(&links::Target::Url(address.clone()), false).is_err());
        let marked = format!("\x1b]8;;{address}\x1b\\my-bank\x1b]8;;\x1b\\");
        let (t, cx, typed) = hinted(&marked, cx);
        let asked = asked(&t, cx);
        let key = label(&t, &address, cx);
        for cancel in ["escape", "x", "ctrl-enter"] {
            if !open(&t, cx) {
                toggle(&t, cx);
            }
            press(&format!("shift-{key}"), false, cx);
            // Its repeats answer nothing.
            press(&format!("shift-{key}"), true, cx);
            t.read_with(cx, |t, _| {
                let hinting = t.hinting.as_ref().expect("it asks first");
                assert!(hinting.confirm);
                assert_eq!(hinting.hints.iter().map(|h| h.text.as_str()).collect::<Vec<_>>(), [address.as_str()]);
            });
            press(cancel, false, cx);
            assert!(!open(&t, cx), "{cancel}");
            release(cancel, cx);
        }
        assert!(clipboard(cx).is_none(), "asking copies nothing");

        // The link left the screen before Enter.
        toggle(&t, cx);
        press(&format!("shift-{key}"), false, cx);
        t.update(cx, |t, cx| assert!(t.ingest([Stream::Data(b"\x1b[2J".to_vec())], cx)));
        press("enter", false, cx);
        assert!(!open(&t, cx));
        assert_eq!(says(&t, cx).as_deref(), Some(GONE));
        assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
        release("enter", cx);

        // A small letter copies the address, and the chip names it.
        reopen(&t, &marked, cx);
        press(&key, false, cx);
        assert_eq!(clipboard(cx), Some(address));
        assert!(says(&t, cx).is_some_and(|says| says.starts_with("Copied h0x-test://a/")));
        assert_eq!(typed(), "");
    }

    #[gpui::test]
    fn output_drops_a_text_at_the_next_frame_and_the_others_keep_their_labels(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4 5d6e7f8", cx);
        let gone = label(&t, "1a2b3c4", cx);
        t.update(cx, |t, cx| {
            for _ in 0..50 {
                assert!(t.ingest([Stream::Data(b"\x1b[H       ".to_vec())], cx));
            }
            let hinting = t.hinting.as_ref().unwrap();
            assert!(hinting.stale && hinting.hints.len() == 2, "output alone looks at nothing: only the next frame does");
        });
        // Chosen before that frame: checked again, and said.
        press(&gone, false, cx);
        assert!(!open(&t, cx));
        assert_eq!(says(&t, cx).as_deref(), Some(GONE));
        assert!(clipboard(cx).is_none());
        release(&gone, cx);

        reopen(&t, "1a2b3c4 5d6e7f8", cx);
        let kept = label(&t, "5d6e7f8", cx);
        print(&t, "\x1b[H       ", cx);
        t.read_with(cx, |t, _| {
            let hinting = t.hinting.as_ref().unwrap();
            assert!(!hinting.stale);
            assert_eq!(hinting.hints.iter().map(|h| (h.label.clone(), h.text.as_str())).collect::<Vec<_>>(), [(kept.clone(), "5d6e7f8")]);
            assert_eq!(t.grid.borrow().labels.1, [(0, 8, kept.clone())]);
        });
        // Its letter, pressed when the label is already off the screen.
        t.update(cx, |t, _| (t.copied_at, t.chip_says) = (None, None));
        press(&gone, false, cx);
        assert!(!open(&t, cx));
        assert_eq!(says(&t, cx).as_deref(), Some(GONE));
        assert!(clipboard(cx).is_none());
        release(&gone, cx);

        // As a capital from an input method too, but not a letter that was never a label.
        for (letter, chip) in [(gone.to_uppercase(), Some(GONE)), ("z".to_owned(), None)] {
            reopen(&t, "1a2b3c4 5d6e7f8", cx);
            print(&t, "\x1b[H       ", cx);
            t.update(cx, |t, _| (t.copied_at, t.chip_says) = (None, None));
            cx.update(|window, cx| t.update(cx, |t, cx| EntityInputHandler::replace_text_in_range(t, None, &letter, window, cx)));
            assert!(!open(&t, cx), "{letter}");
            t.read_with(cx, |t, _| assert_eq!((t.copied_at.is_some(), t.chip_says.as_deref()), (chip.is_some(), chip), "{letter}"));
        }
        // The same for the second letter: "z" follows the first in no label of 30.
        let ids: Vec<String> = (0..30).map(|n| format!("a0000{n:02}")).collect();
        for never in [false, true] {
            reopen(&t, &ids.join(" "), cx);
            let (long, (row, col, _)) = t.read_with(cx, |t, _| {
                let hints = &t.hinting.as_ref().unwrap().hints;
                let hint = hints.iter().find(|h| h.label.len() == 2 && h.places[0].len() == 1).unwrap();
                (hint.label.clone(), hint.places[0][0])
            });
            print(&t, &format!("\x1b[{};{}H       ", row + 1, col + 1), cx);
            t.update(cx, |t, _| (t.copied_at, t.chip_says) = (None, None));
            let (first, second) = long.split_at(1);
            press(first, false, cx);
            assert!(open(&t, cx), "{first} still begins other labels");
            let second = if never { "z" } else { second };
            press(second, false, cx);
            assert!(!open(&t, cx), "{first}{second}");
            let chip = (!never).then_some(GONE);
            t.read_with(cx, |t, _| assert_eq!((t.copied_at.is_some(), t.chip_says.as_deref()), (chip.is_some(), chip), "{first}{second}"));
            release(second, cx);
        }
        assert!(clipboard(cx).is_none());
        assert_eq!(typed(), "");
    }

    #[gpui::test]
    fn keys_meant_for_the_last_label_that_output_took_are_dropped_for_half_a_second(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("1a2b3c4", cx);
        let ime = |text: &str, cx: &mut VisualTestContext| cx.update(|window, cx| t.update(cx, |t, cx| EntityInputHandler::replace_text_in_range(t, None, text, window, cx)));
        print(&t, "\x1b[2J", cx);
        assert!(!open(&t, cx), "nothing left to choose");
        assert_eq!(says(&t, cx).as_deref(), Some(GONE), "said at once, with no key pressed");
        press("q", false, cx);
        press("enter", false, cx);
        ime("q", cx);
        wait(GONE_KEYS - Duration::from_millis(1), cx);
        press("w", false, cx);
        press("enter", false, cx);
        ime("w", cx);
        assert_eq!(typed(), "");
        assert!(clipboard(cx).is_none());
        press("ctrl-c", false, cx);
        assert_eq!(typed(), "\x03", "a program can always be stopped");
        wait(Duration::from_millis(1), cx);
        press("e", false, cx);
        press("enter", false, cx);
        ime("z", cx);
        assert_eq!(typed(), "e\rz");

        // Hints opened and closed again meanwhile: only the closing key is dropped.
        reopen(&t, "1a2b3c4", cx);
        print(&t, "\x1b[2J", cx);
        assert!(!open(&t, cx));
        print(&t, "1a2b3c4", cx);
        toggle(&t, cx);
        assert!(open(&t, cx));
        press("escape", false, cx);
        assert!(!open(&t, cx));
        assert_eq!(typed(), "");
        press("v", false, cx);
        assert_eq!(typed(), "v");
    }

    #[gpui::test]
    fn the_wheel_that_closes_hints_and_its_inertia_stay_from_the_program_and_a_later_one_does_not(cx: &mut TestAppContext) {
        let (t, cx, typed) = hinted("\x1b[?1000h\x1b[?1006h1a2b3c4", cx);
        let wheel = |cx: &mut VisualTestContext| {
            cx.simulate_event(ScrollWheelEvent { position: point(px(100.), px(50.)), delta: ScrollDelta::Lines(point(0., -3.)), modifiers: Modifiers::default(), touch_phase: TouchPhase::Moved });
        };
        wheel(cx);
        assert!(!open(&t, cx));
        for _ in 0..5 {
            wait(WHEEL_HELD - Duration::from_millis(1), cx);
            wheel(cx);
        }
        assert_eq!(typed(), "", "each event less than the gap after the last");
        wait(WHEEL_HELD, cx);
        wheel(cx);
        assert!(typed().starts_with("\x1b[<65;"), "a new gesture is the program's");
    }

    #[gpui::test]
    fn everything_that_takes_the_screen_or_the_keys_away_closes_hints(cx: &mut TestAppContext) {
        type Pane = Entity<TerminalView>;
        let output = "\x1b[?1000h\x1b[?1006h1a2b3c4";
        let (t, cx, typed) = hinted(output, cx);
        // The first three leave no program to label.
        let ways: [(&str, fn(&Pane, &mut VisualTestContext)); 12] = [
            ("sleep", |t, cx| {
                let card = Asleep { name: "a".into(), folder: "/a".into(), comes_back: String::new(), error: None, waking: false };
                t.update(cx, |t, cx| t.set_asleep(Some(card), crate::core_link::offline(), cx));
            }),
            ("its end", |t, cx| assert!(!t.update(cx, |t, cx| t.ingest([Stream::Closed(json!({ "reason": "exited" }))], cx)))),
            ("a lost connection", |t, cx| assert!(!t.update(cx, |t, cx| t.ingest([Stream::Lost], cx)))),
            ("a hidden pane", |t, cx| t.update(cx, |t, _| t.blur())),
            ("a resize", |_, cx| cx.simulate_resize(size(px(600.), px(150.)))),
            ("a zoom", |t, cx| {
                t.update(cx, |t, cx| {
                    t.hinting.as_mut().unwrap().size.2.width += px(1.);
                    cx.notify();
                })
            }),
            ("focus elsewhere", |_, cx| cx.update(|window, cx| window.blur(cx))),
            ("another window in front", |_, cx| cx.deactivate_window()),
            ("the find bar", |t, cx| cx.update(|window, cx| t.update(cx, |t, cx| t.open_search(window, cx)))),
            ("a scroll command", |t, cx| t.update(cx, |t, cx| t.scroll_history(ScrollTarget::Top, cx))),
            ("a click", |_, cx| {
                cx.simulate_mouse_down(point(px(100.), px(50.)), MouseButton::Left, Modifiers::default());
                cx.simulate_mouse_up(point(px(100.), px(50.)), MouseButton::Left, Modifiers::default());
            }),
            ("a new connection", |t, cx| t.update(cx, |t, cx| t.reattach(crate::core_link::offline(), cx))),
        ];
        for (n, (why, way)) in ways.into_iter().enumerate() {
            reopen(&t, output, cx);
            assert!(!t.read_with(cx, |t, _| t.search_open), "{why}: opening hints closes the find bar");
            way(&t, cx);
            cx.run_until_parked();
            assert!(!open(&t, cx), "{why}");
            if n < 3 {
                toggle(&t, cx);
                assert!(!open(&t, cx), "{why}: there is no program to label");
            }
            assert_eq!(typed(), "", "{why}");
        }
    }
}
