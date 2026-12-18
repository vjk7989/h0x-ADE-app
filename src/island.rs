//! The island: a small always-on-top capsule that counts the agents that need
//! you, are working or are done. One extra window, opened only while the
//! setting says it should show; it draws again only when the counts change.
//! On Wayland it is an ordinary pop-up too (the layer-shell kind is gated by a
//! gpui feature this build does not enable).

use crate::settings::{self, IslandPosition, IslandShow};
use crate::window::AppWindow;
use gpui::*;
use std::sync::Arc;

const ICON: &[u8] = include_bytes!("../assets/icons/h0x-ade-icon.png");
const HEIGHT: f32 = 36.0;
const MARGIN: f32 = 8.0;
/// A finished agent counts as done for this long (ms), then fades from the count.
const DONE_FADE_MS: u64 = 10 * 60 * 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    pub needs: usize,
    pub working: usize,
    pub done: usize,
    /// Own agents with Safe-agents blocks the person hasn't seen.
    pub guard: usize,
}

/// The counts from each agent's status (`Model::status`) and when it last changed
/// (ms; 0: not since the app started). A done agent fades 10 minutes after it
/// finished; the check runs on the tick the app already has, so it adds no timer.
pub fn count<'a>(agents: impl IntoIterator<Item = (&'a str, u64)>, now: u64) -> Counts {
    let mut c = Counts::default();
    for (status, since) in agents {
        match status {
            "blocked" => c.needs += 1,
            "working" => c.working += 1,
            "done" if since == 0 || now.saturating_sub(since) < DONE_FADE_MS => c.done += 1,
            _ => {}
        }
    }
    c
}

/// Whether the island is on screen.
pub fn visible(on: bool, show: IslandShow, counts: Counts) -> bool {
    on && (show == IslandShow::Always || counts.needs > 0 || counts.guard > 0)
}

/// What the capsule says: a dot or mark, the text, and the theme color of the mark.
fn shown(n: usize) -> String {
    if n > 999 { "999+".to_owned() } else { n.to_string() }
}

fn segments(c: Counts) -> Vec<(&'static str, &'static str, String)> {
    let mut out = Vec::new();
    if c.needs > 0 {
        out.push(("blocked", "●", format!("{} {}", shown(c.needs), if c.needs == 1 { "needs you" } else { "need you" })));
    }
    if c.guard > 0 {
        out.push(("blocked", "⛨", format!("{} blocked", shown(c.guard))));
    }
    if c.working > 0 {
        out.push(("working", "◐", format!("{} working", shown(c.working))));
    }
    if c.done > 0 {
        out.push(("done", "✓", format!("{} done", shown(c.done))));
    }
    if out.is_empty() {
        out.push(("idle", "○", "all clear".to_owned()));
    }
    out
}

/// The capsule's width: its mark, then each count at about 7 px a character.
fn width(c: Counts) -> f32 {
    let text: f32 = segments(c).iter().map(|(_, mark, text)| (mark.chars().count() + 1 + text.chars().count()) as f32 * 7.0 + 16.0).sum();
    16.0 + 18.0 + 10.0 + text
}

/// Where the window's top-left goes: the middle of the chosen edge of `area`
/// (the display's visible bounds), `MARGIN` px in. Never above or left of the area.
pub fn placement(position: IslandPosition, area: Bounds<Pixels>, size: Size<Pixels>) -> Point<Pixels> {
    let (x, y, w, h) = (f32::from(area.origin.x), f32::from(area.origin.y), f32::from(area.size.width), f32::from(area.size.height));
    let (iw, ih) = (f32::from(size.width), f32::from(size.height));
    let (mid_x, mid_y) = (x + (w - iw) / 2.0, y + (h - ih) / 2.0);
    let (px_, py_) = match position {
        IslandPosition::Top => (mid_x, y + MARGIN),
        IslandPosition::Bottom => (mid_x, y + h - ih - MARGIN),
        IslandPosition::Left => (x + MARGIN, mid_y),
        IslandPosition::Right => (x + w - iw - MARGIN, mid_y),
    };
    point(px(px_.max(x)), px(py_.max(y)))
}

struct Open {
    handle: WindowHandle<IslandView>,
    position: IslandPosition,
    width: f32,
    area: Bounds<Pixels>,
}

/// The island's window and what it last showed, kept by the main window.
#[derive(Default)]
pub struct Island {
    open: Option<Open>,
    last: Option<(settings::Island, Counts, Option<(DisplayId, Bounds<Pixels>)>)>,
    /// No display to put it on, already logged.
    warned: bool,
}

impl Island {
    /// Brings the island in line with the setting and the counts: opens, moves,
    /// updates or closes its window. Does nothing when neither changed.
    /// `display`: the one the main window is on (its id and visible bounds).
    pub fn tend(&mut self, setting: &settings::Island, counts: Counts, display: Option<(DisplayId, Bounds<Pixels>)>, main: WindowHandle<AppWindow>, cx: &mut App) {
        if self.last.as_ref().is_some_and(|(s, c, d)| s == setting && *c == counts && *d == display) {
            return;
        }
        if !visible(setting.on, setting.show, counts) {
            self.close(cx);
            self.last = Some((setting.clone(), counts, display));
            return;
        }
        let Some((id, area)) = display else {
            if !std::mem::replace(&mut self.warned, true) {
                tracing::warn!("the island has no display to open on");
            }
            self.close(cx);
            self.last = None;
            return;
        };
        self.warned = false;
        let w = width(counts);
        if let Some(open) = self.open.as_ref().filter(|o| o.position == setting.position && o.width == w && o.area == area) {
            let _ = open.handle.update(cx, |view, _, cx| {
                view.counts = counts;
                cx.notify();
            });
        } else {
            self.close(cx);
            let size = size(px(w), px(HEIGHT));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds { origin: placement(setting.position, area, size), size })),
                titlebar: None,
                focus: false,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                display_id: Some(id),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some("h0x-ade".into()),
                ..Default::default()
            };
            let icon = Arc::new(Image::from_bytes(ImageFormat::Png, ICON.to_vec()));
            match cx.open_window(options, |_, cx| cx.new(|_| IslandView { counts, icon, main })) {
                Ok(handle) => self.open = Some(Open { handle, position: setting.position, width: w, area }),
                Err(e) => tracing::warn!("cannot open the island: {e}"),
            }
        }
        self.last = Some((setting.clone(), counts, display));
    }

    fn close(&mut self, cx: &mut App) {
        if let Some(open) = self.open.take() {
            let _ = open.handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The counts it was last tended with (None: never, or no display).
    #[cfg(test)]
    pub fn counts(&self) -> Option<Counts> {
        self.last.as_ref().map(|(_, c, _)| *c)
    }
}

struct IslandView {
    counts: Counts,
    icon: Arc<Image>,
    main: WindowHandle<AppWindow>,
}

impl Render for IslandView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let main = self.main;
        div().size_full().child(
            div()
                .id("island")
                .size_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .px(px(16.0))
                .rounded_full()
                .border_1()
                .border_color(settings::color("border"))
                .bg(settings::color("surface"))
                .text_size(px(12.5))
                .text_color(settings::color("foreground"))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    let _ = main.update(cx, |app, window, cx| app.island_clicked(window, cx));
                })
                .child(img(self.icon.clone()).w(px(18.0)).h(px(18.0)))
                .children(segments(self.counts).into_iter().map(|(color, mark, text)| {
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(5.0))
                        .child(div().text_color(settings::color(color)).child(mark))
                        .child(text)
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    // Not `use super::*`: it would bring gpui's `test` macro in over the built-in `#[test]`, which then expands itself without end.
    use super::{Counts, DONE_FADE_MS, HEIGHT, MARGIN, count, placement, segments, visible, width};
    use crate::settings::{IslandPosition, IslandShow};
    use gpui::{Bounds, Pixels, point, px, size};

    fn c(needs: usize, working: usize, done: usize) -> Counts {
        Counts { needs, working, done, guard: 0 }
    }

    #[test]
    fn counts_by_status_and_done_fades_after_ten_minutes() {
        assert_eq!(count([], 5), c(0, 0, 0));
        let now = 2_000_000;
        let agents = [("blocked", 1), ("blocked", 2), ("working", 3), ("idle", 4), ("done", now - 1000), ("done", now - DONE_FADE_MS), ("done", now - DONE_FADE_MS + 1), ("done", 0)];
        assert_eq!(count(agents, now), c(2, 1, 3));
        // A clock behind the stamp counts it as fresh instead of underflowing.
        assert_eq!(count([("done", now + 5)], now), c(0, 0, 1));
        assert_eq!(count([("what", 1), ("", 1)], now), c(0, 0, 0));
    }

    #[test]
    fn visible_by_setting_and_counts() {
        for (on, show, counts, want) in [
            (false, IslandShow::Always, c(1, 1, 1), false),
            (false, IslandShow::NeedsMe, c(1, 0, 0), false),
            (true, IslandShow::Always, c(0, 0, 0), true),
            (true, IslandShow::Always, c(0, 2, 0), true),
            (true, IslandShow::NeedsMe, c(0, 0, 0), false),
            (true, IslandShow::NeedsMe, c(0, 3, 4), false),
            (true, IslandShow::NeedsMe, c(1, 0, 0), true),
        ] {
            assert_eq!(visible(on, show, counts), want, "{on} {show:?} {counts:?}");
        }
    }

    #[test]
    fn says_only_the_non_zero_counts() {
        let says = |counts| segments(counts).into_iter().map(|(_, m, t)| format!("{m} {t}")).collect::<Vec<_>>();
        assert_eq!(says(c(2, 3, 1)), ["● 2 need you", "◐ 3 working", "✓ 1 done"]);
        assert_eq!(says(c(1, 0, 0)), ["● 1 needs you"]);
        assert_eq!(says(c(0, 0, 4)), ["✓ 4 done"]);
        assert_eq!(says(c(0, 0, 0)), ["○ all clear"]);
        // More segments, or longer text, make it wider. "◐ 3 working" and "○ all clear" are
        // both 11 characters, so those two are equally wide, never narrower.
        assert!(width(c(2, 3, 1)) > width(c(0, 3, 0)) && width(c(0, 3, 0)) > width(c(0, 0, 1)));
        assert_eq!(width(c(0, 3, 0)), width(c(0, 0, 0)));
    }

    #[test]
    fn unseen_guard_blocks_get_their_own_segment_and_count_as_needing_you() {
        let g = |guard| Counts { guard, ..c(0, 0, 0) };
        let says = |counts| segments(counts).into_iter().map(|(color, m, t)| format!("{color} {m} {t}")).collect::<Vec<_>>();
        assert_eq!(says(g(2)), ["blocked ⛨ 2 blocked"]);
        assert_eq!(says(Counts { guard: 1, ..c(1, 1, 0) }), ["blocked ● 1 needs you", "blocked ⛨ 1 blocked", "working ◐ 1 working"]);
        assert_eq!(says(g(1000)), ["blocked ⛨ 999+ blocked"]);
        assert!(visible(true, IslandShow::NeedsMe, g(1)));
        assert!(!visible(true, IslandShow::NeedsMe, g(0)));
        assert!(!visible(false, IslandShow::Always, g(3)));
        // The blocked segment adds width next to another count. Alone, "⛨ 1 blocked" and
        // "○ all clear" are both 11 characters, so they are equally wide.
        assert!(width(Counts { guard: 1, ..c(1, 0, 0) }) > width(c(1, 0, 0)));
        assert_eq!(width(g(1)), width(c(0, 0, 0)));
    }

    fn area(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn at(position: IslandPosition, a: Bounds<Pixels>, w: f32) -> (f32, f32) {
        let p = placement(position, a, size(px(w), px(HEIGHT)));
        (f32::from(p.x), f32::from(p.y))
    }

    #[test]
    fn placed_in_the_middle_of_the_chosen_edge_with_an_eight_pixel_margin() {
        let a = area(0.0, 0.0, 1920.0, 1040.0);
        assert_eq!(at(IslandPosition::Top, a, 200.0), (860.0, 8.0));
        assert_eq!(at(IslandPosition::Bottom, a, 200.0), (860.0, 1040.0 - 36.0 - 8.0));
        assert_eq!(at(IslandPosition::Left, a, 200.0), (8.0, 502.0));
        assert_eq!(at(IslandPosition::Right, a, 200.0), (1920.0 - 200.0 - 8.0, 502.0));
    }

    #[test]
    fn placed_on_a_second_monitor_left_of_the_first_and_on_4k() {
        // A negative origin: left of and above the primary display.
        let left = area(-1920.0, -200.0, 1920.0, 1080.0);
        assert_eq!(at(IslandPosition::Top, left, 300.0), (-1920.0 + 810.0, -192.0));
        assert_eq!(at(IslandPosition::Right, left, 300.0), (-308.0, -200.0 + 522.0));
        let uhd = area(0.0, 0.0, 3840.0, 2160.0);
        assert_eq!(at(IslandPosition::Top, uhd, 300.0), (1770.0, 8.0));
        assert_eq!(at(IslandPosition::Bottom, uhd, 300.0), (1770.0, 2160.0 - 44.0));
    }

    #[test]
    fn a_small_display_keeps_the_capsule_inside() {
        // Narrower than the capsule: it sits at the area's edge, never outside.
        let tiny = area(100.0, 50.0, 150.0, 30.0);
        for position in [IslandPosition::Top, IslandPosition::Bottom, IslandPosition::Left, IslandPosition::Right] {
            let (x, y) = at(position, tiny, 200.0);
            assert!(x >= 100.0 && y >= 50.0, "{position:?}: {x} {y}");
        }
    }

    #[test]
    fn done_fades_at_exactly_ten_minutes_and_odd_clocks_never_panic() {
        let now = 50 * DONE_FADE_MS;
        // One ms short of ten minutes still counts; exactly ten and later fade.
        assert_eq!(count([("done", now - DONE_FADE_MS + 1)], now), c(0, 0, 1));
        assert_eq!(count([("done", now - DONE_FADE_MS)], now), c(0, 0, 0));
        assert_eq!(count([("done", now - DONE_FADE_MS - 1)], now), c(0, 0, 0));
        // since == 0 (changed before the app started) never fades, at any clock.
        assert_eq!(count([("done", 0)], 0), c(0, 0, 1));
        assert_eq!(count([("done", 0)], u64::MAX), c(0, 0, 1));
        // A clock that failed (now_ms gives 0) or went far back keeps it fresh.
        assert_eq!(count([("done", 5)], 0), c(0, 0, 1));
        assert_eq!(count([("done", u64::MAX)], 1), c(0, 0, 1));
        assert_eq!(count([("done", 1)], u64::MAX), c(0, 0, 0));
        // Blocked and working never fade, however old.
        assert_eq!(count([("blocked", 1), ("working", 1)], u64::MAX), c(1, 1, 0));
    }

    #[test]
    fn the_island_adds_no_timer_or_task_of_its_own() {
        // It is tended on the window's existing tick; nothing here schedules more work.
        let full = include_str!("island.rs");
        let source = &full[..full.find("\nmod tests {").expect("the test module")];
        for word in ["timer(", "Timer", "spawn(", "sleep(", "Instant::now", "on_next_frame", "request_animation_frame"] {
            assert!(!source.contains(word), "{word}");
        }
    }

    #[test]
    fn unknown_or_odd_status_words_count_as_nothing() {
        let now = 1_000_000;
        // Only the words Model::status gives count; "error" is mapped to "blocked" before it gets here.
        for word in ["idle", "error", "Blocked", "WORKING", " done", "done ", "need you", "\0"] {
            assert_eq!(count([(word, now)], now), c(0, 0, 0), "{word:?}");
        }
    }

    #[test]
    fn one_of_each_reads_singular_and_huge_counts_still_fit_a_small_display() {
        let says = |counts| segments(counts).into_iter().map(|(_, m, t)| format!("{m} {t}")).collect::<Vec<_>>();
        assert_eq!(says(c(1, 1, 1)), ["● 1 needs you", "◐ 1 working", "✓ 1 done"]);
        assert_eq!(says(c(0, 1, 0)), ["◐ 1 working"]);
        assert_eq!(says(c(999, 0, 0)), ["● 999 need you"]);
        // Past 999 each count reads "999+".
        assert_eq!(says(c(1000, 1000, 1000)), ["● 999+ need you", "◐ 999+ working", "✓ 999+ done"]);
        assert_eq!(says(c(usize::MAX, usize::MAX, usize::MAX)), ["● 999+ need you", "◐ 999+ working", "✓ 999+ done"]);
        // The cap keeps the width fixed past 999; more digits never make it narrower; each segment adds width.
        assert_eq!(width(c(1000, 0, 0)), width(c(9999, 0, 0)));
        assert_eq!(width(c(1000, 0, 0)), width(c(usize::MAX, 0, 0)));
        assert!(width(c(999, 0, 0)) <= width(c(1000, 0, 0)));
        assert!(width(c(999, 0, 0)) > width(c(9, 0, 0)));
        assert!(width(c(1, 1, 0)) > width(c(1, 0, 0)));
        // "all clear" alone still has a capsule wide enough for the icon.
        assert!(width(c(0, 0, 0)) > 16.0 + 18.0 + 10.0);
        // Even the largest counts fit a 1280 px display with margins to spare.
        for counts in [c(999, 999, 999), c(usize::MAX, usize::MAX, usize::MAX)] {
            let w = width(counts);
            assert!(w.is_finite() && w < 1280.0 - 2.0 * MARGIN, "{counts:?}: {w}");
        }
    }

    #[test]
    fn a_zero_sized_or_capsule_sized_display_keeps_it_at_or_past_the_area_origin() {
        // A display reporting no visible area, left of and above the primary one:
        // never above or left of it; the margin edge keeps its 8 px.
        let none = area(-2560.0, -1440.0, 0.0, 0.0);
        assert_eq!(at(IslandPosition::Top, none, 200.0), (-2560.0, -1432.0));
        assert_eq!(at(IslandPosition::Bottom, none, 200.0), (-2560.0, -1440.0));
        assert_eq!(at(IslandPosition::Left, none, 200.0), (-2552.0, -1440.0));
        assert_eq!(at(IslandPosition::Right, none, 200.0), (-2560.0, -1440.0));
        // Exactly as wide as the capsule: centred means flush with the left edge.
        let snug = area(-300.0, 0.0, 300.0, 600.0);
        assert_eq!(at(IslandPosition::Top, snug, 300.0), (-300.0, 8.0));
        assert_eq!(at(IslandPosition::Bottom, snug, 300.0), (-300.0, 600.0 - 36.0 - 8.0));
        // Right on a display as wide as capsule plus margin: flush with the left edge, not outside it.
        let tight = area(0.0, 0.0, 208.0, 100.0);
        assert_eq!(at(IslandPosition::Right, tight, 200.0), (0.0, 32.0));
    }
}
