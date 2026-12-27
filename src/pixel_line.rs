//! The pixel line of the sign-in screen: 4 px squares along the pointer's path, each gone 700 ms after it was laid.
//! A frame is asked for only while squares are alive, and nothing happens with reduced motion.

use gpui::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

const CELL: f32 = 4.0;
const LIFE: Duration = Duration::from_millis(700);
/// The most squares one move lays along its path.
const MOST: usize = 400;

/// The squares still showing, by their column and row in the window.
#[derive(Default)]
pub struct Trail {
    /// When each was laid, and how strong.
    cells: HashMap<(i32, i32), (Instant, f32)>,
    /// Where the pointer was, until it left the window.
    last: Option<(f32, f32)>,
}

/// One line, shared by the layers that paint it.
pub type Shared = Rc<RefCell<Trail>>;

/// A fixed number in 0..1 for a square.
fn noise((x, y): (i32, i32)) -> f32 {
    let n = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
    ((n ^ (n >> 15)).wrapping_mul(0x2C1B_3C6D) >> 24) as f32 / 256.0
}

/// How much of a square shows at `age`: it fades, in the second half squares drop out one by one, and at 700 ms it is gone.
fn shows(cell: (i32, i32), strength: f32, age: Duration) -> f32 {
    let left = 1.0 - age.as_secs_f32() / LIFE.as_secs_f32();
    if left <= 0.0 || (left < 0.5 && noise(cell) > left * 2.0) {
        return 0.0;
    }
    strength * (0.25 + left * 0.85).min(1.0)
}

impl Trail {
    /// The pointer is at `to`: lays squares from where it was, with a few fainter ones on one side.
    fn lay(&mut self, to: (f32, f32), now: Instant) {
        let from = self.last.replace(to).unwrap_or(to);
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        // A step every 2 px leaves no gap.
        let steps = ((dx.hypot(dy) / 2.0).ceil() as usize).clamp(1, MOST);
        let (side_x, side_y) = if dx.abs() >= dy.abs() { (0, 1) } else { (1, 0) };
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let (x, y) = (((from.0 + dx * t) / CELL).floor() as i32, ((from.1 + dy * t) / CELL).floor() as i32);
            self.cells.insert((x, y), (now, 1.0));
            if noise((x, y)) > 0.72 {
                self.cells.entry((x + side_x, y + side_y)).or_insert((now, 0.5));
            }
        }
    }

    /// The pointer left the window: the next move starts a new path.
    fn leave(&mut self) {
        self.last = None;
    }

    /// Drops the squares that are gone; whether any is left.
    fn alive(&mut self, now: Instant) -> bool {
        self.cells.retain(|_, (laid, _)| now.saturating_duration_since(*laid) < LIFE);
        !self.cells.is_empty()
    }
}

/// The squares inside `bounds`.
fn paint(trail: &Shared, color: Hsla, bounds: Bounds<Pixels>, window: &mut Window, cx: &App) {
    if cx.reduce_motion() {
        return;
    }
    let now = Instant::now();
    for (&cell, &(laid, strength)) in &trail.borrow().cells {
        let square = Bounds::new(point(px(cell.0 as f32 * CELL), px(cell.1 as f32 * CELL)), size(px(CELL), px(CELL))).intersect(&bounds);
        let alpha = shows(cell, strength, now.saturating_duration_since(laid));
        if alpha > 0.0 && !square.is_empty() {
            window.paint_quad(fill(square, color.opacity(alpha)));
        }
    }
}

/// A layer over its parent that paints the line there; what the parent adds later lies above it.
pub fn layer(trail: Shared, color: Hsla) -> impl IntoElement {
    canvas(|_, _, _| (), move |bounds, _, window, cx| paint(&trail, color, bounds, window, cx))
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
}

/// The layer over the whole page: it also follows the pointer, and asks for the next frame while squares are alive.
pub fn page(trail: Shared, color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if cx.reduce_motion() {
                return;
            }
            // Windows reports no exit event, only that the window is no longer hovered. On macOS that flag means active.
            if cfg!(not(target_os = "macos")) && !window.is_window_hovered() {
                trail.borrow_mut().leave();
            }
            if trail.borrow_mut().alive(Instant::now()) {
                window.request_animation_frame();
            }
            paint(&trail, color, bounds, window, cx);
            let view = window.current_view();
            let moved = trail.clone();
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    moved.borrow_mut().lay((f32::from(ev.position.x), f32::from(ev.position.y)), Instant::now());
                    cx.notify(view);
                }
            });
            window.on_mouse_event(move |_: &MouseExitEvent, _, _, _| trail.borrow_mut().leave());
        },
    )
    .absolute()
    .top(px(0.0))
    .left(px(0.0))
    .right(px(0.0))
    .bottom(px(0.0))
}
