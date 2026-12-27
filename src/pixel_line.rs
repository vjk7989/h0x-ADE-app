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
    /// The newest squares of the path itself, five at most, oldest first.
    path: Vec<(i32, i32)>,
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
    /// The pointer is at `to`: lays squares from where it was, with a few fainter ones beside straight stretches.
    fn lay(&mut self, to: (f32, f32), now: Instant) {
        let from = self.last.replace(to).unwrap_or(to);
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        // A step every 2 px leaves no gap.
        let steps = ((dx.hypot(dy) / 2.0).ceil() as usize).clamp(1, MOST);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let cell = (((from.0 + dx * t) / CELL).floor() as i32, ((from.1 + dy * t) / CELL).floor() as i32);
            self.cells.insert(cell, (now, 1.0));
            if self.path.last() != Some(&cell) {
                self.extend(cell, now);
            }
        }
    }

    /// A new square of the path. It keeps the line at most two squares across: no corner squares, and a fainter one only
    /// beside a straight stretch.
    fn extend(&mut self, cell: (i32, i32), now: Instant) {
        // Squares that touch at a corner need no third one between them.
        if let Some(&[before, corner]) = self.path.last_chunk()
            && before.0.abs_diff(cell.0) == 1
            && before.1.abs_diff(cell.1) == 1
        {
            self.cells.remove(&corner);
            self.path.pop();
        }
        self.path.push(cell);
        if self.path.len() > 5 {
            self.path.remove(0);
        }
        if let [first, _, middle, _, _] = self.path[..] {
            let row = self.path.iter().all(|square| square.1 == first.1);
            let column = self.path.iter().all(|square| square.0 == first.0);
            if (row || column) && noise(middle) > 0.72 {
                let beside = if row { (middle.0, middle.1.saturating_add(1)) } else { (middle.0.saturating_add(1), middle.1) };
                self.cells.entry(beside).or_insert((now, 0.5));
            }
        }
    }

    /// The pointer left the window: the next move starts a new path.
    fn leave(&mut self) {
        self.last = None;
        self.path.clear();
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
                // Forgotten, so that motion coming back starts a new path.
                *trail.borrow_mut() = Trail::default();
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

#[cfg(test)]
mod tests {
    // Not `super::*`: that brings in `gpui::test`, which `#[test]` would then expand forever.
    use super::{CELL, LIFE, MOST, Shared, Trail, layer, page, shows};
    use gpui::{Hsla, ParentElement as _, Styled as _, px};
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    /// The squares on the path itself: full strength, not the fainter ones beside it.
    fn path(trail: &Trail) -> HashSet<(i32, i32)> {
        trail.cells.iter().filter(|(_, (_, strength))| *strength == 1.0).map(|(cell, _)| *cell).collect()
    }

    fn cell((x, y): (f32, f32)) -> (i32, i32) {
        ((x / CELL).floor() as i32, (y / CELL).floor() as i32)
    }

    #[test]
    fn a_fast_move_leaves_no_gap_in_any_direction() {
        for from in [(300.5_f32, 300.25_f32), (0.0, 0.0), (-37.0, -90.5)] {
            for (dx, dy) in [
                (900.0_f32, 0.0_f32), (-900.0, 0.0), (0.0, 900.0), (0.0, -900.0),
                (640.0, 640.0), (-640.0, -640.0), (640.0, -640.0), (-640.0, 640.0),
                (900.0, 37.0), (-41.0, 900.0), (-900.0, -333.0), (1200.0, -1000.0), (3.0, -1.0),
            ] {
                let to = (from.0 + dx, from.1 + dy);
                let what = format!("{from:?} to {to:?}");
                let now = Instant::now();
                let mut trail = Trail::default();
                trail.lay(from, now);
                trail.lay(to, now);
                let path = path(&trail);
                // Every square of the path is reached from its first by steps to a touching square.
                let (mut seen, mut open) = (HashSet::from([cell(from)]), vec![cell(from)]);
                while let Some((x, y)) = open.pop() {
                    for next in (-1..=1).flat_map(|i| (-1..=1).map(move |j| (x + i, y + j))) {
                        if path.contains(&next) && seen.insert(next) {
                            open.push(next);
                        }
                    }
                }
                assert!(path.contains(&cell(from)) && path.contains(&cell(to)), "{what}: from end to end");
                assert_eq!(seen.len(), path.len(), "{what}: in one piece");
                assert!(trail.cells.values().all(|(_, strength)| (0.0..=1.0).contains(strength)), "{what}");
                // Straight along an axis the line is at most two squares (8 px) across.
                let rows: HashSet<i32> = trail.cells.keys().map(|c| c.1).collect();
                let cols: HashSet<i32> = trail.cells.keys().map(|c| c.0).collect();
                assert!(dy != 0.0 || rows.len() <= 2, "{what}: {} rows", rows.len());
                assert!(dx != 0.0 || cols.len() <= 2, "{what}: {} columns", cols.len());
            }
        }
    }

    #[test]
    fn a_square_only_ever_fades_and_is_gone_at_700_ms() {
        assert_eq!(LIFE, Duration::from_millis(700));
        for at in (-12..12).flat_map(|x| (-12..12).map(move |y| (x, y))).chain([(i32::MIN, i32::MAX), (i32::MAX, i32::MIN)]) {
            for strength in [1.0, 0.5] {
                let mut last = f32::MAX;
                for ms in 0..=700 {
                    let now = shows(at, strength, Duration::from_millis(ms));
                    assert!((0.0..=strength).contains(&now), "{at:?} at {ms} ms: {now}");
                    assert!(now <= last, "{at:?} at {ms} ms: {now} after {last}");
                    last = now;
                }
                assert_eq!(last, 0.0, "{at:?}: gone at 700 ms");
                assert_eq!(shows(at, strength, Duration::MAX), 0.0);
                assert!(shows(at, strength, Duration::ZERO) > 0.0, "{at:?}: a new square shows");
            }
        }
        // Dropped at the same moment, not before; a square laid "later" than now is a new one.
        let laid = Instant::now();
        let mut trail = Trail::default();
        assert!(!trail.alive(laid), "nothing laid yet");
        trail.lay((10.0, 10.0), laid + Duration::from_millis(5));
        assert!(trail.alive(laid));
        assert!(trail.alive(laid + Duration::from_millis(704)));
        assert!(!trail.alive(laid + Duration::from_millis(705)));
        assert!(trail.cells.is_empty());
    }

    #[test]
    fn leaving_breaks_the_path_and_the_same_point_twice_is_one_square() {
        let start = Instant::now();
        let later = start + Duration::from_millis(300);
        let mut trail = Trail::default();
        trail.lay((2.0, 2.0), start);
        trail.lay((2.0, 2.0), later);
        assert_eq!(path(&trail), HashSet::from([(0, 0)]));
        assert_eq!(trail.cells[&(0, 0)], (later, 1.0), "laid again: as new");
        trail.leave();
        trail.lay((402.0, 402.0), later);
        assert_eq!(path(&trail), HashSet::from([(0, 0), (100, 100)]), "nothing between");
        trail.lay((410.0, 402.0), later);
        assert_eq!(path(&trail), HashSet::from([(0, 0), (100, 100), (101, 100), (102, 100)]), "a new path from there");
    }

    #[test]
    fn a_huge_jump_has_a_cap_and_odd_positions_do_no_harm() {
        let now = Instant::now();
        // Paths along the last column or row there is, with fainter squares beside it.
        for (from, to) in [((-2e10, 0.0), (0.0, 1e10)), ((0.0, -2e10), (1e10, 0.0))] {
            let mut trail = Trail::default();
            trail.lay(from, now);
            trail.lay(to, now);
            assert!(trail.cells.keys().any(|c| c.0 == i32::MAX || c.1 == i32::MAX), "{from:?} to {to:?}");
            assert!(trail.cells.len() <= 2 * MOST + 2);
        }
        let (inf, nan) = (f32::INFINITY, f32::NAN);
        for to in [(1e6, 3.0), (-1e9, -1e9), (5e8, -1e9), (inf, 5.0), (5.0, -inf), (inf, inf), (-inf, -inf), (inf, -inf), (nan, 5.0), (5.0, nan), (nan, nan), (nan, inf)] {
            let mut trail = Trail::default();
            trail.lay((100.0, 100.0), now);
            trail.lay(to, now);
            assert!(path(&trail).len() <= MOST + 1, "{to:?}: {} on the path", path(&trail).len());
            assert!(trail.cells.len() <= 2 * MOST + 2, "{to:?}: {} in all", trail.cells.len());
            // The line goes on with the next good moves, and the odd ones are gone in time.
            let later = now + LIFE;
            trail.lay((100.0, 100.0), later);
            trail.lay((140.0, 100.0), later);
            assert!(trail.alive(later), "{to:?}");
            assert!((25..=35).all(|x| trail.cells.contains_key(&(x, 25))), "{to:?}: the next path is whole");
            assert!(!trail.alive(later + LIFE), "{to:?}");
        }
    }

    const ON_PAGE: u32 = 0x7a2cff;
    const ON_CARD: u32 = 0x00ff00;

    /// A page with a 200 x 200 card in its corner, each with its own line color.
    struct Screen(Shared);
    impl gpui::Render for Screen {
        fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
            let card = gpui::div().absolute().top(px(0.0)).left(px(0.0)).size(px(200.0)).child(layer(self.0.clone(), gpui::rgb(ON_CARD).into()));
            gpui::div().relative().size_full().child(page(self.0.clone(), gpui::rgb(ON_PAGE).into())).child(card)
        }
    }

    /// Draws a frame. The squares painted in `color` as (left, right, alpha), and how many frames were asked for.
    fn frame(cx: &mut gpui::VisualTestContext, color: u32) -> (Vec<(f32, f32, f32)>, usize) {
        let want: Hsla = gpui::rgb(color).into();
        cx.run_until_parked();
        // Frames asked for before this one are delivered first.
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
            let scale = window.scale_factor();
            let squares = window.painted_quads().into_iter().filter_map(|q| {
                let got = q.background.as_solid()?;
                let left = q.bounds.origin.x.0 / scale;
                ((got.h, got.s, got.l) == (want.h, want.s, want.l)).then_some((left, left + q.bounds.size.width.0 / scale, got.a))
            });
            let squares = squares.collect();
            (squares, window.simulate_next_frame(cx))
        })
    }

    #[gpui::test]
    fn frames_are_asked_for_only_while_squares_are_alive_and_never_with_reduced_motion(cx: &mut gpui::TestAppContext) {
        let trail = Shared::default();
        let shared = trail.clone();
        let (_, cx) = cx.add_window_view(move |_, _| Screen(shared));
        // Sets when every square was laid, so a slow computer changes nothing.
        let lay_at = |at: Instant| trail.borrow_mut().cells.values_mut().for_each(|(laid, _)| *laid = at);
        let far = Duration::from_secs(3600);
        let moves = |cx: &mut gpui::VisualTestContext| {
            for x in [150.0, 250.0] {
                cx.simulate_mouse_move(gpui::point(px(x), px(100.0)), None, gpui::Modifiers::default());
            }
        };
        cx.update(|_, app| app.set_reduce_motion(false));
        assert_eq!(frame(cx, ON_PAGE), (vec![], 0), "a still pointer asks for nothing");

        moves(cx);
        lay_at(Instant::now() + far);
        let (squares, asked) = frame(cx, ON_PAGE);
        assert!(!squares.is_empty() && asked > 0, "{squares:?}, {asked} frames");
        assert!(squares.iter().all(|(left, right, alpha)| right - left <= CELL + 0.5 && (0.0..=1.0).contains(alpha)), "{squares:?}");
        let (on_card, _) = frame(cx, ON_CARD);
        assert!(!on_card.is_empty() && on_card.iter().all(|(_, right, _)| *right <= 200.5), "the card's layer stays on the card: {on_card:?}");

        // Switched on while squares are alive: they vanish at once and moves lay no more.
        // The pointer's place is forgotten too, so that motion coming back starts a new path.
        trail.borrow_mut().lay((300.0, 300.0), Instant::now() + far);
        cx.update(|_, app| app.set_reduce_motion(true));
        assert_eq!(frame(cx, ON_PAGE), (vec![], 0));
        assert_eq!(frame(cx, ON_CARD).0, vec![]);
        assert!(trail.borrow().cells.is_empty() && trail.borrow().last.is_none());
        moves(cx);
        assert!(trail.borrow().cells.is_empty(), "reduced motion lays nothing");

        // Off again, then 700 ms old: the last frame drops them and asks for no other.
        cx.update(|_, app| app.set_reduce_motion(false));
        frame(cx, ON_PAGE);
        moves(cx);
        assert!(!trail.borrow().cells.is_empty());
        lay_at(Instant::now().checked_sub(LIFE).expect("the computer has run for a second"));
        assert_eq!(frame(cx, ON_PAGE), (vec![], 0));
        assert!(trail.borrow().cells.is_empty());
    }
}
